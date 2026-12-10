//! The Rust side of the `chimaera:plugin` WIT world (`wit/chimaera.wit`,
//! package `chimaera:plugin@0.6.0`): what a Chimaera plugin implements
//! ([`Plugin`]), what it may ask the host ([`host`], and the platform's
//! [`platform`]). Design: `docs/design/plugin-system-plan.md` (the host) and
//! `docs/design/plugin-platform-plan.md` (screens, surfaces, files, settings,
//! output folders, programs) and `docs/design/rich-views-plan.md` (0.3's web
//! pages; 0.4's calls to them and reveal). 0.5 adds package reads and writes
//! ([`platform::package_read`], [`platform::package_write`], built with
//! [`PackageEdit`]) and holds ([`platform::held`], [`platform::watch_hold`],
//! the `hold-ended` event). 0.6 adds reads of the plugin's installed data
//! packs ([`platform::tool_read`], [`platform::tool_read_all`],
//! [`platform::pack_installed`]). An older plugin moves to 0.6 by bumping
//! this dependency and its manifest's `api`: every new export has a default,
//! and 0.6 adds one import only.
//!
//! A plugin is a `cdylib` crate built for `wasm32-wasip2`:
//!
//! ```ignore
//! use chimaera_plugin_api::{Context, Plugin, ToolDef, ToolResult};
//!
//! struct Hello;
//!
//! impl Plugin for Hello {
//!     fn tools() -> Vec<ToolDef> {
//!         vec![ToolDef::new("hello", "Say hello.", serde_json::json!({"type": "object"}))]
//!     }
//!     fn call_tool(_cx: Context, name: &str, _args: serde_json::Value) -> ToolResult {
//!         match name {
//!             "hello" => ToolResult::text("hello"),
//!             other => ToolResult::error(format!("unknown tool {other}")),
//!         }
//!     }
//! }
//!
//! chimaera_plugin_api::export!(Hello);
//! ```
//!
//! Built natively (tests, clippy) every host import is a stub that aborts the
//! process, so a native test must never reach a [`host`] or [`platform`]
//! call: keep pure logic in functions that take data.

// The generated guest bindings. `pub_export_macro` + `with_types_in $crate`
// (see `export!`) let a plugin crate export through this crate's bindings.
wit_bindgen::generate!({
    world: "chimaera-plugin",
    path: "wit",
    pub_export_macro: true,
    export_macro_name: "__export_chimaera_plugin",
    default_bindings_module: "chimaera_plugin_api",
});

pub use serde;
pub use serde_json;
use serde_json::Value;

pub use chimaera::plugin::types::{
    Context, Entry, Event, HoldBy, Hook, JobEnd, Level, PackageEdit, PackageView, PartBytes,
    PartInfo, PartSource, PartWrite, Session, Snapshot, Stat, ToolDef, ToolResult, WriteOutcome,
};

use exports::chimaera::plugin::plugin::Guest;
use exports::chimaera::plugin::screens::Guest as ScreensGuest;
use exports::chimaera::plugin::web::Guest as WebGuest;

/// What a plugin provides. Every function has a default, so a plugin
/// implements only what it offers; the set is the WIT world's complete
/// export list (adding one is a breaking WIT change).
pub trait Plugin {
    /// The MCP tools offered where the plugin is on. The names must equal
    /// the manifest's `provides.mcp_tools` (the host refuses the plugin
    /// otherwise).
    fn tools() -> Vec<ToolDef> {
        Vec::new()
    }

    /// The paragraph appended to the agents' MCP instructions where on.
    fn instructions() -> Option<String> {
        None
    }

    /// One tool call. `args` is the call's JSON arguments. A tool that
    /// started a job answers [`ToolResult::wait`]; the host then calls
    /// [`Plugin::tool_resume`] once the job ended.
    fn call_tool(cx: Context, name: &str, args: Value) -> ToolResult {
        let _ = (cx, args);
        ToolResult::error(format!("unknown tool {name}"))
    }

    /// The Knowledge snapshot, or `Ok(None)` when `known` (the stamp the host
    /// holds) is still current.
    fn knowledge(cx: Context, known: Option<Value>) -> Result<Option<Snapshot>, String> {
        let _ = (cx, known);
        Ok(None)
    }

    /// A read the UI makes (and a long list's next page).
    fn query(cx: Context, name: &str, args: Value) -> Result<Value, String> {
        let _ = (cx, name, args);
        Err("no such query".to_string())
    }

    /// Something happened. For a `hook` event, one returned line joins the
    /// agent's hook context.
    fn on_event(cx: Context, event: Event) -> Option<String> {
        let _ = (cx, event);
        None
    }

    /// A view's tree in the Chimaera format: `{"ui": "1", "root": <node>}`
    /// (see [`ui`]). `args`: `{"file": <path>}` for a file view, `"width"`
    /// (`narrow` or `wide`).
    fn render(cx: Context, view: &str, args: Value) -> Result<Value, String> {
        let _ = (cx, args);
        Err(format!("no such view {view}"))
    }

    /// A node's action (a button, a form's submit, a file action): the
    /// view's new tree, or `None` to keep what it shows.
    fn on_action(
        cx: Context,
        view: &str,
        action: &str,
        payload: Value,
    ) -> Result<Option<Value>, String> {
        let _ = (cx, view, payload);
        Err(format!("no such action {action}"))
    }

    /// The final answer of a tool that answered [`ToolResult::wait`], once
    /// `job` ended.
    fn tool_resume(cx: Context, name: &str, job: &str) -> ToolResult {
        let _ = (cx, job);
        ToolResult::error(format!("{name} has no answer to resume"))
    }

    /// 0.3: a tar of the pages and libraries the manifest's `[web]` names,
    /// usually `include_bytes!` of one the plugin's build made. The host asks
    /// once per installed build. Empty: the plugin has no pages.
    fn web_bundle() -> Vec<u8> {
        Vec::new()
    }
}

/// Wire a type implementing [`Plugin`] to the component's exports. Invoke
/// once, at the crate root of a plugin: `chimaera_plugin_api::export!(MyPlugin);`
#[macro_export]
macro_rules! export {
    ($ty:ident) => {
        $crate::__export_chimaera_plugin!($ty with_types_in $crate);
    };
}

/// The JSON-text exports are parsed here, once, so a plugin sees values.
impl<T: Plugin> Guest for T {
    fn tools() -> Vec<ToolDef> {
        T::tools()
    }

    fn instructions() -> Option<String> {
        T::instructions()
    }

    fn call_tool(cx: Context, name: String, args: String) -> ToolResult {
        match serde_json::from_str(&args) {
            Ok(args) => T::call_tool(cx, &name, args),
            Err(err) => ToolResult::error(format!("{name}: the arguments are not JSON ({err})")),
        }
    }

    fn knowledge(cx: Context, known: Option<String>) -> Result<Option<Snapshot>, String> {
        // A stamp that no longer parses is simply not current.
        let known = known.and_then(|k| serde_json::from_str(&k).ok());
        T::knowledge(cx, known)
    }

    fn query(cx: Context, name: String, args: String) -> Result<String, String> {
        let args = serde_json::from_str(&args).map_err(|e| format!("arguments: {e}"))?;
        T::query(cx, &name, args).map(|v| v.to_string())
    }

    fn on_event(cx: Context, event: Event) -> Option<String> {
        T::on_event(cx, event)
    }
}

impl<T: Plugin> ScreensGuest for T {
    fn render(cx: Context, view: String, args: String) -> Result<String, String> {
        let args = serde_json::from_str(&args).unwrap_or(Value::Null);
        T::render(cx, &view, args).map(|v| v.to_string())
    }

    fn on_action(
        cx: Context,
        view: String,
        action: String,
        payload: String,
    ) -> Result<String, String> {
        let payload = serde_json::from_str(&payload).unwrap_or(Value::Null);
        T::on_action(cx, &view, &action, payload).map(|v| v.unwrap_or(Value::Null).to_string())
    }

    fn tool_resume(cx: Context, name: String, job: String) -> ToolResult {
        T::tool_resume(cx, &name, &job)
    }
}

impl<T: Plugin> WebGuest for T {
    fn web_bundle() -> Vec<u8> {
        T::web_bundle()
    }
}

impl ToolDef {
    /// A tool definition; `input_schema` is the tool's JSON Schema.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        ToolDef {
            name: name.into(),
            description: description.into(),
            input_schema: input_schema.to_string(),
        }
    }
}

impl ToolResult {
    /// A successful result the model reads as text.
    pub fn text(text: impl Into<String>) -> Self {
        ToolResult {
            text: text.into(),
            is_error: false,
            wait: None,
        }
    }

    /// A failed call; the model reads the text.
    pub fn error(text: impl Into<String>) -> Self {
        ToolResult {
            text: text.into(),
            is_error: true,
            wait: None,
        }
    }

    /// The answer waits for `job` (one [`platform::job_start`] returned):
    /// the host holds the agent's call until the job ends, then asks
    /// [`Plugin::tool_resume`]. `text` is what the agent reads if the job
    /// outlasts the hold ("still building").
    pub fn wait(job: impl Into<String>, text: impl Into<String>) -> Self {
        ToolResult {
            text: text.into(),
            is_error: false,
            wait: Some(job.into()),
        }
    }

    /// The answer waits for a call to one of the plugin's pages (one
    /// [`platform::web_call`] returned), as [`ToolResult::wait`] does for a
    /// job: in [`Plugin::tool_resume`] read the page's answer with
    /// [`platform::web_call_result`]. `text` is what the agent reads if the
    /// page outlasts the hold.
    pub fn wait_call(call: impl Into<String>, text: impl Into<String>) -> Self {
        Self::wait(call, text)
    }
}

impl PackageEdit {
    /// An edit that changes nothing yet; add parts with the builder methods.
    pub fn new() -> Self {
        PackageEdit {
            replace: Vec::new(),
            add: Vec::new(),
            remove: Vec::new(),
            over_hold: false,
            note: None,
        }
    }

    fn part(name: impl Into<String>, source: PartSource) -> PartWrite {
        PartWrite {
            name: name.into(),
            source,
        }
    }

    /// Replace the part `name` (one the package has) with `bytes`.
    pub fn replace(mut self, name: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.replace
            .push(Self::part(name, PartSource::Bytes(bytes.into())));
        self
    }

    /// Replace the part `name` with a workspace file, streamed by the host.
    pub fn replace_file(mut self, name: impl Into<String>, path: impl Into<String>) -> Self {
        self.replace
            .push(Self::part(name, PartSource::File(path.into())));
        self
    }

    /// Replace the part `name` with a file of the plugin's output folder.
    pub fn replace_output(mut self, name: impl Into<String>, path: impl Into<String>) -> Self {
        self.replace
            .push(Self::part(name, PartSource::Output(path.into())));
        self
    }

    /// Add the part `name` (one the package lacks) with `bytes`.
    pub fn add(mut self, name: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.add
            .push(Self::part(name, PartSource::Bytes(bytes.into())));
        self
    }

    /// Add the part `name` from a workspace file (`[access] files =
    /// "read"`), streamed by the host: a picture or a film.
    pub fn add_file(mut self, name: impl Into<String>, path: impl Into<String>) -> Self {
        self.add
            .push(Self::part(name, PartSource::File(path.into())));
        self
    }

    /// Add the part `name` from a file of the plugin's output folder.
    pub fn add_output(mut self, name: impl Into<String>, path: impl Into<String>) -> Self {
        self.add
            .push(Self::part(name, PartSource::Output(path.into())));
        self
    }

    /// Remove the part `name` (one the package has).
    pub fn remove(mut self, name: impl Into<String>) -> Self {
        self.remove.push(name.into());
        self
    }

    /// Write even while a person has the file open elsewhere.
    pub fn over_hold(mut self, yes: bool) -> Self {
        self.over_hold = yes;
        self
    }

    /// One line for the activity log (at most 200 characters).
    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

impl Default for PackageEdit {
    fn default() -> Self {
        Self::new()
    }
}

impl Snapshot {
    /// A Knowledge snapshot: `stamp` changes when the source files do;
    /// `data` is the fixed shape the Knowledge view reads.
    pub fn new(stamp: &Value, data: &Value) -> Self {
        Snapshot {
            stamp: stamp.to_string(),
            data: data.to_string(),
        }
    }
}

/// What a plugin may ask the host (as in 0.1). Every call is bounded by the
/// host; fallible calls return the host's reason as text. The manifest's
/// `[access]` decides which reads answer.
///
/// The host serves each call for the workspace and session it made the
/// call for; the `cx` argument is the one the plugin was handed.
pub mod host {
    use super::chimaera::plugin::host as raw;
    use super::{Context, Entry, Level, Session, Stat};
    use serde_json::Value;

    /// A workspace file's bytes, at most `cap` (the host clamps to 8 MiB).
    /// `path` is workspace-relative; no component may be a symlink.
    pub fn read(cx: &Context, path: &str, cap: u32) -> Result<Vec<u8>, String> {
        raw::read(cx, path, cap)
    }

    /// [`read`] from `offset` (0.3): at most `cap` bytes (clamped to 8 MiB),
    /// empty at or past the end. For a header past the first 8 MiB, or the
    /// records an index points at.
    pub fn read_at(cx: &Context, path: &str, offset: u64, cap: u32) -> Result<Vec<u8>, String> {
        raw::read_at(cx, path, offset, cap)
    }

    /// Size, mtime and kind of a workspace path (never through a symlink).
    pub fn stat(cx: &Context, path: &str) -> Result<Stat, String> {
        raw::stat(cx, path)
    }

    /// A workspace directory's entries, at most `cap` (clamped to 4,096).
    pub fn list(cx: &Context, path: &str, cap: u32) -> Result<Vec<Entry>, String> {
        raw::list(cx, path, cap)
    }

    /// A value this plugin stored in this workspace, if any (in memory or
    /// kept durably with [`super::platform::state_keep`]).
    pub fn state_get(cx: &Context, key: &str) -> Result<Option<Value>, String> {
        raw::state_get(cx, key)
            .map(|text| serde_json::from_str(&text).map_err(|e| format!("state {key}: {e}")))
            .transpose()
    }

    /// Store a value for this plugin in this workspace (64 KiB per plugin per
    /// workspace, in memory, gone on a daemon restart). `null` removes it.
    pub fn state_put(cx: &Context, key: &str, value: &Value) -> Result<(), String> {
        raw::state_put(cx, key, &value.to_string())
    }

    /// The workspace's sessions.
    pub fn sessions(cx: &Context) -> Vec<Session> {
        raw::sessions(cx)
    }

    /// Append an entry to the workspace Timeline; the new entry's seq. The
    /// host accepts `{"kind":"note","to":…,"text":…}` from a session's call
    /// and rate-caps appends per session.
    pub fn timeline_append(cx: &Context, entry: &Value) -> Result<u64, String> {
        raw::timeline_append(cx, &entry.to_string())
    }

    /// The newest Timeline entries of `kinds`, newest first, at most `limit`.
    pub fn timeline_recent(cx: &Context, kinds: &[&str], limit: u32) -> Result<Vec<Value>, String> {
        let kinds: Vec<String> = kinds.iter().map(|k| k.to_string()).collect();
        raw::timeline_recent(cx, &kinds, limit)
            .iter()
            .map(|text| serde_json::from_str(text).map_err(|e| format!("timeline entry: {e}")))
            .collect()
    }

    /// A frame on the UI's event bus for windows showing this workspace:
    /// `{"type":"plugin","plugin":<id>,"workspace":<id>, ...event}`. `event`
    /// must be a JSON object.
    pub fn emit(cx: &Context, event: &Value) {
        raw::emit(cx, &event.to_string())
    }

    /// Wall-clock milliseconds since the Unix epoch.
    pub fn now_ms() -> u64 {
        raw::now_ms()
    }

    /// A line in the daemon's log, tagged with the plugin.
    pub fn log(level: Level, message: &str) {
        raw::log(level, message)
    }
}

/// What 0.2 adds for a plugin to ask: its output folder, data surfaces,
/// screens' invalidation, the watch set, declared settings, durable state,
/// the roots, and programs run as jobs. Bounded by the host like [`host`].
pub mod platform {
    use super::chimaera::plugin::platform as raw;
    use super::{Context, Entry, HoldBy, PackageEdit, PackageView, WriteOutcome};
    use serde_json::Value;

    /// Bytes of a file in the plugin's output folder for this workspace,
    /// from `offset`, at most `cap` (≤ 8 MiB a call).
    pub fn output_read(cx: &Context, path: &str, offset: u64, cap: u32) -> Result<Vec<u8>, String> {
        raw::output_read(cx, path, offset, cap)
    }

    /// A folder of the output folder, at most `cap` entries.
    pub fn output_list(cx: &Context, path: &str, cap: u32) -> Result<Vec<Entry>, String> {
        raw::output_list(cx, path, cap)
    }

    /// Write a file into the output folder (≤ 8 MiB; folders on its path
    /// are made).
    pub fn output_write(cx: &Context, path: &str, bytes: &[u8]) -> Result<(), String> {
        raw::output_write(cx, path, bytes)
    }

    /// Remove a file or folder of the output folder.
    pub fn output_remove(cx: &Context, path: &str) -> Result<(), String> {
        raw::output_remove(cx, path)
    }

    /// Publish a data surface (`diagnostics/1`, `output/1`, `sourcemap/1`,
    /// `knowledge/1`, `references/1`) under `key`.
    pub fn publish(cx: &Context, surface: &str, key: &str, data: &Value) -> Result<(), String> {
        raw::publish(cx, surface, key, &data.to_string())
    }

    /// Remove a published surface.
    pub fn unpublish(cx: &Context, surface: &str, key: &str) -> Result<(), String> {
        raw::publish(cx, surface, key, "null")
    }

    /// Tell windows showing `view` to render it again.
    pub fn invalidate(cx: &Context, view: &str) {
        raw::invalidate(cx, view)
    }

    /// The workspace paths (≤ 256) whose changes arrive as `file-changed`;
    /// replaces the previous set.
    pub fn watch(cx: &Context, paths: &[String]) -> Result<(), String> {
        raw::watch(cx, paths)
    }

    /// A declared setting's value: the user's, else its default.
    pub fn setting(cx: &Context, key: &str) -> Option<Value> {
        raw::setting_get(cx, key).and_then(|text| serde_json::from_str(&text).ok())
    }

    /// Store `value` durably under `key` (survives a restart); `null`
    /// removes it. Read it back with [`super::host::state_get`].
    pub fn state_keep(cx: &Context, key: &str, value: &Value) -> Result<(), String> {
        raw::state_keep(cx, key, &value.to_string())
    }

    /// The absolute workspace root and output folder.
    pub struct Roots {
        pub workspace: String,
        pub output: String,
    }

    pub fn roots(cx: &Context) -> Roots {
        let v: Value = serde_json::from_str(&raw::roots(cx)).unwrap_or(Value::Null);
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        Roots {
            workspace: s("workspace"),
            output: s("output"),
        }
    }

    /// Run a declared program as a job: `spec` is
    /// `{"program", "args", "cwd"?, "env"?, "stdin"?, "wall_s"?, "label"?, "priority"?}`.
    /// The job's id; `job-finished` arrives when it ends.
    pub fn job_start(cx: &Context, spec: &Value) -> Result<String, String> {
        raw::job_start(cx, &spec.to_string())
    }

    /// `{"state": "queued"|"running"|"done", "exit"?, "timed_out"?, ...}`.
    pub fn job_status(cx: &Context, id: &str) -> Value {
        serde_json::from_str(&raw::job_status(cx, id)).unwrap_or(Value::Null)
    }

    pub fn job_cancel(cx: &Context, id: &str) {
        raw::job_cancel(cx, id)
    }

    /// A declared side program: `{"installed", "version", "found_on_path", ...}`.
    /// For a data tool (0.6, `kind = "data"`): `{"kind": "data", "packs":
    /// [{"pack", "version", "installed", "current", ...}]}`.
    pub fn tool_state(cx: &Context, tool: &str) -> Value {
        serde_json::from_str(&raw::tool_state(cx, tool)).unwrap_or(Value::Null)
    }

    /// The most the host answers to one [`tool_read`].
    const TOOL_READ_MAX: u32 = 8 << 20;

    /// Bytes of `path` inside the installed data pack `pack` of this
    /// plugin's data tool `tool` (0.6; `[[tools]] kind = "data"`), from
    /// `offset`, at most `cap` (≤ 8 MiB a call). `path` is relative to the
    /// pack's folder; `..`, absolute paths, dot-names and links are refused,
    /// and so is a pack that is not installed at the manifest's version.
    /// The host allows 600 reads a minute per plugin and workspace.
    pub fn tool_read(
        cx: &Context,
        tool: &str,
        pack: &str,
        path: &str,
        offset: u64,
        cap: u32,
    ) -> Result<Vec<u8>, String> {
        raw::tool_read(cx, tool, pack, path, offset, cap)
    }

    /// The whole of `path` in a data pack (0.6), read 8 MiB at a time until
    /// a short read. A file longer than `max` bytes is an error, and no more
    /// than `max` + 1 bytes are ever held, so `max` bounds the memory used.
    pub fn tool_read_all(
        cx: &Context,
        tool: &str,
        pack: &str,
        path: &str,
        max: usize,
    ) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let want = (max - out.len())
                .saturating_add(1)
                .min(TOOL_READ_MAX as usize) as u32;
            let got = raw::tool_read(cx, tool, pack, path, out.len() as u64, want)?;
            let short = got.len() < want as usize;
            out.extend_from_slice(&got);
            if out.len() > max {
                return Err(format!("{path} is larger than {max} bytes"));
            }
            if short {
                return Ok(out);
            }
        }
    }

    /// Whether the data pack `pack` of `tool` is installed at the version
    /// the manifest declares (0.6), so [`tool_read`] can read it; from
    /// [`tool_state`]. A pack installed at an older version reads as not
    /// installed until the person updates it.
    pub fn pack_installed(cx: &Context, tool: &str, pack: &str) -> bool {
        pack_current(&tool_state(cx, tool), pack)
    }

    /// [`pack_installed`]'s reading of a `tool_state` answer: pure, so a
    /// native test can check it.
    pub(crate) fn pack_current(state: &Value, pack: &str) -> bool {
        state
            .get("packs")
            .and_then(Value::as_array)
            .and_then(|packs| {
                packs
                    .iter()
                    .find(|p| p.get("pack").and_then(Value::as_str) == Some(pack))
            })
            .is_some_and(|p| {
                p.get("installed").is_some_and(|i| i.is_object())
                    && p.get("current").and_then(Value::as_bool) == Some(true)
            })
    }

    /// A call to one of the plugin's own pages (0.4): the `web` node `id`
    /// in view `view`, its `chimaera.handle(method, fn)`.
    #[derive(Debug, Clone, Default, serde::Serialize)]
    pub struct WebCall {
        pub view: String,
        pub id: String,
        pub method: String,
        pub args: Value,
        /// A file view's file (workspace-relative): which file the page
        /// shows, for the window's node and the headless host's render.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub file: Option<String>,
        /// Skip any window and ask a fresh headless page.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        pub fresh: bool,
    }

    /// Ask the page of `web` node `id` in `view` to run `method` with
    /// `args` (0.4). The window showing that node answers, else a headless
    /// browser on this host. Returns the call's id at once: answer
    /// [`super::ToolResult::wait_call`] with it and read the answer with
    /// [`web_call_result`] in `tool_resume`.
    pub fn web_call(
        cx: &Context,
        view: &str,
        id: &str,
        method: &str,
        args: &Value,
    ) -> Result<String, String> {
        web_call_with(
            cx,
            &WebCall {
                view: view.into(),
                id: id.into(),
                method: method.into(),
                args: args.clone(),
                ..WebCall::default()
            },
        )
    }

    /// [`web_call`] with a file or `fresh`.
    pub fn web_call_with(cx: &Context, call: &WebCall) -> Result<String, String> {
        let spec = serde_json::to_string(call).map_err(|e| e.to_string())?;
        raw::web_call(cx, &spec)
    }

    /// A call's answer (0.4): `Ok(Some(value))` once the page answered,
    /// `Ok(None)` while it still waits, `Err(why)` when it failed.
    pub fn web_call_result(cx: &Context, call: &str) -> Result<Option<Value>, String> {
        match raw::web_call_result(cx, call)? {
            Some(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| format!("the page's answer is not JSON: {e}")),
            None => Ok(None),
        }
    }

    /// Open one of the plugin's views beside the calling session, without
    /// taking focus (0.4): `{"view", "args"?}` for a tab view, `{"file",
    /// "args"?}` for a file it claims. Only from a session's own call, at
    /// most 4 a minute per session. What happened, in words.
    pub fn reveal(cx: &Context, spec: &Value) -> Result<String, String> {
        raw::reveal(cx, &spec.to_string())
    }

    /// Read a zip package in the workspace (0.5; `[access] files = "read"`):
    /// its sha256, its part list, and the named `parts` from `offset` (the
    /// first part only when several are named), at most `cap` bytes in all
    /// (≤ 8 MiB). No names: the list alone. One call reads one version.
    pub fn package_read(
        cx: &Context,
        path: &str,
        parts: &[&str],
        offset: u64,
        cap: u32,
    ) -> Result<PackageView, String> {
        let parts: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
        raw::package_read(cx, path, &parts, offset, cap)
    }

    /// Change a zip package the manifest's `[access] writes` covers (0.5).
    /// `source: None` edits `target` in place, and `expect` must be its
    /// sha256 as last read. `source: Some(path)` (a workspace path, or
    /// `output:<path>`) is read, edited and written to `target`; `expect:
    /// None` then means `target` must not exist yet. Never writes over a
    /// version it was not told about: [`WriteOutcome::Changed`] then carries
    /// the hash on disk, and [`WriteOutcome::Held`] says a person has the
    /// file open and the edit did not say `over_hold`.
    pub fn package_write(
        cx: &Context,
        target: &str,
        source: Option<&str>,
        expect: Option<&str>,
        edit: &PackageEdit,
    ) -> Result<WriteOutcome, String> {
        raw::package_write(cx, target, source, expect, edit)
    }

    /// Whether a person has `path` open elsewhere (0.5): an office app on
    /// this host, or the Chimaera app's round trip.
    pub fn held(cx: &Context, path: &str) -> Result<Option<HoldBy>, String> {
        raw::held(cx, path)
    }

    /// Hear `hold-ended(path)` once, when `path` stops being held (0.5;
    /// declare `hold-ended` in `[provides] events`). A path not held now is
    /// an error. In memory only: after a daemon restart, ask [`held`] again.
    pub fn watch_hold(cx: &Context, path: &str) -> Result<(), String> {
        raw::watch_hold(cx, path)
    }
}

/// Screens in the Chimaera format (`ui/1`): small helpers for the JSON tree
/// a view returns. Every node is `{"type": …, props…}`; see
/// `docs/agent-guides/plugins.md` ("Screens") for every node and prop.
pub mod ui {
    use serde_json::{json, Value};

    /// A view's tree.
    pub fn tree(root: Value) -> Value {
        json!({"ui": "1", "root": root})
    }

    pub fn stack(children: Vec<Value>) -> Value {
        json!({"type": "stack", "children": children})
    }

    pub fn row(children: Vec<Value>) -> Value {
        json!({"type": "row", "children": children})
    }

    pub fn section(title: &str, children: Vec<Value>) -> Value {
        json!({"type": "section", "title": title, "children": children})
    }

    pub fn text(text: &str) -> Value {
        json!({"type": "text", "text": text})
    }

    pub fn heading(text: &str) -> Value {
        json!({"type": "heading", "text": text})
    }

    /// A button whose click reaches `on_action(view, action, payload)`.
    pub fn button(label: &str, action: &str, payload: Value) -> Value {
        json!({"type": "button", "label": label, "action": action, "payload": payload})
    }

    pub fn callout(text: &str, tone: &str) -> Value {
        json!({"type": "callout", "text": text, "tone": tone})
    }

    /// Where the question of one of your jobs that says `ask` shows (its
    /// program declares `asks`): drawn only while that job asks, with the
    /// question, a masked field or Yes/No, Submit and Cancel, under a
    /// heading that always names the program and says your plugin runs it
    /// (`label` is shown beside it, never in its place). The host hands the
    /// answer to the program, not to your plugin. `fallback` is what an
    /// older chimaera draws instead (say, the terminal command to run).
    pub fn signin(job: &str, label: Option<&str>, fallback: Value) -> Value {
        let mut node = json!({"type": "signin", "job": job, "fallback": fallback});
        if let Some(label) = label {
            node["label"] = json!(label);
        }
        node
    }
}

#[cfg(test)]
mod tests {
    use super::platform::pack_current;
    use serde_json::json;

    #[test]
    fn a_pack_is_installed_only_at_the_declared_version() {
        let state = json!({"tool": "icons", "kind": "data", "packs": [
            {"pack": "a", "installed": {"version": "1"}, "current": true},
            {"pack": "b", "installed": {"version": "0"}, "current": false},
            {"pack": "c", "installed": null, "current": false},
        ]});
        assert!(pack_current(&state, "a"));
        assert!(!pack_current(&state, "b"));
        assert!(!pack_current(&state, "c"));
        assert!(!pack_current(&state, "d"));
        assert!(!pack_current(&json!(null), "a"));
        assert!(!pack_current(&json!({"installed": true}), "a"));
    }
}
