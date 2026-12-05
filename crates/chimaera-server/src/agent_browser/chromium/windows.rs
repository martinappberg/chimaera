//! Windows: the browser's DevTools pipe as two inherited handles, its tree
//! as a Job Object.
//!
//! - Chrome and Edge read `--remote-debugging-io-pipes=<read>,<write>`, the
//!   numeric values of two handles they inherit, where Unix passes fds 3
//!   and 4. `CreateProcessW` gets an explicit handle list
//!   (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`): the browser inherits those two,
//!   its stderr and `NUL`, and nothing else the daemon holds.
//! - Each pipe is a named pipe whose server end we keep (overlapped, so
//!   tokio drives it like the Unix pipe ends) and whose client end the
//!   browser gets (synchronous: Chromium reads and writes it on a thread of
//!   its own). One instance per name, a random name, and our own client
//!   connected before anyone can see it in use: another process can make
//!   the open fail, never take the browser's place.
//! - The browser starts suspended and runs only once it is in its Job
//!   Object (kill on close), so no process it starts escapes the job, and a
//!   daemon that dies, even uncleanly, takes the browser with it.
//!
//! The four handles are inheritable from just before `CreateProcessW` until
//! they are closed right after it. A process the daemon starts with
//! inheritance on in that window (std's `Command` always asks for it) may
//! inherit them too; it can't speak the protocol, but the browser's end of
//! a pipe it holds keeps that pipe open after the browser exits, so the
//! daemon's end never reads EOF. That is why the exit the wait thread
//! reports, not EOF, ends the connection: `Conn::shutdown` fails pending
//! calls and stops the reader and writer, which drop the server ends, and
//! the stderr reader stops shortly after.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;

use futures::FutureExt;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::oneshot;
use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, ResumeThread, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_SUSPENDED, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
    PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

use chimaera_core::proc::ProcessTree;

/// Our end of the pipe the browser writes to.
pub(super) type PipeIn = NamedPipeServer;
/// Our end of the pipe the browser reads from.
pub(super) type PipeOut = NamedPipeServer;

/// The started browser: the subset of `tokio::process::Child` the engine
/// uses.
pub(super) struct Child {
    pid: u32,
    pub(super) stderr: Option<NamedPipeServer>,
    exit: Option<oneshot::Receiver<io::Result<ExitStatus>>>,
}

impl Child {
    pub(super) fn id(&self) -> Option<u32> {
        Some(self.pid)
    }

    /// The browser's exit status, once it exits. Call once.
    pub(super) async fn wait(&mut self) -> io::Result<ExitStatus> {
        match self.exit.take() {
            Some(rx) => rx
                .await
                .unwrap_or_else(|_| Err(io::Error::other("the browser's wait thread ended"))),
            None => Err(io::Error::other("the browser was already waited for")),
        }
    }
}

pub(super) struct Started {
    pub(super) child: Child,
    pub(super) tree: ProcessTree,
    pub(super) reader: PipeIn,
    pub(super) writer: PipeOut,
}

/// Start `exe` with `args` and the DevTools pipe, inside a kill-on-close
/// job. Needs a tokio runtime (the pipe ends register with its reactor).
/// An error names its step: `"pipe"`, `"spawn"` (the executable didn't
/// start) or `"job"`.
pub(super) fn start(exe: &Path, args: &[String]) -> Result<Started, (&'static str, io::Error)> {
    let at = |what: &'static str| move |e: io::Error| (what, e);
    // The browser reads what we write on the first, writes what we read on
    // the second, and its stderr on the third.
    let (writer, child_in) = pipe(Direction::ToBrowser).map_err(at("pipe"))?;
    let (reader, child_out) = pipe(Direction::FromBrowser).map_err(at("pipe"))?;
    let (stderr, child_err) = pipe(Direction::FromBrowser).map_err(at("pipe"))?;
    let nul = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("NUL")
        .map_err(at("pipe"))?;

    let mut line = String::new();
    push_arg(&mut line, &exe.to_string_lossy());
    for a in args {
        line.push(' ');
        push_arg(&mut line, a);
    }
    line.push_str(&format!(
        " --remote-debugging-io-pipes={},{}",
        child_in.as_raw_handle() as usize,
        child_out.as_raw_handle() as usize
    ));

    let inherit: [HANDLE; 4] = [
        child_in.as_raw_handle(),
        child_out.as_raw_handle(),
        child_err.as_raw_handle(),
        nul.as_raw_handle(),
    ];
    let created = create_suspended(exe, &line, &inherit, nul.as_raw_handle());
    // Ours to close at once: the browser holds its own copies now.
    drop((child_in, child_out, child_err, nul));
    let (process, thread, pid) = created.map_err(at("spawn"))?;

    let tree = match ProcessTree::adopt(pid).and_then(|t| t.end_with_owner().map(|()| t)) {
        Ok(tree) => tree,
        Err(e) => {
            // SAFETY: the process handle is open with all access.
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
            return Err(("job", e));
        }
    };
    // SAFETY: the thread handle is open; u32::MAX is the failure case.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        let e = io::Error::last_os_error();
        tree.kill();
        return Err(("spawn", e));
    }
    drop(thread);

    let (tx, exit) = oneshot::channel();
    // A thread of its own rather than the blocking pool: it waits for the
    // browser's whole life, and a runtime shutting down must not wait on it.
    let waiter = std::thread::Builder::new()
        .name("browser-wait".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let _ = tx.send(wait_for(&process));
        });
    if let Err(e) = waiter {
        tree.kill();
        return Err(("wait thread", e));
    }
    Ok(Started {
        child: Child {
            pid,
            stderr: Some(stderr),
            exit: Some(exit),
        },
        tree,
        reader,
        writer,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Direction {
    ToBrowser,
    FromBrowser,
}

/// A connected pipe: the overlapped server end for us, the synchronous
/// client end for the browser (not yet inheritable).
fn pipe(dir: Direction) -> io::Result<(NamedPipeServer, File)> {
    let token = chimaera_core::generate_token();
    let name = format!(
        r"\\.\pipe\chimaera-browser-{}-{}",
        std::process::id(),
        &token[..32.min(token.len())]
    );
    let server = ServerOptions::new()
        .first_pipe_instance(true)
        .max_instances(1)
        .reject_remote_clients(true)
        .access_inbound(dir == Direction::FromBrowser)
        .access_outbound(dir == Direction::ToBrowser)
        .create(&name)?;
    let client = std::fs::OpenOptions::new()
        .read(dir == Direction::ToBrowser)
        .write(dir == Direction::FromBrowser)
        .open(&name)?;
    // The client is already there, so this completes without waiting
    // (`ERROR_PIPE_CONNECTED`).
    match server.connect().now_or_never() {
        Some(Ok(())) => Ok((server, client)),
        Some(Err(e)) => Err(e),
        None => Err(io::Error::other("the browser pipe did not connect")),
    }
}

/// `CreateProcessW`, suspended, inheriting exactly `inherit`; `std_io` is
/// its stdin and stdout, `inherit[2]` its stderr.
fn create_suspended(
    exe: &Path,
    line: &str,
    inherit: &[HANDLE; 4],
    std_io: HANDLE,
) -> io::Result<(OwnedHandle, OwnedHandle, u32)> {
    for h in inherit {
        // SAFETY: each handle is open and owned by the caller.
        if unsafe { SetHandleInformation(*h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let mut attrs = AttributeList::new(inherit)?;
    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = std_io;
    si.StartupInfo.hStdOutput = std_io;
    si.StartupInfo.hStdError = inherit[2];
    si.lpAttributeList = attrs.ptr();
    let app = wide(exe.as_os_str());
    let mut cmd = wide(OsStr::new(line));
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: every pointer is valid for the call: `app` and `cmd` are
    // NUL-terminated and `cmd` is writable as the API requires; `si` and the
    // attribute list (and the handle array it points at) outlive it.
    let ok = unsafe {
        CreateProcessW(
            app.as_ptr(),
            cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT
                | CREATE_SUSPENDED
                | chimaera_core::proc::TREE_CREATION_FLAGS,
            std::ptr::null(),
            std::ptr::null(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    let err = io::Error::last_os_error();
    drop(attrs);
    if ok == 0 {
        return Err(err);
    }
    // SAFETY: CreateProcessW succeeded, so both handles are open and ours.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(pi.hProcess),
            OwnedHandle::from_raw_handle(pi.hThread),
        )
    };
    Ok((process, thread, pi.dwProcessId))
}

/// A one-entry attribute list: the handles the child may inherit.
struct AttributeList<'a> {
    /// `usize`s, so the list is pointer-aligned.
    buf: Vec<usize>,
    /// The list points into this array until it is deleted.
    _handles: &'a [HANDLE; 4],
}

impl<'a> AttributeList<'a> {
    fn new(handles: &'a [HANDLE; 4]) -> io::Result<Self> {
        let mut size = 0usize;
        // SAFETY: a null list asks for the size; this call "fails" with
        // ERROR_INSUFFICIENT_BUFFER by design.
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
        let mut buf = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        // SAFETY: `buf` holds at least `size` bytes.
        if unsafe { InitializeProcThreadAttributeList(buf.as_mut_ptr().cast(), 1, 0, &mut size) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut list = AttributeList {
            buf,
            _handles: handles,
        };
        // SAFETY: the list was initialized above; `handles` outlives it.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                std::mem::size_of_val(handles),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(list)
    }

    /// `&mut self`: the API writes through this pointer.
    fn ptr(&mut self) -> *mut core::ffi::c_void {
        self.buf.as_mut_ptr().cast()
    }
}

impl Drop for AttributeList<'_> {
    fn drop(&mut self) {
        // SAFETY: initialized in `new`, deleted once, here.
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

fn wait_for(process: &OwnedHandle) -> io::Result<ExitStatus> {
    let h = process.as_raw_handle();
    // SAFETY: the handle is open for the duration of both calls.
    if unsafe { WaitForSingleObject(h, INFINITE) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut code = 0u32;
    // SAFETY: as above; `code` outlives the call.
    if unsafe { GetExitCodeProcess(h, &mut code) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(ExitStatus::from_raw(code))
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Append `arg` to a command line so `CommandLineToArgvW` (which Chromium
/// parses its switches with) reads it back unchanged.
fn push_arg(line: &mut String, arg: &str) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        line.push_str(arg);
        return;
    }
    line.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                // Each backslash before a quote doubles, and the quote is
                // escaped.
                line.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                line.push('"');
                backslashes = 0;
            }
            _ => {
                line.extend(std::iter::repeat_n('\\', backslashes));
                line.push(c);
                backslashes = 0;
            }
        }
    }
    // Backslashes before the closing quote double, so it stays a quote.
    line.extend(std::iter::repeat_n('\\', backslashes * 2));
    line.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> String {
        let mut out = String::new();
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            push_arg(&mut out, a);
        }
        out
    }

    #[test]
    fn arguments_quote_the_way_the_browser_splits_them() {
        assert_eq!(line(&["--headless=new"]), "--headless=new");
        assert_eq!(
            line(&[r"C:\Program Files\Google\Chrome\Application\chrome.exe"]),
            r#""C:\Program Files\Google\Chrome\Application\chrome.exe""#
        );
        assert_eq!(
            line(&[r"--user-data-dir=C:\Users\a b\run\browser-1"]),
            r#""--user-data-dir=C:\Users\a b\run\browser-1""#
        );
        assert_eq!(line(&[r"C:\dir with space\"]), r#""C:\dir with space\\""#);
        assert_eq!(line(&[r#"say "hi""#]), r#""say \"hi\"""#);
        assert_eq!(line(&[r#"a\"b"#]), r#""a\\\"b""#);
        assert_eq!(line(&[""]), r#""""#);
        assert_eq!(line(&[r"C:\plain\path"]), r"C:\plain\path");
    }
}
