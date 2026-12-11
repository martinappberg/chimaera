//! Temp paths for tests that remove themselves when the test ends.
//!
//! Compiled for this crate's own tests and, behind the `test-support`
//! feature, for the other crates' tests (their dev-dependencies turn it on).
//! No shipped build has it.
//!
//! Tests used to build a path under `std::env::temp_dir()` and leave it: one
//! run of the daemon's suite left thousands of folders, and nothing ever
//! removed them.
//!
//! What can't be removed at once is retried: by a sweep when the test process
//! exits, and on Windows (where a file a process still holds can't be
//! deleted) by a hidden helper process that keeps trying for about 2 minutes
//! after the test process is gone (`remove_later`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

/// Set to anything but an empty value or `0` and no test's temp path is
/// removed, so what a failing test left can be read after the run.
pub const KEEP_ENV: &str = "CHIMAERA_TEST_KEEP_TMP";

/// Every path handed out in this process, with how many live threads hold
/// it. A helper keyed on the process id alone gives two tests the same
/// folder: it goes when the last of them ends, never under one still running.
/// An entry stays at zero afterwards, for the sweep when the process exits.
static PATHS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

/// The paths handed out on this thread, released when the thread ends.
struct Owned(RefCell<Vec<PathBuf>>);

impl Drop for Owned {
    fn drop(&mut self) {
        for path in self.0.get_mut().drain(..) {
            release(&path);
        }
    }
}

thread_local! {
    static OWNED: Owned = const { Owned(RefCell::new(Vec::new())) };
}

/// `name` under the system temp folder, owned by the calling test. Whatever is
/// at that path (a file, or a folder and everything in it) is removed when the
/// calling thread ends. libtest runs each test on a thread of its own and
/// joins it, so that is the end of the test, whether it passed or panicked.
///
/// Every path is removed once more when the process exits: the daemon
/// writes from threads no test joins (the timeline's writer), and one of them
/// can make a test's folder again just after the test ended.
///
/// Windows refuses to delete a file a process still holds open (a browser a
/// test ended, still being torn down): a path that can't be removed when its
/// thread ends, or at the exit sweep, goes to a hidden helper process that
/// retries for about 2 minutes, after the test and the test process have
/// moved on, then exits either way. A helper that can't start says so on
/// stderr, with the path.
///
/// Nothing is created here, and the name is used as given, so a leftover from
/// a killed run still says which test made it.
///
/// A path asked for on a thread the test spawned goes when THAT thread ends:
/// ask on the test's own thread for a path the test reads afterwards.
///
/// Panics unless `name` is a single plain file name: this path gets deleted,
/// so it never leaves the temp folder.
pub fn temp_path(name: impl AsRef<Path>) -> PathBuf {
    let name = name.as_ref();
    let mut parts = name.components();
    assert!(
        matches!(
            (parts.next(), parts.next()),
            (Some(Component::Normal(_)), None)
        ),
        "a test's temp path is one file name, got {name:?}"
    );
    let path = std::env::temp_dir().join(name);
    if keeps(std::env::var_os(KEEP_ENV).as_deref()) {
        return path;
    }
    sweep_at_exit();
    // Counted before the caller can create anything there, under the lock a
    // release takes the path away under: a thread ending now cannot remove
    // what this caller is about to make.
    let mut paths = PATHS.lock().unwrap_or_else(PoisonError::into_inner);
    let users = paths.entry(path.clone()).or_insert(0);
    // A thread already running its destructors has nowhere to note the path:
    // it stays for the exit sweep.
    if OWNED
        .try_with(|owned| owned.0.borrow_mut().push(path.clone()))
        .is_ok()
    {
        *users += 1;
    }
    path
}

fn keeps(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

fn release(path: &Path) {
    static GONE: AtomicU64 = AtomicU64::new(0);
    let moved = {
        let mut paths = PATHS.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(users) = paths.get_mut(path) else {
            return;
        };
        *users = users.saturating_sub(1);
        if *users > 0 {
            return;
        }
        // Only the rename happens under the lock, so a large tree's removal
        // never holds up every other test's `temp_path`. The name is free
        // again the moment the lock is.
        let mut gone = path.as_os_str().to_owned();
        gone.push(format!(
            ".gone-{}-{}",
            std::process::id(),
            GONE.fetch_add(1, Ordering::Relaxed)
        ));
        let gone = PathBuf::from(gone);
        match std::fs::rename(path, &gone) {
            Ok(()) => {
                // Noted for the exit sweep: a thread no test joins that
                // still writes there can make this removal fail.
                paths.insert(gone.clone(), 0);
                gone
            }
            Err(_) => {
                // Nothing there, or it would not move: remove it in place,
                // still under the lock.
                remove_now_or_later(path);
                return;
            }
        }
    };
    remove_now_or_later(&moved);
}

/// [`remove`], and on Windows, what a process still holds a file in goes to
/// `remove_later`.
fn remove_now_or_later(path: &Path) {
    remove(path);
    #[cfg(windows)]
    if std::fs::symlink_metadata(path).is_ok() {
        remove_later(path);
    }
}

/// The variable [`remove_later`]'s helper reads its path from.
#[cfg(windows)]
const REMOVE_LATER_ENV: &str = "CHIMAERA_TEST_REMOVE_LATER";

/// The helper's script: up to 40 tries 3 s apart (about 2 minutes), ending
/// as soon as the path is gone. The path comes from the environment, never
/// spliced into the script.
#[cfg(windows)]
const REMOVE_LATER_SCRIPT: &str = "$p = $env:CHIMAERA_TEST_REMOVE_LATER; \
     for ($i = 0; $i -lt 40 -and (Test-Path -LiteralPath $p); $i++) { \
     Remove-Item -LiteralPath $p -Recurse -Force -ErrorAction SilentlyContinue; \
     if (Test-Path -LiteralPath $p) { Start-Sleep -Seconds 3 } }";

/// The helpers this process started, with their paths, for this module's
/// test.
#[cfg(all(windows, test))]
static REMOVERS: Mutex<Vec<(PathBuf, u32)>> = Mutex::new(Vec::new());

/// Windows' stand-in for the Unix exit sweep. Windows refuses to delete a
/// file a process still has open, and a process being torn down (a browser
/// a test ended) can hold one past the end of the test, and past the test
/// process. So the path goes to a hidden PowerShell that retries for about
/// 2 minutes and then exits, done or not. Created with `CreateProcessW`
/// and no handle inheritance, since std's `Command` always inherits: a
/// harness capturing the test's output through a pipe would otherwise wait
/// for the helper to end. It gets a console of its own (no window), its
/// own process group, and leaves the test's job when that is allowed, so
/// it outlives the test process. Silent and best effort, like [`remove`].
#[cfg(windows)]
fn remove_later(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };
    /// `CREATE_UNICODE_ENVIRONMENT` (winbase.h).
    const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
    /// `ERROR_ACCESS_DENIED` (winerror.h): a job that forbids breakaway.
    const ERROR_ACCESS_DENIED: i32 = 5;

    if keeps(std::env::var_os(KEEP_ENV).as_deref()) {
        return;
    }
    use crate::win::wide;
    // By full path: a `powershell.exe` earlier on PATH or in the test's
    // folder is not this one.
    let exe = crate::win::windows_powershell();
    let app = wide(&exe);
    // The working folder is System32: the test's own would be held open
    // for the helper's whole life.
    let cwd = wide(crate::win::system_dir());
    let mut env: Vec<u16> = Vec::new();
    for (key, value) in std::env::vars_os() {
        if key.eq_ignore_ascii_case(REMOVE_LATER_ENV) {
            continue;
        }
        env.extend(key.encode_wide());
        env.push(u16::from(b'='));
        env.extend(value.encode_wide());
        env.push(0);
    }
    env.extend(OsStr::new(REMOVE_LATER_ENV).encode_wide());
    env.push(u16::from(b'='));
    env.extend(path.as_os_str().encode_wide());
    env.extend([0, 0]);

    let spawn = |flags: u32| -> Result<u32, i32> {
        // No double quote in the script, so it rides one quoted argument.
        let line = format!(
            "\"{}\" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command \"{REMOVE_LATER_SCRIPT}\"",
            exe.display()
        );
        let mut cmd = wide(&line);
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        // SAFETY: every pointer is valid for the call: `app`, `cwd` and
        // `cmd` are NUL-terminated and `cmd` writable as the API requires;
        // `env` is a double-NUL-terminated UTF-16 block; `si` and `pi`
        // outlive it. No handle is inherited (FALSE).
        let ok = unsafe {
            CreateProcessW(
                app.as_ptr(),
                cmd.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                flags | CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr().cast(),
                cwd.as_ptr(),
                &si,
                &mut pi,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0));
        }
        // SAFETY: CreateProcessW succeeded, so both handles are ours; they
        // are closed here, the helper runs on.
        drop(unsafe {
            (
                OwnedHandle::from_raw_handle(pi.hProcess),
                OwnedHandle::from_raw_handle(pi.hThread),
            )
        });
        Ok(pi.dwProcessId)
    };
    let flags = crate::proc::TREE_CREATION_FLAGS;
    let spawned = match spawn(flags | crate::proc::CREATE_BREAKAWAY_FROM_JOB) {
        Err(ERROR_ACCESS_DENIED) => spawn(flags),
        spawned => spawned,
    };
    #[cfg(test)]
    if let Ok(pid) = spawned {
        REMOVERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((path.to_path_buf(), pid));
    }
    #[cfg(not(test))]
    if let Err(code) = spawned {
        eprintln!(
            "test_support: left {} behind (helper failed to start, os error {code})",
            path.display()
        );
    }
}

/// Best effort, and silent: this runs while a thread or the process ends,
/// where a panic would abort the whole test process.
fn remove(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        let _ = std::fs::remove_file(path);
        return;
    }
    // A test that took a folder's write or search bit away, and panicked
    // before giving it back (Unix: Windows has no such bits to take).
    #[cfg(unix)]
    if std::fs::remove_dir_all(path).is_err() {
        unlock(path);
        let _ = std::fs::remove_dir_all(path);
    }
    #[cfg(not(unix))]
    let _ = std::fs::remove_dir_all(path);
}

/// Give the owner back read, write and search on every folder under `dir`,
/// never following a link.
#[cfg(unix)]
fn unlock(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            unlock(&entry.path());
        }
    }
}

/// Remove every path this process handed out, once, as it exits. On Windows
/// what still can't be removed then goes to `remove_later`.
fn sweep_at_exit() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    #[cfg(unix)]
    use nix::libc::atexit;
    #[cfg(windows)]
    extern "C" {
        /// The C runtime's, which Rust's own startup links on Windows.
        fn atexit(callback: extern "C" fn()) -> i32;
    }
    ONCE.call_once(|| {
        SWEEPER.store(std::process::id(), Ordering::Relaxed);
        // SAFETY: `atexit` asks for a function pointer that stays valid
        // until the process exits, which a fn item is. `sweep` also never
        // panics (the lock's poison is taken, not unwrapped): a panic leaving
        // an `extern "C"` fn would abort a run that was exiting cleanly.
        unsafe {
            atexit(sweep);
        }
    });
}

/// The process that registered [`sweep`]. A forked child that calls `exit`
/// runs the parent's exit handlers: it must not remove the folders of tests
/// still running in the parent.
static SWEEPER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

extern "C" fn sweep() {
    if SWEEPER.load(Ordering::Relaxed) != std::process::id() {
        return;
    }
    let paths = PATHS.lock().unwrap_or_else(PoisonError::into_inner);
    for path in paths.keys() {
        #[cfg(windows)]
        remove_now_or_later(path);
        #[cfg(not(windows))]
        remove(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(label: &str) -> String {
        format!("chimaera-test-support-{label}-{}", std::process::id())
    }

    /// With the keep variable set for this very run nothing is removed, so
    /// the tests that prove removal have nothing to prove.
    fn kept() -> bool {
        keeps(std::env::var_os(KEEP_ENV).as_deref())
    }

    /// Run `test` the way libtest does: on a thread of its own, joined.
    fn on_a_thread<T: Send + 'static>(test: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        std::thread::spawn(test).join().ok()
    }

    #[test]
    fn a_folder_goes_when_its_thread_ends() {
        if kept() {
            return;
        }
        let path = on_a_thread(|| {
            let path = temp_path(name("pass"));
            std::fs::create_dir_all(path.join("deep/er")).unwrap();
            std::fs::write(path.join("deep/er/file"), b"x").unwrap();
            assert!(path.is_dir());
            path
        })
        .unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn a_file_goes_and_a_path_never_made_is_no_error() {
        if kept() {
            return;
        }
        let (file, never) = on_a_thread(|| {
            let file = temp_path(name("file"));
            std::fs::write(&file, b"x").unwrap();
            (file, temp_path(name("never")))
        })
        .unwrap();
        assert!(!file.exists());
        assert!(!never.exists());
    }

    #[test]
    fn a_folder_goes_when_its_thread_panics() {
        if kept() {
            return;
        }
        let made = name("panic");
        let outcome = on_a_thread({
            let made = made.clone();
            move || {
                std::fs::create_dir_all(temp_path(&made)).unwrap();
                panic!("the test fails");
            }
        });
        assert!(outcome.is_none());
        assert!(!std::env::temp_dir().join(made).exists());
    }

    #[test]
    fn a_shared_folder_stays_until_its_last_user_ends() {
        if kept() {
            return;
        }
        let shared = name("shared");
        let (made, hold) = std::sync::mpsc::channel::<()>();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let long = std::thread::spawn({
            let shared = shared.clone();
            move || {
                let path = temp_path(&shared);
                std::fs::create_dir_all(&path).unwrap();
                made.send(()).unwrap();
                held.recv().unwrap();
                assert!(path.is_dir(), "removed under a thread still using it");
            }
        });
        hold.recv().unwrap();
        let path = on_a_thread({
            let shared = shared.clone();
            move || temp_path(&shared)
        })
        .unwrap();
        assert!(path.is_dir());
        release.send(()).unwrap();
        long.join().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn a_name_is_free_for_the_next_test_once_its_folder_went() {
        if kept() {
            return;
        }
        let again = name("again");
        for round in 0..3 {
            let path = on_a_thread({
                let again = again.clone();
                move || {
                    let path = temp_path(&again);
                    assert!(!path.exists(), "round {round} found the last one's");
                    std::fs::create_dir_all(&path).unwrap();
                    path
                }
            })
            .unwrap();
            assert!(!path.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_left_locked_still_goes() {
        if kept() {
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let path = on_a_thread(|| {
            let path = temp_path(name("locked"));
            let inner = path.join("inner");
            std::fs::create_dir_all(&inner).unwrap();
            std::fs::write(inner.join("file"), b"x").unwrap();
            std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o500)).unwrap();
            path
        })
        .unwrap();
        assert!(!path.exists());
    }

    /// A file still held without delete sharing when the test's thread ends
    /// (as by a process Windows is still tearing down) keeps the folder
    /// then; the helper removes it once the file is let go, and exits.
    #[cfg(windows)]
    #[test]
    fn a_folder_still_held_when_its_thread_ends_goes_later() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::{Duration, Instant};
        if kept() {
            return;
        }
        let label = name("held");
        let (path, held) = on_a_thread({
            let label = label.clone();
            move || {
                let path = temp_path(&label);
                std::fs::create_dir_all(path.join("inner")).unwrap();
                let held = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .share_mode(0)
                    .open(path.join("inner").join("held"))
                    .unwrap();
                (path, held)
            }
        })
        .unwrap();
        // The folder, or the name it was moved to on its way out.
        let left = || {
            std::fs::read_dir(std::env::temp_dir())
                .into_iter()
                .flatten()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(&label))
        };
        assert!(left(), "a held file kept its folder when the thread ended");
        let helpers: Vec<u32> = REMOVERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(p, _)| p.to_string_lossy().contains(&label))
            .map(|(_, pid)| *pid)
            .collect();
        assert_eq!(helpers.len(), 1, "one helper took the folder");

        std::thread::sleep(Duration::from_secs(2));
        drop(held);
        let t0 = Instant::now();
        while left() {
            assert!(
                t0.elapsed() < Duration::from_secs(30),
                "the helper never removed {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        while crate::proc::pid_alive(helpers[0]) {
            assert!(
                t0.elapsed() < Duration::from_secs(30),
                "the helper outlived its folder"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_goes_and_what_it_points_at_stays() {
        if kept() {
            return;
        }
        let target = temp_path(name("link-target"));
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("kept"), b"x").unwrap();
        let link = on_a_thread({
            let target = target.clone();
            move || {
                let link = temp_path(name("link"));
                std::os::unix::fs::symlink(&target, &link).unwrap();
                link
            }
        })
        .unwrap();
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(target.join("kept").is_file());
    }

    #[test]
    fn a_name_that_leaves_the_temp_folder_is_refused() {
        for bad in ["", ".", "..", "a/b", "/etc/passwd", "../up"] {
            assert!(
                on_a_thread(move || temp_path(bad)).is_none(),
                "{bad:?} was accepted"
            );
        }
    }

    #[test]
    fn the_keep_variable_reads_as_documented() {
        assert!(!keeps(None));
        assert!(!keeps(Some(OsStr::new(""))));
        assert!(!keeps(Some(OsStr::new("0"))));
        assert!(keeps(Some(OsStr::new("1"))));
        assert!(keeps(Some(OsStr::new("yes"))));
    }

    const INNER_NAME: &str = "CHIMAERA_TEST_SUPPORT_INNER_NAME";
    const INNER_MODE: &str = "CHIMAERA_TEST_SUPPORT_INNER_MODE";

    /// What `libtest_removes_a_tests_folder` runs in a test process of its
    /// own. Does nothing when run any other way.
    #[test]
    #[ignore = "run by libtest_removes_a_tests_folder, in a process of its own"]
    fn inner_makes_a_folder() {
        let (Ok(name), Ok(mode)) = (std::env::var(INNER_NAME), std::env::var(INNER_MODE)) else {
            return;
        };
        let make = move || {
            let path = temp_path(&name);
            std::fs::create_dir_all(path.join("inside")).unwrap();
            // Proof for the outer test that the folder was there.
            std::fs::write(std::env::temp_dir().join(format!("{name}.made")), b"").unwrap();
        };
        match mode.as_str() {
            "panic" => {
                make();
                panic!("the inner test fails");
            }
            // A thread no test joins, alive when the process exits.
            "parked" => {
                let (made, wait) = std::sync::mpsc::channel::<()>();
                std::thread::spawn(move || {
                    make();
                    made.send(()).unwrap();
                    loop {
                        std::thread::park();
                    }
                });
                wait.recv().unwrap();
            }
            _ => make(),
        }
    }

    /// The assumption everything here rests on, checked against the real
    /// harness: a path asked for in a test body is gone when the test process
    /// exits, in every way a test can end.
    #[test]
    fn libtest_removes_a_tests_folder() {
        let run = |mode: &str, keep: bool, threads: &str| {
            let name = name(&format!("inner-{mode}-{keep}-{threads}"));
            // Asked for here too, so this test removes whatever a case leaves.
            let folder = temp_path(&name);
            let made = temp_path(format!("{name}.made"));
            let mut inner = std::process::Command::new(std::env::current_exe().unwrap());
            inner
                .args(["--exact", "test_support::tests::inner_makes_a_folder"])
                .args(["--ignored", "--test-threads", threads])
                .env(INNER_NAME, &name)
                .env(INNER_MODE, mode)
                .env_remove(KEEP_ENV);
            if keep {
                inner.env(KEEP_ENV, "1");
            }
            let out = inner.output().unwrap();
            assert_eq!(
                out.status.success(),
                mode != "panic",
                "{mode}: {}",
                String::from_utf8_lossy(&out.stdout)
            );
            assert!(made.is_file(), "{mode}: the inner test never ran");
            assert_eq!(folder.is_dir(), keep, "{mode}, keep {keep}, {threads}");
        };
        for threads in ["1", "4"] {
            run("pass", false, threads);
            run("panic", false, threads);
        }
        run("pass", true, "1");
        run("parked", false, "1");
    }
}
