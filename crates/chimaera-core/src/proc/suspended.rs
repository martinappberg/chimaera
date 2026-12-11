//! Windows: a child that is in its Job Object before it runs anything.
//!
//! `ProcessTree::adopt` assigns a child that is already running, so
//! whatever it starts before the assignment is outside the job: past its
//! limits and its kill. Where the job is containment
//! ([`super::TreePolicy::contain`]: a plugin's limits, a prelude's capture),
//! the child is spawned with [`CREATE_SUSPENDED`] added to its creation
//! flags, adopted and limited, and only then let run with [`resume`]. `std`
//! and tokio keep the main thread's handle to themselves, so the thread is
//! found by the process id.

use std::io;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

/// `CREATE_SUSPENDED`: the child's main thread waits for [`resume`].
pub(super) const CREATE_SUSPENDED: u32 = windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle from a successful open, closed once, here.
        unsafe { CloseHandle(self.0) };
    }
}

/// Let a child spawned with [`CREATE_SUSPENDED`] run: resume every thread
/// of process `pid` (a suspended start has one). An error when none could
/// be: the caller ends the child, which never ran.
///
/// Blocking: it walks a snapshot of every thread on the machine (thousands
/// on a desktop), so an async caller runs it on the blocking pool.
pub(super) fn resume(pid: u32) -> io::Result<()> {
    // SAFETY: plain call; INVALID_HANDLE_VALUE is the failure case.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = Handle(snapshot);
    let size = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut entry = THREADENTRY32 {
        dwSize: size,
        ..Default::default()
    };
    let mut resumed = 0usize;
    // SAFETY: the snapshot is open; `entry` is sized and outlives the call.
    let mut more = unsafe { Thread32First(snapshot.0, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: plain call; null is the failure case.
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if !thread.is_null() {
                let thread = Handle(thread);
                // SAFETY: the thread handle is open with resume access.
                if unsafe { ResumeThread(thread.0) } != u32::MAX {
                    resumed += 1;
                }
            }
        }
        entry.dwSize = size;
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot.0, &mut entry) } != 0;
    }
    if resumed == 0 {
        return Err(io::Error::other("the child's thread could not be resumed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::windows::process::CommandExt;

    /// A suspended child does nothing until resumed, then runs to its end.
    #[test]
    fn a_suspended_child_runs_once_resumed() {
        let mut child = crate::proc::command("cmd.exe")
            .args(["/d", "/c", "exit 7"])
            .creation_flags(super::CREATE_SUSPENDED | crate::CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none(), "ran before resume");
        super::resume(child.id()).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(7));
        assert!(super::resume(child.id()).is_err());
    }
}
