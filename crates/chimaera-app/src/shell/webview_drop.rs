//! Where the files of an OS drop on a Windows window live.
//!
//! A web view gives a dropped `File` no path, WebView2 included, but WebView2
//! lets the page hand `File` objects to the host
//! (`chrome.webview.postMessageWithAdditionalObjects`), where each arrives as
//! an `ICoreWebView2File` that knows its path. At a drop on a local window
//! the page posts the dropped files under a fresh id
//! (`web-ui/src/lib/net/native.ts::droppedPaths`): in one post, or one post a
//! file when the batch throws. It then asks `dropped_paths` with that id and
//! the number of posts it made, which takes what arrived here. The paths are
//! those of the very `File`s the page holds, so this can describe no other
//! drag.
//!
//! Not wry's drag-drop handler, the shell's other way to the drop's
//! `CF_HDROP`: on Windows it turns WebView2's external drop off and puts its
//! own `IDropTarget` in the page's place (wry 0.57 `webview2/drag_drop.rs`),
//! so the page would never see the drop.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// The most paths one drop collects (the page accepts 8 files a drop).
const POSTED_FILES_MAX: usize = 32;

/// The drop each window's page posted last, by window label. One entry per
/// window: a post under a new id replaces it, one under the same id adds to
/// it, and `dropped_paths` takes it.
#[derive(Default)]
pub(crate) struct DropStash(Mutex<HashMap<String, Posted>>);

struct Posted {
    id: String,
    posts: u32,
    paths: Vec<PathBuf>,
}

impl DropStash {
    fn put(&self, label: &str, id: String, paths: Vec<PathBuf>) {
        let mut drops = self.lock();
        match drops.get_mut(label) {
            Some(posted) if posted.id == id => {
                posted.posts = posted.posts.saturating_add(1);
                let room = POSTED_FILES_MAX.saturating_sub(posted.paths.len());
                posted.paths.extend(paths.into_iter().take(room));
            }
            _ => {
                let mut paths = paths;
                paths.truncate(POSTED_FILES_MAX);
                drops.insert(
                    label.to_string(),
                    Posted {
                        id,
                        posts: 1,
                        paths,
                    },
                );
            }
        }
    }

    /// The paths `label`'s page posted under `id`, once, when at least
    /// `posts` of its posts have arrived (0: whatever has). A drop under
    /// another id stays (a later drop's).
    pub(crate) fn take(&self, label: &str, id: &str, posts: u32) -> Option<Vec<PathBuf>> {
        let mut drops = self.lock();
        if drops
            .get(label)
            .is_some_and(|posted| posted.id == id && posted.posts >= posts)
        {
            drops.remove(label).map(|posted| posted.paths)
        } else {
            None
        }
    }

    /// The window is gone.
    pub(crate) fn forget(&self, label: &str) {
        self.lock().remove(label);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Posted>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The id of a page's drop post (`{"chimaeraDrop":"<id>"}`), or `None` for
/// any other web message. Not a string message on purpose: wry hands those
/// to tauri's IPC, and passes over this one.
fn drop_id(json: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Message {
        #[serde(rename = "chimaeraDrop")]
        chimaera_drop: String,
    }
    let id = serde_json::from_str::<Message>(json).ok()?.chimaera_drop;
    valid_id(&id).then_some(id)
}

/// The page makes ids with `crypto.randomUUID()`; anything else is not one.
pub(crate) fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether a message's sender (WebView2's `Source`, the posting document's
/// URI) is the daemon page this window was authorized for: the same exact
/// origin as its IPC grant (`authorize_daemon_origin`). A window that
/// navigated anywhere else, or has no grant, posts nothing here.
fn from_daemon_page(port: Option<u16>, source: &str) -> bool {
    source
        .parse::<tauri::Url>()
        .is_ok_and(|url| super::daemon_origin_matches(port, &url))
}

/// Listen for this window's drop posts. Every window, local or not: a window
/// can move between hosts, and `dropped_paths` answers local windows only.
pub(super) fn install(window: &tauri::WebviewWindow) {
    use tauri::Manager;
    let app = window.app_handle().clone();
    let label = window.label().to_string();
    let result = window.with_webview(move |webview| {
        if let Err(error) = listen(&webview.controller(), app, label) {
            tracing::warn!(%error, "dropped files will upload: no WebView2 message listener");
        }
    });
    if let Err(error) = result {
        tracing::warn!(%error, "dropped files will upload: no web view to listen on");
    }
}

fn listen(
    controller: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller,
    app: tauri::AppHandle,
    label: String,
) -> windows_core::Result<()> {
    use tauri::Manager;
    use webview2_com::WebMessageReceivedEventHandler;
    // SAFETY: COM calls on the web view's own thread (`with_webview` runs
    // this on the main thread), on interfaces it just handed out.
    let core = unsafe { controller.CoreWebView2()? };
    let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        // Every tauri IPC message passes here too: the object count rejects
        // them before their text is copied out or parsed (a drop post always
        // carries a file).
        let Some(files) = posted_objects(&args) else {
            return Ok(());
        };
        let Some(shell) = app.try_state::<super::Shell>() else {
            return Ok(());
        };
        let port = super::lock(&shell.allowed_daemon_ports)
            .get(&label)
            .copied();
        let mut source = windows_core::PWSTR::null();
        // SAFETY: out strings WebView2 allocates; `take_pwstr` frees them.
        unsafe { args.Source(&mut source)? };
        if !from_daemon_page(port, &webview2_com::take_pwstr(source)) {
            return Ok(());
        }
        let mut json = windows_core::PWSTR::null();
        unsafe { args.WebMessageAsJson(&mut json)? };
        let Some(id) = drop_id(&webview2_com::take_pwstr(json)) else {
            return Ok(());
        };
        let paths = file_paths(&files);
        if let Some(stash) = app.try_state::<DropStash>() {
            stash.put(&label, id, paths);
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: as above. The handler lives as long as the web view; it is
    // never removed, so the token is not kept.
    unsafe { core.add_WebMessageReceived(&handler, &mut token) }
}

/// The objects posted with a message and how many, or `None` when it
/// carries none (or the runtime predates posted objects, whose page has no
/// `postMessageWithAdditionalObjects` either).
fn posted_objects(
    args: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2WebMessageReceivedEventArgs,
) -> Option<(
    webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2ObjectCollectionView,
    u32,
)> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2WebMessageReceivedEventArgs2;
    use windows_core::Interface;
    let args: ICoreWebView2WebMessageReceivedEventArgs2 = args.cast().ok()?;
    // SAFETY: COM calls on the event's own thread, on its own arguments.
    let objects = unsafe { args.AdditionalObjects() }.ok()?;
    let mut count = 0u32;
    unsafe { objects.Count(&mut count) }.ok()?;
    (count > 0).then_some((objects, count))
}

/// The paths of the posted `File` objects; anything else is skipped.
fn file_paths(
    (objects, count): &(
        webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2ObjectCollectionView,
        u32,
    ),
) -> Vec<PathBuf> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2File;
    use windows_core::Interface;
    let mut paths = Vec::new();
    for index in 0..(*count).min(POSTED_FILES_MAX as u32) {
        // SAFETY: as in `posted_objects`; `index` is below the count.
        let Ok(file) = (unsafe { objects.GetValueAtIndex(index) })
            .and_then(|object| object.cast::<ICoreWebView2File>())
        else {
            continue;
        };
        let mut path = windows_core::PWSTR::null();
        if unsafe { file.Path(&mut path) }.is_ok() {
            paths.push(PathBuf::from(webview2_com::take_pwstr(path)));
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_drop_post_with_a_plain_id_counts() {
        let id = "0b6e4c1a-7d2f-4e8a-9c3b-5f1d2e3a4b5c";
        assert_eq!(
            drop_id(&format!(r#"{{"chimaeraDrop":"{id}"}}"#)).as_deref(),
            Some(id)
        );
        // Tauri's IPC posts strings; other shapes, ids and junk are not ours.
        assert_eq!(drop_id(r#""{\"cmd\":\"dropped_paths\"}""#), None);
        assert_eq!(drop_id(r#"{"chimaeraDrop":7}"#), None);
        assert_eq!(drop_id(r#"{"chimaeraDrop":""}"#), None);
        assert_eq!(drop_id(r#"{"chimaeraDrop":"../x"}"#), None);
        assert_eq!(
            drop_id(&format!(r#"{{"chimaeraDrop":"{}"}}"#, "a".repeat(65))),
            None
        );
        assert_eq!(drop_id("not json"), None);
    }

    #[test]
    fn only_the_window_s_own_daemon_page_may_post() {
        let port = Some(43123);
        assert!(from_daemon_page(port, "http://127.0.0.1:43123/"));
        assert!(from_daemon_page(port, "http://127.0.0.1:43123/#win=w-1"));
        for source in [
            "http://127.0.0.1:43124/",
            "http://localhost:43123/",
            "https://127.0.0.1:43123/",
            "http://a0123456789abcdef01234567.localhost:43123/",
            "http://user@127.0.0.1:43123/",
            "https://example.com/",
            "about:blank",
            "",
        ] {
            assert!(!from_daemon_page(port, source), "{source}");
        }
        assert!(
            !from_daemon_page(None, "http://127.0.0.1:43123/"),
            "a window with no grant"
        );
    }

    #[test]
    fn a_drop_is_taken_once_and_only_under_its_id() {
        let stash = DropStash::default();
        let paths = vec![PathBuf::from(r"C:\Users\me\report.pdf")];
        stash.put("win-1", "a".into(), paths.clone());
        assert_eq!(stash.take("win-2", "a", 1), None, "another window's post");
        assert_eq!(stash.take("win-1", "b", 1), None, "another drop's id");
        assert_eq!(stash.take("win-1", "a", 1), Some(paths));
        assert_eq!(stash.take("win-1", "a", 1), None, "taken once");
    }

    #[test]
    fn a_drop_posted_a_file_at_a_time_waits_for_every_post() {
        let stash = DropStash::default();
        stash.put("win-1", "a".into(), vec![PathBuf::from(r"C:\a.txt")]);
        assert_eq!(stash.take("win-1", "a", 2), None, "one post of two");
        stash.put("win-1", "a".into(), vec![PathBuf::from(r"C:\b.txt")]);
        assert_eq!(
            stash.take("win-1", "a", 2),
            Some(vec![PathBuf::from(r"C:\a.txt"), PathBuf::from(r"C:\b.txt")])
        );
        // Past the wait the command takes what came.
        stash.put("win-1", "c".into(), vec![PathBuf::from(r"C:\c.txt")]);
        assert_eq!(
            stash.take("win-1", "c", 0),
            Some(vec![PathBuf::from(r"C:\c.txt")])
        );
    }

    #[test]
    fn a_drop_collects_no_more_than_the_cap() {
        let stash = DropStash::default();
        let many = |n: usize| (0..n).map(|i| PathBuf::from(format!(r"C:\{i}.txt")));
        stash.put("win-1", "a".into(), many(POSTED_FILES_MAX + 3).collect());
        stash.put("win-1", "a".into(), many(1).collect());
        let taken = stash.take("win-1", "a", 2).expect("both posts arrived");
        assert_eq!(taken.len(), POSTED_FILES_MAX);
    }

    #[test]
    fn a_later_drop_replaces_the_window_s_last_and_a_closed_window_s_goes() {
        let stash = DropStash::default();
        stash.put("win-1", "a".into(), vec![PathBuf::from(r"C:\a.txt")]);
        stash.put("win-1", "b".into(), vec![PathBuf::from(r"C:\b.txt")]);
        assert_eq!(stash.take("win-1", "a", 0), None);
        assert_eq!(
            stash.take("win-1", "b", 1),
            Some(vec![PathBuf::from(r"C:\b.txt")])
        );
        stash.put("win-1", "c".into(), Vec::new());
        stash.forget("win-1");
        assert_eq!(stash.take("win-1", "c", 0), None);
    }
}
