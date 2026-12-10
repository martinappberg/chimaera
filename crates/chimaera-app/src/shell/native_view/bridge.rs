//! The pane bridge's platform-neutral half: what a bridge message means, the
//! navigation and popup policy a view's events run, and the shell's calls
//! into the bridge. The platform half (`mac.rs`, `win.rs`) brings the
//! message text in, carries script calls out and loads URLs; it answers
//! these hooks, the same functions on each:
//!
//! - `view_state(label)`: the view's `ViewState`, read without a mutable
//!   borrow of its registry (a policy callback can run under a read);
//! - `with_bridge(label, f)`: `f` over the fields the bridge changes
//!   (`BridgeMut`), kept free of native calls;
//! - `intercept(label, kind, event)`: a report the platform handles itself
//!   before the shared rules (true = consumed);
//! - `load_later(label, url)`: load `url` once the native callback under way
//!   has returned (loading from inside one re-enters it);
//! - `js(app, label, realm, source, args)`: run an async function body in
//!   the view and answer its string result.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::Value;
use tauri::AppHandle;
use tokio::sync::oneshot;

use super::drive::{Injections, InputKind};
use super::native;
use super::Policy;

/// Set by the first `show`; every native callback reaches the app through
/// it.
pub(super) static APP: OnceLock<AppHandle> = OnceLock::new();

/// A message larger than this is dropped (the bridge caps its own text far
/// below it; this bounds what a misbehaving page could make us parse).
pub(super) const MESSAGE_MAX: usize = 256 * 1024;

/// Where a script call runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Realm {
    /// The bridge's world: only the shell's own fixed scripts (`call`,
    /// `fire`), never an agent's.
    Bridge,
    /// The agent's own world (`AGENT_WORLD` on each platform): nothing of
    /// the shell's in it.
    Agent,
    Page,
}

/// Why a script or protocol call failed: the view is gone, or the page (or
/// the engine) refused it.
#[derive(Debug)]
pub(super) enum JsFail {
    Gone(String),
    Script(String),
}

impl JsFail {
    pub(super) fn text(self) -> String {
        match self {
            JsFail::Gone(s) | JsFail::Script(s) => s,
        }
    }
}

/// What the shared half reads of a view (`native::view_state`).
#[derive(Debug, Clone, Copy)]
pub(super) struct ViewState {
    /// An agent's own view: every focus/link/chord/selection report is the
    /// agent's.
    pub(super) agent: bool,
    /// Reports that an injected action causes are dropped until then.
    pub(super) quiet_until: Option<Instant>,
}

impl ViewState {
    /// Whether the bridge's user-gesture reports now come from the agent.
    fn agent_active(&self, now: Instant) -> bool {
        self.agent || self.quiet_until.is_some_and(|t| now < t)
    }
}

/// What the shared half changes of a view (`native::with_bridge`).
pub(super) struct BridgeMut<'a> {
    /// The last link the user clicked (trusted, reported by the bridge).
    pub(super) link: &'a mut Option<(String, Instant)>,
    /// Injected input waiting for the bridge's report (take-over).
    pub(super) injections: &'a mut Injections,
}

/// A `native-view` event for view `label`'s owner, tagged with its id.
pub(super) fn notify(label: &str, event: Value) {
    let Some(app) = APP.get() else { return };
    let Value::Object(mut event) = event else {
        return;
    };
    let Some((owner, id)) = super::owner_of(app, label) else {
        return;
    };
    event.insert("id".into(), id.into());
    let _ = super::super::deliver_to(app, &owner, "native-view", &event);
}

/// One bridge message (its text, as the platform received it) → a
/// `native-view` event on the view's owner.
pub(super) fn forward(label: &str, text: &str) {
    if text.len() > MESSAGE_MAX {
        return;
    }
    let Ok(Value::Object(event)) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let kind = event.get("kind").and_then(|k| k.as_str()).unwrap_or("");
    let now = Instant::now();
    // Trusted input, for take-over: matched against what the shell
    // injected; only the user's (unmatched) becomes an event.
    if kind == "input" {
        let reported = event
            .get("type")
            .and_then(|t| t.as_str())
            .and_then(InputKind::of_report);
        let user = reported.is_some_and(|input| {
            native::with_bridge(label, |pane| pane.injections.report(input, now)).unwrap_or(false)
        });
        if user {
            notify(label, serde_json::json!({"kind": "user_input"}));
        }
        return;
    }
    if native::intercept(label, kind, &event) {
        return;
    }
    if super::agent_driven(kind)
        && native::view_state(label).is_some_and(|pane| pane.agent_active(now))
    {
        return;
    }
    // A trusted link click is the shell's own business (see `clicked`).
    if kind == "link" {
        if let Some(href) = event.get("href").and_then(|h| h.as_str()) {
            let href = href.to_string();
            native::with_bridge(label, |pane| *pane.link = Some((href, Instant::now())));
        }
        return;
    }
    notify(label, Value::Object(event));
}

/// Whether `url` is the link the user just clicked in view `label` (the
/// bridge reports trusted clicks; a script's `a.click()` is a link
/// activation to the engine too, so its navigation type can't tell).
/// Consumed: one click lets one URL out.
fn clicked(label: &str, url: &tauri::Url) -> bool {
    native::with_bridge(label, |pane| pane.link.take())
        .flatten()
        .is_some_and(|(href, at)| super::link_lets_out(&href, at, Instant::now(), url))
}

/// A main-frame navigation to `url` in view `label`: true = let it load.
/// A proxied app's root-form URL is loaded again under its prefix, and a
/// link out goes to the user's browser only if the user clicked it.
pub(super) fn main_frame(label: &str, url: &tauri::Url) -> bool {
    let Some(app) = APP.get() else { return false };
    match super::main_frame_policy(app, label, url) {
        Policy::Allow => true,
        Policy::Rescue(rescued) => {
            native::load_later(label, rescued);
            false
        }
        Policy::HandOff(out) => {
            if clicked(label, &out) {
                super::hand_off(&out);
            }
            false
        }
    }
}

/// A frame inside the page loads as it would in an iframe: the page is
/// already sandboxed, and its own frames are its business — except in an
/// agent's own view, which frames only inline documents and its daemon (an
/// agent must not reach the open web through an iframe). True = let it
/// load.
pub(super) fn sub_frame(label: &str, url: &tauri::Url) -> bool {
    let Some(app) = APP.get() else { return false };
    if url.scheme() == "file" {
        return false;
    }
    let agent = native::view_state(label).is_none_or(|pane| pane.agent);
    !agent || super::agent_subframe_allowed(app, label, url)
}

/// `target="_blank"` and `window.open`: never a new view. A click on a web
/// link goes to the user's browser; a same-app page opens in this view.
pub(super) fn popup(label: &str, url: tauri::Url) {
    let Some(app) = APP.get() else { return };
    match super::main_frame_policy(app, label, &url) {
        Policy::Allow => native::load_later(label, url),
        Policy::Rescue(rescued) => native::load_later(label, rescued),
        Policy::HandOff(out) => {
            if clicked(label, &out) {
                super::hand_off(&out);
            }
        }
    }
}

/// The source that calls `__chimaeraPaneView.<method>(JSON.parse(arg))`
/// and answers its JSON.
pub(super) fn bridge_call(method: &str) -> String {
    format!(
        "const b = globalThis.__chimaeraPaneView;\
         if (b === undefined || typeof b.{method} !== 'function') return 'null';\
         return JSON.stringify(b.{method}(JSON.parse(arg)) ?? null);"
    )
}

/// A bridge call (rings, region, the pill) answers within this.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Call `__chimaeraPaneView.<method>(arg)` in the bridge's world and answer
/// its JSON result (`null` when the bridge isn't there yet).
pub(super) async fn call(
    app: &AppHandle,
    label: String,
    method: &'static str,
    arg: Value,
) -> Result<Value, String> {
    let answer = tokio::time::timeout(
        CALL_TIMEOUT,
        native::js(
            app,
            label,
            Realm::Bridge,
            bridge_call(method),
            vec![("arg", arg.to_string())],
        ),
    )
    .await
    .map_err(|_| "the page didn't answer in time (busy, or still loading)".to_string())?
    .map_err(JsFail::text)?;
    match answer {
        Some(text) => Ok(serde_json::from_str(&text).unwrap_or(Value::Null)),
        None => Ok(Value::Null),
    }
}

/// Run `f` on the main thread and wait for its answer.
pub(super) async fn on_main<T: Send + 'static>(
    app: &AppHandle,
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = oneshot::channel::<Result<T, String>>();
    app.run_on_main_thread(move || {
        let result = catch_unwind(AssertUnwindSafe(f))
            .unwrap_or_else(|_| Err("the shell failed on that action".into()));
        let _ = tx.send(result);
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|_| "the view closed".to_string())?
}

#[cfg(test)]
mod tests {
    use super::bridge_call;

    #[test]
    fn a_bridge_call_names_only_the_method_and_parses_its_argument() {
        let source = bridge_call("region");
        assert!(source.contains("typeof b.region !== 'function'"));
        assert!(source.contains("b.region(JSON.parse(arg))"));
        assert!(source.starts_with("const b = globalThis.__chimaeraPaneView;"));
    }
}
