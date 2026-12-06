//! Windows: toasts posted through WinRT's `ToastNotificationManager`
//! directly, under the app's own AppUserModelID ([`super::toast_identity`]).
//!
//! - **Chimaera's sounds, not the system's.** A toast from an unpackaged app
//!   can play only a system sound (`ms-winsoundevent:`), never a file. So the
//!   toast is posted silent and the app plays its own bundled WAV next to it
//!   (`PlaySoundW`), and only when Windows would have sounded the toast:
//!   notifications on for the app and the user, no Do Not Disturb, full-screen
//!   or presentation state, and the app's own "Play a sound when a
//!   notification arrives" switch on ([`sound_allowed`]).
//! - **Take-back.** Each toast carries a tag derived from its identifier and
//!   a group, so `remove` takes it out of the notification centre like
//!   macOS does.
//! - **Clicks.** A click on the popup is the toast's `Activated` event. A
//!   click on a toast already in the notification centre reaches an app only
//!   through COM: Windows creates the class its shortcut names as
//!   `ToastActivatorCLSID` and calls `INotificationActivationCallback::Activate`
//!   with the toast's `launch` string, which carries the toast's identifier
//!   ([`activator`]). The class is registered in this process only, never in
//!   the registry, so such a click lands while the app runs and is lost after
//!   it quits. One click can arrive both ways; the second is dropped.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use windows::core::{IInspectable, HSTRING};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    NotificationSetting, ToastNotification, ToastNotificationManager, ToastNotifier,
};

use super::{Permission, Sound, Toast};

static APP: OnceLock<AppHandle> = OnceLock::new();
/// The AppUserModelID toasts go out under, once a Start-menu shortcut is
/// known to carry it; unset, they go out as Windows PowerShell, which Windows
/// always shows (an unresolvable id is dropped without an error).
static APP_ID: OnceLock<String> = OnceLock::new();
const POWERSHELL_APP_ID: &str =
    "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe";
/// Every toast's group: `remove` names a toast by tag + group.
const GROUP: &str = "chimaera";

fn app_id() -> &'static str {
    APP_ID.get().map_or(POWERSHELL_APP_ID, String::as_str)
}

pub(crate) fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
    use tauri::utils::{config::BundleType, platform::bundle_type};
    let config = app.config();
    let installed = matches!(bundle_type(), Some(BundleType::Nsis | BundleType::Msi));
    let identity = super::toast_identity::decide(
        &config.identifier,
        config.product_name.as_deref(),
        installed,
        super::toast_identity::checkout().as_deref(),
    );
    let Some(applied) = super::toast_identity::apply(&identity) else {
        return;
    };
    if applied.activator {
        activator::register(super::toast_identity::activator_clsid(&applied.app_id));
    }
    let _ = APP_ID.set(applied.app_id);
}

/// A toast was clicked, by whichever path told us first.
fn clicked(id: &str) {
    // Both the popup's `Activated` event and the COM activator can report
    // the same click.
    static LAST: Mutex<Option<(String, Instant)>> = Mutex::new(None);
    {
        let mut last = crate::shell::lock(&LAST);
        if last
            .as_ref()
            .is_some_and(|(seen, at)| seen == id && at.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        *last = Some((id.to_string(), Instant::now()));
    }
    if let Some(app) = APP.get() {
        super::clicked(app, id);
    }
}

/// The toast's `launch` string: its identifier, percent-encoded, since the
/// identifier's field separator is a control character XML refuses.
fn launch_arg(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn parse_launch_arg(arg: &str) -> Option<String> {
    let bytes = arg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The toast activator: a COM class this process registers for the CLSID
/// its Start-menu shortcut names, which Windows creates when a toast in the
/// notification centre is clicked.
mod activator {
    use std::ffi::c_void;

    use windows::core::{implement, IUnknown, Interface, Ref, BOOL, GUID, PCWSTR};
    use windows::Win32::Foundation::CLASS_E_NOAGGREGATION;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoRegisterClassObject, IClassFactory, IClassFactory_Impl,
        CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, REGCLS_MULTIPLEUSE,
    };
    use windows::Win32::UI::Notifications::{
        INotificationActivationCallback, INotificationActivationCallback_Impl,
        NOTIFICATION_USER_INPUT_DATA,
    };

    #[implement(INotificationActivationCallback)]
    struct Activator;

    impl INotificationActivationCallback_Impl for Activator_Impl {
        fn Activate(
            &self,
            _app_id: &PCWSTR,
            args: &PCWSTR,
            _data: *const NOTIFICATION_USER_INPUT_DATA,
            _count: u32,
        ) -> windows::core::Result<()> {
            // SAFETY: Windows passes a NUL-terminated string (or null).
            let args = if args.is_null() {
                String::new()
            } else {
                unsafe { args.to_string() }.unwrap_or_default()
            };
            tracing::info!("toast activated from the notification centre");
            match super::parse_launch_arg(&args) {
                Some(id) => super::clicked(&id),
                None => {
                    if let Some(app) = super::APP.get() {
                        crate::shell::activate_app(app, false);
                    }
                }
            }
            Ok(())
        }
    }

    #[implement(IClassFactory)]
    struct Factory;

    impl IClassFactory_Impl for Factory_Impl {
        fn CreateInstance(
            &self,
            outer: Ref<IUnknown>,
            iid: *const GUID,
            object: *mut *mut c_void,
        ) -> windows::core::Result<()> {
            if outer.is_some() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let activator: INotificationActivationCallback = Activator.into();
            // SAFETY: `iid` and `object` come from COM for this call.
            unsafe { activator.query(iid, object).ok() }
        }

        fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
            Ok(())
        }
    }

    /// Register the class for the life of the process, on a thread of its own
    /// in the multithreaded apartment (the main thread's apartment belongs to
    /// tao/WebView2), so calls arrive on COM's own threads.
    pub(super) fn register(clsid: u128) {
        let spawned = std::thread::Builder::new()
            .name("toast-activator".into())
            .spawn(move || {
                // SAFETY: COM initialized for this thread, which never ends,
                // so the class object stays registered while the app runs.
                let registered = unsafe {
                    CoInitializeEx(None, COINIT_MULTITHREADED)
                        .ok()
                        .and_then(|()| {
                            let factory: IClassFactory = Factory.into();
                            CoRegisterClassObject(
                                &GUID::from_u128(clsid),
                                &factory,
                                CLSCTX_LOCAL_SERVER,
                                REGCLS_MULTIPLEUSE,
                            )
                        })
                };
                match registered {
                    Ok(_) => tracing::info!("toast activator registered"),
                    Err(e) => {
                        tracing::warn!("toast clicks in the notification centre go nowhere: {e}");
                        return;
                    }
                }
                loop {
                    std::thread::park();
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("could not start the toast activator: {e}");
        }
    }
}

/// A toast's tag: Windows caps tags at 64 characters, and an identifier
/// (host, workspace, session, notice) can be longer. FNV-1a, so the same
/// identifier always names the same toast.
fn tag(id: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 refuses most control characters outright.
            c if c.is_control() && !matches!(c, '\n' | '\t') => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// The toast's XML. `silent` mutes the toast itself: the app plays the sound,
/// or there is none. A toast that isn't silent plays the system default.
fn toast_xml(toast: &Toast, silent: bool) -> String {
    // No subtitle line here: it leads the body.
    let body = match (toast.subtitle.is_empty(), toast.body.is_empty()) {
        (false, false) => format!("{}\n{}", toast.subtitle, toast.body),
        (false, true) => toast.subtitle.clone(),
        _ => toast.body.clone(),
    };
    let mut xml = format!(
        "<toast launch=\"{}\"><visual><binding template=\"ToastGeneric\"><text>{}</text>",
        launch_arg(&toast.id),
        xml_escape(&toast.title),
    );
    if !body.is_empty() {
        xml.push_str(&format!("<text>{}</text>", xml_escape(&body)));
    }
    xml.push_str("</binding></visual>");
    if silent {
        xml.push_str("<audio silent=\"true\"/>");
    }
    xml.push_str("</toast>");
    xml
}

fn notifier() -> windows::core::Result<ToastNotifier> {
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id()))
}

/// The bundled sound file: next to the installed exe (the bundle's
/// resources), or for an unbundled debug build in the checkout it came from.
fn sound_file(sound: Sound) -> Option<PathBuf> {
    let bundled = APP
        .get()
        .and_then(|app| app.path().resource_dir().ok())
        .map(|dir| dir.join(sound.file()));
    #[cfg(debug_assertions)]
    let checkout = Some(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../web-ui/public/sounds")
            .join(sound.file()),
    );
    #[cfg(not(debug_assertions))]
    let checkout: Option<PathBuf> = None;
    [bundled, checkout]
        .into_iter()
        .flatten()
        .find(|path| path.is_file())
}

/// Whether Windows would sound a toast from this app now: the user is
/// accepting notifications (not Do Not Disturb, quiet hours, a full-screen
/// app or a presentation) and hasn't turned this app's sound off. The app's
/// "Play a sound when a notification arrives" switch is an empty `SoundFile`
/// value under its key in `Notifications\Settings`.
fn sound_allowed() -> bool {
    use windows_sys::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_ACCEPTS_NOTIFICATIONS};
    let mut state = 0;
    // SAFETY: writes one enum value through a valid pointer.
    let ok = unsafe { SHQueryUserNotificationState(&mut state) } >= 0;
    if ok && state != QUNS_ACCEPTS_NOTIFICATIONS {
        return false;
    }
    let key = format!(
        r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\{}",
        app_id()
    );
    reg_string(&key, "SoundFile").is_none_or(|s| !s.is_empty())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn reg_value(key: &str, name: &str, flags: u32) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER};
    let (key, name) = (wide(key), wide(name));
    let mut len = 0u32;
    // SAFETY: NUL-terminated strings; a size query with no buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if status != 0 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    // SAFETY: `buf` holds `len` bytes, the size just reported.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    (status == 0).then(|| {
        buf.truncate(len as usize);
        buf
    })
}

/// A string value under HKCU; `None` when the key or the value is absent.
fn reg_string(key: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};
    let bytes = reg_value(key, name, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&u| u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn play(path: &Path) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};
    let path = wide(&path.to_string_lossy());
    // SAFETY: a NUL-terminated path; SND_ASYNC returns at once, and
    // SND_NODEFAULT keeps a missing file silent rather than Windows' beep.
    if unsafe {
        PlaySoundW(
            path.as_ptr(),
            std::ptr::null_mut(),
            SND_ASYNC | SND_FILENAME | SND_NODEFAULT,
        )
    } == 0
    {
        tracing::warn!("could not play the notification sound");
    }
}

fn show(toast: Toast) -> windows::core::Result<()> {
    let notifier = notifier()?;
    let file = toast.sound.and_then(sound_file);
    // No bundled file (a broken install): the toast's own system sound.
    let silent = toast.sound.is_none() || file.is_some();
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(toast_xml(&toast, silent)))?;
    let notification = ToastNotification::CreateToastNotification(&doc)?;
    notification.SetTag(&HSTRING::from(tag(&toast.id)))?;
    notification.SetGroup(&HSTRING::from(GROUP))?;
    let id = toast.id;
    // A click on the toast's body (it has no buttons).
    notification.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, _| {
            clicked(&id);
            Ok(())
        },
    ))?;
    notifier.Show(&notification)?;
    // Windows shows nothing while the app's or the user's notifications are
    // off, so the sound stays off with it.
    if let Some(file) = file {
        if notifier.Setting()? == NotificationSetting::Enabled && sound_allowed() {
            play(&file);
        }
    }
    Ok(())
}

pub(crate) fn post(toast: Toast) {
    // Off the caller's thread: the shell posts from the async runtime.
    std::thread::spawn(move || {
        if let Err(e) = show(toast) {
            tracing::warn!("could not show a notification: {e}");
        }
    });
}

/// Take delivered toasts back out of the notification centre.
pub(crate) fn remove(ids: Vec<String>) {
    if ids.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let Ok(history) = ToastNotificationManager::History() else {
            return;
        };
        let (group, app_id) = (HSTRING::from(GROUP), HSTRING::from(app_id()));
        for id in ids {
            // A toast already gone (dismissed, clicked) is not an error.
            let _ = history.RemoveGroupedTagWithId(&HSTRING::from(tag(&id)), &group, &app_id);
        }
    });
}

/// Whether Windows lets this app's toasts show: the switch in Settings →
/// System → Notifications (for the app, or all apps), or a policy.
pub(crate) async fn permission() -> Permission {
    match notifier().and_then(|n| n.Setting()) {
        Ok(NotificationSetting::Enabled) => Permission::Granted,
        Ok(_) => Permission::Denied,
        Err(_) => Permission::Unsupported,
    }
}

/// Windows never prompts: the answer is whatever Settings says.
pub(crate) async fn request_permission() -> Permission {
    permission().await
}

/// Settings → System → Notifications.
pub(crate) fn open_settings() {
    if let Err(e) = open::that_detached("ms-settings:notifications") {
        tracing::warn!("could not open notification settings: {e}");
    }
}

/// The taskbar overlay hangs off a window; with none open there is nothing
/// to badge — and closing the last Home window exits the app here anyway.
pub(crate) fn set_badge(app: &AppHandle, count: usize) {
    let count = (count > 0).then_some(count as i64);
    for window in app.webview_windows().values() {
        let _ = window.set_badge_count(count);
    }
}

pub(crate) fn bounce(app: &AppHandle) {
    if let Some(window) = app.webview_windows().values().next() {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(title: &str, subtitle: &str, body: &str) -> Toast {
        Toast {
            id: "chimaera\u{1f}host\u{1f}w-1\u{1f}s-1\u{1f}b-1".into(),
            thread: String::new(),
            title: title.into(),
            subtitle: subtitle.into(),
            body: body.into(),
            sound: Some(Sound::Finished),
        }
    }

    #[test]
    fn the_launch_string_round_trips_the_identifier() {
        let id = "chimaera\u{1f}my host#2\u{1f}w-1\u{1f}s-1\u{1f}boot-7";
        let arg = launch_arg(id);
        assert!(
            arg.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.%".contains(&b)),
            "{arg}"
        );
        assert_eq!(parse_launch_arg(&arg).as_deref(), Some(id));
        let t = toast("t", "", "");
        assert!(
            toast_xml(&t, true).starts_with(&format!("<toast launch=\"{}\">", launch_arg(&t.id)))
        );
        assert_eq!(parse_launch_arg("%zz"), None);
        assert_eq!(parse_launch_arg("%4"), None);
    }

    #[test]
    fn tags_are_stable_short_and_distinct() {
        let a = tag("chimaera\u{1f}a-very-long-ssh-alias-name\u{1f}workspace-0123456789\u{1f}session-0123456789abcdef\u{1f}boot-42");
        assert_eq!(a.len(), 16);
        assert_eq!(a, tag("chimaera\u{1f}a-very-long-ssh-alias-name\u{1f}workspace-0123456789\u{1f}session-0123456789abcdef\u{1f}boot-42"));
        assert_ne!(
            tag("chimaera\u{1f}\u{1f}w\u{1f}s\u{1f}b-1"),
            tag("chimaera\u{1f}\u{1f}w\u{1f}s\u{1f}b-2")
        );
    }

    #[test]
    fn the_xml_escapes_text_and_mutes_the_toast_when_asked() {
        let xml = toast_xml(&toast("Finished <ok>", "repo & co", "said \"hi\""), true);
        assert!(xml.contains("<text>Finished &lt;ok&gt;</text>"), "{xml}");
        assert!(
            xml.contains("<text>repo &amp; co\nsaid &quot;hi&quot;</text>"),
            "{xml}"
        );
        assert!(xml.ends_with("<audio silent=\"true\"/></toast>"), "{xml}");
        // The identifier's unit separators are control characters XML refuses.
        assert!(!xml.contains('\u{1f}'), "{xml}");
        assert!(!toast_xml(&toast("t", "", ""), false).contains("<audio"));
        assert!(!toast_xml(&toast("t", "", ""), false).contains("<text></text>"));
    }
}
