//! Windows: a sign-out, restart or shutdown stops the daemon the way
//! `POST /api/v1/stop` does, instead of the process being ended mid-stride.
//!
//! The daemon is started detached (`proc::DETACHED_CREATION_FLAGS`): it has
//! no console, so no console control event ever reaches it. What Windows does
//! tell every process with a top-level window, visible or not, is
//! `WM_QUERYENDSESSION` and then `WM_ENDSESSION`; once a process has answered
//! `WM_ENDSESSION`, the session may end it at any moment. So a thread here
//! owns one hidden top-level window (a message-only window never sees the
//! broadcast), and its `WM_ENDSESSION` starts the graceful stop and holds the
//! answer until that stop has written the ledger and the restart handoff, or
//! [`HOLD`] runs out.
//!
//! A daemon started in the foreground of a console also gets the console's
//! close, logoff and shutdown events (`proc::on_console_end`), which start
//! the same stop; Windows then gives the process about 5 s. That handler's
//! thread is the only one whose console calls still run, and it sends the
//! stop's Ctrl+Breaks to the agents for the others.
//!
//! Restart Manager (an installer replacing files in use) sends the same pair
//! with `ENDSESSION_CLOSEAPP` and waits for the process to exit; that is the
//! same planned stop.

use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
    TranslateMessage, ENDSESSION_CLOSEAPP, ENDSESSION_CRITICAL, ENDSESSION_LOGOFF, MSG,
    WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW, WS_OVERLAPPED,
};

use crate::state::AppState;

/// The hidden window's class name: what a test (or a person with Spy++)
/// looks for to find a daemon's window.
pub(crate) const WINDOW_CLASS: &str = "ChimaeraDaemonSessionEnd";

/// The longest `WM_ENDSESSION` holds the session for the graceful stop. A
/// stop with chats open takes about a second; Windows itself offers the user
/// "shut down anyway" after a few seconds of waiting and ends what is left
/// when the session goes, so this only bounds a stop that has stalled.
const HOLD: Duration = Duration::from_secs(20);

/// Whether the daemon's graceful stop has finished: set by dropping the
/// [`Watch`] that [`watch`] returned, at the end of `lifecycle::run`.
static FINISHED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// The daemon whose stop `WM_ENDSESSION` starts. Weak, so a daemon that has
/// stopped is not kept alive by the window thread.
static DAEMON: Mutex<Option<Weak<AppState>>> = Mutex::new(None);

/// Held by `lifecycle::run` for the life of the daemon: dropping it, on every
/// way out of `run`, tells a waiting `WM_ENDSESSION` the stop is done.
pub(crate) struct Watch(());

impl Drop for Watch {
    fn drop(&mut self) {
        let (done, changed) = &FINISHED;
        *done.lock().unwrap_or_else(PoisonError::into_inner) = true;
        changed.notify_all();
    }
}

/// Start listening for the end of the Windows session on behalf of `state`.
/// The window thread lives as long as the process; a failure to make the
/// window is logged and leaves the daemon as it was without one.
pub(crate) fn watch(state: &Arc<AppState>) -> Watch {
    *DAEMON.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::downgrade(state));
    let console = chimaera_core::proc::on_console_end(|what| {
        start_stop(what);
    });
    if let Err(err) = console {
        tracing::warn!(%err, "no console-end handler: closing the daemon's console will end it without its graceful stop");
    }
    let spawned = std::thread::Builder::new()
        .name("session-end".into())
        .spawn(|| {
            if let Err(err) = run_window() {
                tracing::warn!(%err, "no session-end window: a sign-out or restart will end the daemon without its graceful stop");
            }
        });
    if let Err(err) = spawned {
        tracing::warn!(%err, "no session-end thread");
    }
    Watch(())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run_window() -> std::io::Result<()> {
    let class = wide(WINDOW_CLASS);
    // SAFETY: a null name asks for this executable's own module handle.
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: class.as_ptr(),
        // SAFETY: an all-zero WNDCLASSW is the documented "nothing else" for
        // the remaining fields (no icon, cursor, brush or menu).
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: `wc` and the class name it points to outlive the call.
    if unsafe { RegisterClassW(&wc) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // A top-level window that is never shown: no taskbar button, no focus.
    // SAFETY: the class was registered above; every pointer outlives the call.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: an all-zero MSG is a valid out-parameter.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: the standard message loop on the thread that owns the window;
    // GetMessageW returns 0 on WM_QUIT and -1 on failure, both ending it.
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // Never veto the end of the session: the stop runs when it is sure.
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            // FALSE: another program refused, and the session goes on.
            if wparam != 0 {
                end_session(hwnd, lparam as u32);
            }
            0
        }
        // SAFETY: forwarding a message this window does not handle.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn reason_words(flags: u32) -> &'static str {
    if flags & ENDSESSION_CLOSEAPP != 0 {
        "an installer asked it to close"
    } else if flags & ENDSESSION_LOGOFF != 0 {
        "sign-out"
    } else if flags & ENDSESSION_CRITICAL != 0 {
        "forced shutdown"
    } else {
        "restart or shutdown"
    }
}

/// Pull the trigger `POST /api/v1/stop` pulls. A permit is stored if
/// `shutdown_signal` is not waiting yet, so it cannot be missed. Whether
/// there was a daemon to stop.
fn start_stop(reason: &'static str) -> bool {
    let daemon = DAEMON
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(Weak::upgrade);
    let Some(state) = daemon else {
        return false;
    };
    tracing::info!(
        reason,
        "the Windows session or the daemon's console is ending; stopping so sessions carry over to the next start"
    );
    state.shutdown.notify_one();
    true
}

/// Start the graceful stop and hold this answer until it is done.
fn end_session(hwnd: HWND, flags: u32) {
    let why = wide("Saving open chats and terminals");
    // SAFETY: `hwnd` is this thread's window; the text outlives the call.
    // Windows shows it while this answer is held, should the user look.
    unsafe { ShutdownBlockReasonCreate(hwnd, why.as_ptr()) };
    let started = Instant::now();
    if !start_stop(reason_words(flags)) {
        // SAFETY: as above.
        unsafe { ShutdownBlockReasonDestroy(hwnd) };
        return;
    }
    let (done, changed) = &FINISHED;
    let guard = done.lock().unwrap_or_else(PoisonError::into_inner);
    let (guard, waited) = changed
        .wait_timeout_while(guard, HOLD, |done| !*done)
        .unwrap_or_else(PoisonError::into_inner);
    let finished = *guard;
    drop(guard);
    if finished {
        tracing::info!(
            ms = started.elapsed().as_millis() as u64,
            "graceful stop done before the session ended"
        );
    } else if waited.timed_out() {
        tracing::warn!("graceful stop still running when the session-end hold ran out");
    }
    // SAFETY: as above.
    unsafe { ShutdownBlockReasonDestroy(hwnd) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId, SendMessageW,
    };

    /// This process's own session-end window, never another daemon's: the
    /// installed one on the same desktop has a window of the same class.
    fn own_window() -> Option<HWND> {
        unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> i32 {
            let mut pid = 0u32;
            // SAFETY: a window handle EnumWindows passed; `pid` outlives it.
            unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
            let mut class = [0u16; 64];
            // SAFETY: the buffer holds as many units as said.
            let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
            let ours = pid == std::process::id()
                && String::from_utf16_lossy(&class[..len.max(0) as usize]) == WINDOW_CLASS;
            if ours {
                // SAFETY: `found` is the `*mut HWND` the caller passed.
                unsafe { *(found as *mut HWND) = hwnd };
                return 0;
            }
            1
        }
        let mut found: HWND = std::ptr::null_mut();
        // SAFETY: the callback writes only through the pointer given, which
        // outlives the call.
        unsafe { EnumWindows(Some(each), &mut found as *mut HWND as LPARAM) };
        (!found.is_null()).then_some(found)
    }

    /// The hidden window takes `WM_ENDSESSION`: a cancelled end (another
    /// program refused) starts nothing; a real one starts the graceful stop
    /// and holds its answer until the daemon's `Watch` is dropped.
    #[tokio::test]
    async fn the_end_of_the_session_stops_the_daemon_and_waits_for_it() {
        let data = chimaera_core::test_support::temp_path("chimaera-session-end");
        let state = Arc::new(AppState::new(
            "test-token".into(),
            "testhost".into(),
            std::process::id(),
            0,
            data.clone(),
            data.join("config"),
        ));
        let watch = watch(&state);
        let deadline = Instant::now() + Duration::from_secs(10);
        let hwnd = loop {
            if let Some(hwnd) = own_window() {
                break hwnd as usize;
            }
            assert!(Instant::now() < deadline, "no session-end window");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let send = move |wparam: WPARAM| {
            // SAFETY: this process's own window; SendMessageW blocks until
            // its thread answered.
            unsafe {
                SendMessageW(
                    hwnd as HWND,
                    WM_ENDSESSION,
                    wparam,
                    ENDSESSION_LOGOFF as LPARAM,
                )
            }
        };

        send(0);
        let stopped = tokio::time::timeout(Duration::from_millis(300), state.shutdown.notified());
        assert!(stopped.await.is_err(), "a cancelled end started the stop");

        let answered = std::thread::spawn(move || send(1));
        tokio::time::timeout(Duration::from_secs(10), state.shutdown.notified())
            .await
            .expect("the end of the session started the stop");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!answered.is_finished(), "answered before the stop finished");
        drop(watch);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !answered.is_finished() {
            assert!(
                Instant::now() < deadline,
                "still held after the stop finished"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        answered.join().unwrap();
    }
}
