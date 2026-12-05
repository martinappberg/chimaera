//! Where the files of an OS drop on a Windows window live.
//!
//! A web view gives a dropped `File` no path, WebView2 included, but WebView2
//! lets the page hand `File` objects to the host
//! (`chrome.webview.postMessageWithAdditionalObjects`), where each arrives as
//! an `ICoreWebView2File` that knows its path. At a drop on a local window
//! the page posts the dropped files with a fresh id
//! (`web-ui/src/lib/net/native.ts::droppedPaths`), then asks `dropped_paths`
//! with that id, which takes what arrived here. The paths are those of the
//! very `File`s the page holds, so this can describe no other drag.
//!
//! Not wry's drag-drop handler, the shell's other way to the drop's
//! `CF_HDROP`: on Windows it turns WebView2's external drop off and puts its
//! own `IDropTarget` in the page's place (wry 0.57 `webview2/drag_drop.rs`),
//! so the page would never see the drop.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// The most files one post reports (the page accepts 8 files a drop).
const POSTED_FILES_MAX: u32 = 32;

/// What each window's page posted last, by window label. One entry per
/// window, replaced by its next post and taken by `dropped_paths`.
#[derive(Default)]
pub(crate) struct DropStash(Mutex<HashMap<String, Posted>>);

struct Posted {
    id: String,
    paths: Vec<PathBuf>,
}

impl DropStash {
    fn put(&self, label: &str, id: String, paths: Vec<PathBuf>) {
        self.lock().insert(label.to_string(), Posted { id, paths });
    }

    /// The paths `label`'s page posted under `id`, once. A post under
    /// another id stays (a later drop's).
    pub(crate) fn take(&self, label: &str, id: &str) -> Option<Vec<PathBuf>> {
        let mut posts = self.lock();
        if posts.get(label).is_some_and(|posted| posted.id == id) {
            posts.remove(label).map(|posted| posted.paths)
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
        let mut json = windows_core::PWSTR::null();
        // SAFETY: an out string WebView2 allocates; `take_pwstr` frees it.
        unsafe { args.WebMessageAsJson(&mut json)? };
        let Some(id) = drop_id(&webview2_com::take_pwstr(json)) else {
            return Ok(());
        };
        // A runtime without the posted-objects API reports no paths: the
        // page uploads what it dropped, as it did before.
        let paths = posted_paths(&args).unwrap_or_default();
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

/// The paths of the `File` objects posted with a message.
fn posted_paths(
    args: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2WebMessageReceivedEventArgs,
) -> windows_core::Result<Vec<PathBuf>> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2File, ICoreWebView2WebMessageReceivedEventArgs2,
    };
    use windows_core::Interface;
    let args: ICoreWebView2WebMessageReceivedEventArgs2 = args.cast()?;
    // SAFETY: COM calls on the event's own thread, on its own arguments.
    let objects = unsafe { args.AdditionalObjects()? };
    let mut count = 0u32;
    unsafe { objects.Count(&mut count)? };
    let mut paths = Vec::new();
    for index in 0..count.min(POSTED_FILES_MAX) {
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
    Ok(paths)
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
    fn a_post_is_taken_once_and_only_under_its_id() {
        let stash = DropStash::default();
        let paths = vec![PathBuf::from(r"C:\Users\me\report.pdf")];
        stash.put("win-1", "a".into(), paths.clone());
        assert_eq!(stash.take("win-2", "a"), None, "another window's post");
        assert_eq!(stash.take("win-1", "b"), None, "another drop's id");
        assert_eq!(stash.take("win-1", "a"), Some(paths));
        assert_eq!(stash.take("win-1", "a"), None, "taken once");
    }

    #[test]
    fn a_later_post_replaces_the_window_s_last_and_a_closed_window_s_goes() {
        let stash = DropStash::default();
        stash.put("win-1", "a".into(), vec![PathBuf::from(r"C:\a.txt")]);
        stash.put("win-1", "b".into(), vec![PathBuf::from(r"C:\b.txt")]);
        assert_eq!(stash.take("win-1", "a"), None);
        assert_eq!(
            stash.take("win-1", "b"),
            Some(vec![PathBuf::from(r"C:\b.txt")])
        );
        stash.put("win-1", "c".into(), Vec::new());
        stash.forget("win-1");
        assert_eq!(stash.take("win-1", "c"), None);
    }
}
