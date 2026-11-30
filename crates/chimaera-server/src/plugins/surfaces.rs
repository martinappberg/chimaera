//! Data surfaces: data a plugin publishes in a versioned shape that core
//! draws with views it owns (problems in the editor, a build's result, jumps
//! between a source and its PDF). Design: docs/design/plugin-platform-plan.md §4.
//!
//! - `publish(surface, key, data)` is checked here against the surface's
//!   shape and cap; the latest per (plugin, workspace, surface, key) is
//!   kept, and a small `{"type":"surface", …}` frame tells that
//!   workspace's windows to fetch it again.
//! - `diagnostics/1` and `output/1` are small and live in memory;
//!   `sourcemap/1`, `knowledge/1` and `references/1` (up to 4 MiB) are
//!   written to the plugin's output folder (`.surfaces/`), charged against
//!   its quota, and read back per request, so megabytes never sit in the
//!   daemon.
//! - `references/1` is ids a plugin answers for (`\label` keys, issue
//!   numbers): the client's reference registry turns them into chips in
//!   chats, previews and the Timeline.
//! - `status/1` (0.5) is one short line a plugin shows above a file it
//!   has an action or a file kind for, keyed by that file's
//!   workspace-relative path, with up to three buttons that come back
//!   through `screens::status_action_route`. Checked to the letter and kept
//!   with only its known keys: the client draws it as plain text. Only a
//!   manifest of api 0.5 or later may publish it or answer its buttons: an
//!   older plugin's reviewed capabilities never included a chip with
//!   buttons, and its digest does not change when it starts drawing one.
//! - A plugin keeps at most `KEYS_MAX` keys per surface and workspace.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path as AxPath, Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::AppState;

pub(crate) const SURFACES: &[&str] = &[
    "diagnostics/1",
    "output/1",
    "sourcemap/1",
    "knowledge/1",
    "references/1",
    "status/1",
];
const KEYS_MAX: usize = 256;
const KEY_MAX: usize = 512;
/// Problems per file, and per published key.
const DIAGNOSTICS_PER_FILE: usize = 200;
const DIAGNOSTICS_MAX: usize = 2000;
const TEXT_MAX: usize = 2048;
/// A source map or a Knowledge snapshot.
const LARGE_MAX: usize = 4 << 20;
/// A small surface's JSON.
const SMALL_MAX: usize = 512 << 10;
/// What one (plugin, workspace) may hold in memory across its small
/// surfaces: the daemon's RSS target is ~150 MB for everything.
const INLINE_BUDGET: usize = 2 << 20;
/// What every plugin in every workspace holds in memory together (JSON
/// bytes; parsed, several times that).
const INLINE_TOTAL: usize = 8 << 20;
const PAGES_MAX: usize = 2000;
/// references/1: id shapes per key, ids per key, and a shape's regex
/// source (the client's registry refuses longer ones, and any group).
const SHAPES_MAX: usize = 16;
/// references/1: a shape's view args made from its match, and each one's
/// length.
const MATCH_ARGS_MAX: usize = 8;
const MATCH_ARG_MAX: usize = 200;
const REF_IDS_MAX: usize = 5000;
const PATTERN_MAX: usize = 80;
/// status/1: the published JSON (its shape caps bound what is kept; this
/// bounds what is parsed), the line's and the detail's length in
/// characters, the buttons, and a button's label.
const STATUS_MAX: usize = 8 << 10;
const STATUS_TEXT_MAX: usize = 120;
const STATUS_DETAIL_MAX: usize = 400;
const STATUS_ACTIONS_MAX: usize = 3;
const STATUS_LABEL_MAX: usize = 24;
/// Unbounded repeats one alternative of a shape may have: each more one
/// next to another multiplies the backtracking a scan of a long word does
/// (the UI's `usable` in `shared/references.ts` holds the same line).
const UNBOUNDED_MAX: usize = 2;

/// The most unbounded repeats (`*`, `+`, `{n,}`) in any one `|`
/// alternative of a regex source without groups.
fn unbounded_per_alternative(pattern: &str) -> usize {
    let bytes = pattern.as_bytes();
    let (mut most, mut here, mut i, mut in_class) = (0, 0, 0, false);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'[' if !in_class => in_class = true,
            b']' if in_class => in_class = false,
            _ if in_class => {}
            b'*' | b'+' => here += 1,
            b'{' => {
                if let Some(end) = pattern[i..].find('}') {
                    if pattern[i + 1..i + end].ends_with(',') {
                        here += 1;
                    }
                    i += end + 1;
                    continue;
                }
            }
            b'|' => {
                most = most.max(here);
                here = 0;
            }
            _ => {}
        }
        i += 1;
    }
    most.max(here)
}

/// What one surface key holds: the data (small surfaces), or where it was
/// written (large ones).
#[derive(Clone)]
enum Held {
    /// The data and its JSON's size (counted against `INLINE_BUDGET`).
    Inline(Arc<Value>, usize),
    Stored(PathBuf),
}

/// (plugin, workspace) → (surface, key) → what it holds.
#[derive(Default)]
pub(crate) struct Surfaces {
    by_pair: HashMap<(String, String), BTreeMap<(String, String), Held>>,
}

impl Surfaces {
    pub(crate) fn forget_plugin(&mut self, plugin: &str) {
        self.by_pair.retain(|(p, _), _| p != plugin);
    }

    /// Switched off in `ws`: what it published there goes (it publishes
    /// again when it is on and runs).
    pub(crate) fn forget_pair(&mut self, plugin: &str, ws: &str) {
        self.by_pair.remove(&(plugin.to_string(), ws.to_string()));
    }

    /// The JSON bytes every small surface holds in memory, but `except`.
    fn inline_total(&self, except: (&(String, String), &(String, String))) -> usize {
        self.by_pair
            .iter()
            .flat_map(|(pair, m)| m.iter().map(move |(k, h)| (pair, k, h)))
            .filter(|(pair, k, _)| (*pair, *k) != except)
            .map(|(_, _, h)| match h {
                Held::Inline(_, n) => *n,
                Held::Stored(_) => 0,
            })
            .sum()
    }

    pub(crate) fn forget_workspace(&mut self, ws: &str) {
        self.by_pair.retain(|(_, w), _| w != ws);
    }
}

fn large(surface: &str) -> bool {
    matches!(surface, "sourcemap/1" | "knowledge/1" | "references/1")
}

/// Text of 1..=`max` bytes.
fn short_text(item: &Value, key: &str, path: &str, max: usize) -> Result<(), String> {
    let s = str_field(item, key, path)?;
    if s.is_empty() || s.len() > max {
        return Err(format!("{path}.{key} must be 1–{max} bytes"));
    }
    Ok(())
}

fn str_field<'a>(item: &'a Value, key: &str, path: &str) -> Result<&'a str, String> {
    item.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{path}.{key} must be text"))
}

fn opt_u64(item: &Value, key: &str, path: &str) -> Result<(), String> {
    match item.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(v) if v.as_u64().is_some() => Ok(()),
        Some(_) => Err(format!("{path}.{key} must be a whole number")),
    }
}

fn opt_text(item: &Value, key: &str, path: &str, max: usize) -> Result<(), String> {
    match item.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) if s.len() <= max => Ok(()),
        Some(_) => Err(format!("{path}.{key} must be text of at most {max} bytes")),
    }
}

/// A workspace-relative path, or `output:<path>`.
fn place(item: &Value, key: &str, path: &str) -> Result<(), String> {
    let p = str_field(item, key, path)?;
    let inner = p.strip_prefix("output:").unwrap_or(p);
    let plain = !inner.is_empty()
        && std::path::Path::new(inner)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
    if !plain || p.len() > 1024 {
        return Err(format!(
            "{path}.{key} must be a workspace path or output:<path>"
        ));
    }
    Ok(())
}

/// Text drawn on one line: no control character, and no bidirectional
/// override or isolate, which would let a line read differently from what
/// it says (a label that looks like another). `newline` lets `\n` through.
/// The one rule for plugin text a person reads: `status/1`, a `writes`
/// pattern on the card, a package write's activity note and new file name.
pub(super) fn plain_char(c: char, newline: bool) -> bool {
    !(c.is_control() && !(newline && c == '\n'))
        && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// status/1 text of `min..=max` characters (not bytes: a line of CJK is as
/// long as one of ASCII), plain (`plain_char`).
fn status_text(
    v: Option<&Value>,
    at: &str,
    min: usize,
    max: usize,
    newline: bool,
) -> Result<Option<String>, String> {
    let s = match v {
        None | Some(Value::Null) if min == 0 => return Ok(None),
        Some(Value::String(s)) => s,
        _ => return Err(format!("{at} must be text")),
    };
    let n = s.chars().count();
    if n < min || n > max {
        return Err(format!("{at} must be {min}–{max} characters"));
    }
    if !s.chars().all(|c| plain_char(c, newline)) {
        return Err(format!(
            "{at} must be plain text (no control or direction characters{})",
            if newline { " but line breaks" } else { "" }
        ));
    }
    Ok(Some(s.clone()))
}

/// An action id: `^[a-z0-9][a-z0-9_-]{0,31}$`.
pub(crate) fn status_action_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-')
}

/// status/1 checked and rebuilt with only the keys this host draws: an
/// unknown key (a later version's) is dropped, never refused, so a plugin
/// written for a newer host still shows its line here.
pub(crate) fn status_kept(data: &Value) -> Result<Value, String> {
    if !data.is_object() {
        return Err("status/1 is an object {text, tone?, detail?, actions?}".into());
    }
    let text = status_text(data.get("text"), "status/1.text", 1, STATUS_TEXT_MAX, false)?;
    let tone = match data.get("tone") {
        None | Some(Value::Null) => "info",
        Some(Value::String(t)) if matches!(t.as_str(), "info" | "ok" | "warn" | "busy") => t,
        Some(_) => return Err("status/1.tone is info, ok, warn or busy".into()),
    };
    let detail = status_text(
        data.get("detail"),
        "status/1.detail",
        0,
        STATUS_DETAIL_MAX,
        true,
    )?;
    let actions = match data.get("actions") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) if a.len() <= STATUS_ACTIONS_MAX => a.clone(),
        Some(_) => {
            return Err(format!(
                "status/1.actions is a list of at most {STATUS_ACTIONS_MAX} buttons"
            ))
        }
    };
    let mut kept = Vec::with_capacity(actions.len());
    for (i, a) in actions.iter().enumerate() {
        let at = format!("status/1.actions[{i}]");
        let id = a.get("id").and_then(Value::as_str).unwrap_or_default();
        if !status_action_id(id) {
            return Err(format!(
                "{at}.id is 1–32 of a-z, 0-9, _ and -, starting with a letter or digit"
            ));
        }
        if kept.iter().any(|k: &Value| k["id"] == id) {
            return Err(format!("{at}.id {id:?} is already a button here"));
        }
        let label = status_text(
            a.get("label"),
            &format!("{at}.label"),
            1,
            STATUS_LABEL_MAX,
            false,
        )?;
        let mut button = json!({"id": id, "label": label});
        match a.get("tone") {
            None | Some(Value::Null) => {}
            Some(Value::String(t)) if matches!(t.as_str(), "primary" | "danger") => {
                button["tone"] = json!(t);
            }
            Some(_) => return Err(format!("{at}.tone is primary or danger")),
        }
        kept.push(button);
    }
    let mut out = json!({"text": text, "tone": tone, "actions": kept});
    if let Some(detail) = detail {
        out["detail"] = json!(detail);
    }
    Ok(out)
}

/// The ids of the buttons `plugin` shows now in `ws` above `file`: None
/// when it shows no status there.
pub(crate) fn status_actions(
    state: &AppState,
    plugin: &str,
    ws: &str,
    file: &str,
) -> Option<Vec<String>> {
    let surfaces = crate::lock(&state.plugin_platform.surfaces);
    let held = surfaces
        .by_pair
        .get(&(plugin.to_string(), ws.to_string()))?
        .get(&("status/1".to_string(), file.to_string()))?;
    let Held::Inline(data, _) = held else {
        return None;
    };
    Some(
        data.get("actions")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|b| b.get("id").and_then(Value::as_str).map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// The first API whose plugins may show `status/1`.
const STATUS_API: (u64, u64) = (0, 5);

/// `status/1` is a 0.5 surface: an older manifest is refused (compared as
/// numbers, so 0.10 is later than 0.5), whatever the key.
pub(crate) fn status_api_allowed(m: &super::Manifest) -> Result<(), String> {
    if super::api_parts(&m.api).is_none_or(|v| v < STATUS_API) {
        return Err(format!(
            "status/1 needs api = \"0.5\" or later ({} declares api {:?})",
            m.name, m.api
        ));
    }
    Ok(())
}

/// Whether `m` may show a status above `key`: a plain workspace file path
/// one of its `[[actions]]` or `[[files]]` patterns matches. So a status
/// always has its plugin's action or file view beside it in the file's bar.
pub(crate) fn status_key_allowed(m: &super::Manifest, key: &str) -> Result<(), String> {
    status_api_allowed(m)?;
    if !super::screens::workspace_file(key) {
        return Err(format!(
            "status/1: {key:?} is not a file path in this workspace (relative, `/`-separated, \
             no `.` or `..`)"
        ));
    }
    let covered = m
        .actions
        .iter()
        .flat_map(|a| a.patterns.iter())
        .chain(m.files.iter().flat_map(|f| f.patterns.iter()))
        .any(|p| super::platform::matches(p, key));
    if !covered {
        return Err(format!(
            "status/1: {} has no file action or file kind for {key} (a status shows above a \
             file the plugin's `[[actions]]` or `[[files]]` patterns match)",
            m.name
        ));
    }
    Ok(())
}

/// `data` fits `surface`'s shape (the documented `…/1` schemas).
pub(crate) fn check(surface: &str, data: &Value) -> Result<(), String> {
    match surface {
        "diagnostics/1" => {
            let items = data
                .get("items")
                .and_then(Value::as_array)
                .ok_or("diagnostics/1: `items` must be a list")?;
            if items.len() > DIAGNOSTICS_MAX {
                return Err(format!(
                    "diagnostics/1: at most {DIAGNOSTICS_MAX} items per key"
                ));
            }
            let mut per_file: HashMap<&str, usize> = HashMap::new();
            for (i, item) in items.iter().enumerate() {
                let at = format!("items[{i}]");
                place(item, "file", &at)?;
                let file = item["file"].as_str().unwrap_or_default();
                let n = per_file.entry(file).or_default();
                *n += 1;
                if *n > DIAGNOSTICS_PER_FILE {
                    return Err(format!(
                        "diagnostics/1: at most {DIAGNOSTICS_PER_FILE} items for {file}"
                    ));
                }
                match item.get("severity").and_then(Value::as_str) {
                    Some("error" | "warning" | "info" | "hint") => {}
                    _ => return Err(format!("{at}.severity is error, warning, info or hint")),
                }
                if item
                    .get("line")
                    .and_then(Value::as_u64)
                    .is_none_or(|l| l == 0)
                {
                    return Err(format!("{at}.line must be a line number (from 1)"));
                }
                for key in ["column", "end_line", "end_column"] {
                    opt_u64(item, key, &at)?;
                }
                let message = str_field(item, "message", &at)?;
                if message.is_empty() || message.len() > TEXT_MAX {
                    return Err(format!("{at}.message must be 1–{TEXT_MAX} bytes"));
                }
                opt_text(item, "context", &at, TEXT_MAX)?;
                opt_text(item, "source", &at, 64)?;
            }
            Ok(())
        }
        "output/1" => {
            place(data, "source", "output/1")?;
            place(data, "output", "output/1")?;
            match data.get("state").and_then(Value::as_str) {
                Some("building" | "ok" | "errors" | "failed") => {}
                _ => return Err("output/1.state is building, ok, errors or failed".into()),
            }
            opt_text(data, "label", "output/1", 200)?;
            opt_u64(data, "finished_ms", "output/1")?;
            if let Some(log) = data.get("log").filter(|l| !l.is_null()) {
                let _ = log;
                place(data, "log", "output/1")?;
            }
            match data.get("changed_pages") {
                None | Some(Value::Null) => {}
                Some(Value::Array(pages))
                    if pages.len() <= PAGES_MAX && pages.iter().all(|p| p.as_u64().is_some()) => {}
                Some(_) => {
                    return Err(format!(
                        "output/1.changed_pages is a list of at most {PAGES_MAX} page numbers"
                    ))
                }
            }
            Ok(())
        }
        "sourcemap/1" => {
            place(data, "output", "sourcemap/1")?;
            let files = data
                .get("files")
                .and_then(Value::as_array)
                .ok_or("sourcemap/1.files must be a list of paths")?;
            if files.iter().any(|f| !f.is_string()) {
                return Err("sourcemap/1.files must be a list of paths".into());
            }
            // Each record: [file index, line, page, x, y, width, height].
            let records = data
                .get("records")
                .and_then(Value::as_array)
                .ok_or("sourcemap/1.records must be a list")?;
            for (i, r) in records.iter().enumerate() {
                let ok = r
                    .as_array()
                    .is_some_and(|a| a.len() == 7 && a.iter().all(Value::is_number));
                if !ok {
                    return Err(format!(
                        "sourcemap/1.records[{i}] is [file, line, page, x, y, width, height]"
                    ));
                }
            }
            Ok(())
        }
        "knowledge/1" => {
            if !data.is_object() {
                return Err("knowledge/1 is an object (the Knowledge snapshot)".into());
            }
            Ok(())
        }
        "references/1" => {
            let shapes = data
                .get("shapes")
                .and_then(Value::as_array)
                .ok_or("references/1.shapes must be a list")?;
            if shapes.is_empty() || shapes.len() > SHAPES_MAX {
                return Err(format!("references/1: 1–{SHAPES_MAX} shapes per key"));
            }
            for (i, shape) in shapes.iter().enumerate() {
                let at = format!("shapes[{i}]");
                short_text(shape, "kind", &at, 64)?;
                // A plain regex source: the client joins every source's
                // shapes into one scan over chat text, so no groups (and so
                // no nested quantifiers) and no anchors.
                let pattern = str_field(shape, "pattern", &at)?;
                if pattern.is_empty()
                    || pattern.len() > PATTERN_MAX
                    || pattern.contains(['(', ')', '^', '$'])
                {
                    return Err(format!(
                        "{at}.pattern is a regex source of 1–{PATTERN_MAX} bytes \
                         without groups or anchors"
                    ));
                }
                if unbounded_per_alternative(pattern) > UNBOUNDED_MAX {
                    return Err(format!(
                        "{at}.pattern has more than {UNBOUNDED_MAX} unbounded repeats \
                         (`*`, `+`, `{{n,}}`) in one alternative"
                    ));
                }
                // 0.4: every match opens this view, its args made from the
                // matched text (`"<match>"`), with no id listed for it.
                if let Some(view) = shape.get("view").filter(|v| !v.is_null()) {
                    let at = format!("{at}.view");
                    short_text(view, "view", &at, 64)?;
                    let args = view
                        .get("args_from_match")
                        .and_then(Value::as_object)
                        .ok_or_else(|| format!("{at}.args_from_match must be an object"))?;
                    if args.len() > MATCH_ARGS_MAX
                        || args.iter().any(|(k, v)| {
                            k.is_empty()
                                || k.len() > 64
                                || v.as_str().is_none_or(|v| v.len() > MATCH_ARG_MAX)
                        })
                    {
                        return Err(format!(
                            "{at}.args_from_match is at most {MATCH_ARGS_MAX} strings of at \
                             most {MATCH_ARG_MAX} bytes (\"<match>\" is the matched text)"
                        ));
                    }
                }
            }
            let ids = data
                .get("ids")
                .and_then(Value::as_array)
                .ok_or("references/1.ids must be a list")?;
            if ids.len() > REF_IDS_MAX {
                return Err(format!("references/1: at most {REF_IDS_MAX} ids per key"));
            }
            for (i, item) in ids.iter().enumerate() {
                let at = format!("ids[{i}]");
                short_text(item, "id", &at, 128)?;
                short_text(item, "key", &at, 256)?;
                short_text(item, "kind", &at, 64)?;
                short_text(item, "title", &at, 500)?;
                opt_text(item, "view", &at, 64)?;
                if let Some(span) = item.get("span").filter(|s| !s.is_null()) {
                    let at = format!("{at}.span");
                    place(span, "path", &at)?;
                    let line = span.get("line").and_then(Value::as_u64).unwrap_or(0);
                    let end = span.get("end_line").and_then(Value::as_u64);
                    if line == 0 || end.is_none_or(|e| e != 0 && e < line) {
                        return Err(format!(
                            "{at} is {{path, line, end_line}}: lines from 1, end_line \
                             ≥ line (0: to the end)"
                        ));
                    }
                }
            }
            Ok(())
        }
        "status/1" => status_kept(data).map(|_| ()),
        other => Err(format!(
            "no surface {other:?} (this chimaera draws {})",
            SURFACES.join(", ")
        )),
    }
}

/// Where a large surface's key is written in the plugin's output folder.
fn stored_path(output: &std::path::Path, surface: &str, key: &str) -> PathBuf {
    let name = crate::fs::sha256_hex(format!("{surface}\n{key}").as_bytes());
    output.join(".surfaces").join(format!(
        "{}-{}.json",
        surface.replace('/', "-"),
        &name[..24]
    ))
}

/// `publish` from `plugin` in `ws`: checked, kept, announced. `data`
/// `null` removes the key.
pub(crate) async fn publish(
    state: &AppState,
    plugin: &str,
    ws: &str,
    surface: &str,
    key: &str,
    text: &str,
) -> Result<(), String> {
    if !SURFACES.contains(&surface) {
        return Err(format!(
            "no surface {surface:?} (this chimaera draws {})",
            SURFACES.join(", ")
        ));
    }
    if key.is_empty() || key.len() > KEY_MAX {
        return Err(format!("a surface key is 1–{KEY_MAX} bytes"));
    }
    if surface == "status/1" {
        let m = super::manifest(state, plugin).ok_or_else(|| format!("no plugin {plugin}"))?;
        status_api_allowed(&m)?;
    }
    let max = if large(surface) {
        LARGE_MAX
    } else if surface == "status/1" {
        STATUS_MAX
    } else {
        SMALL_MAX
    };
    if text.len() > max {
        return Err(format!(
            "{surface} is at most {} KiB ({} KiB sent)",
            max >> 10,
            text.len() >> 10
        ));
    }
    let owned = text.to_string();
    let surface_owned = surface.to_string();
    let data = tokio::task::spawn_blocking(move || {
        let data: Value =
            serde_json::from_str(&owned).map_err(|e| format!("{surface_owned}: not JSON ({e})"))?;
        if data.is_null() {
            return Ok(data);
        }
        if surface_owned == "status/1" {
            return status_kept(&data);
        }
        check(&surface_owned, &data)?;
        Ok::<_, String>(data)
    })
    .await
    .map_err(|e| format!("checking the surface failed: {e}"))??;
    // A status names a file the plugin acts on; removing one needs no check
    // (a key it never published removes nothing).
    if surface == "status/1" && !data.is_null() {
        let m = super::manifest(state, plugin).ok_or_else(|| format!("no plugin {plugin}"))?;
        status_key_allowed(&m, key)?;
    }
    // What is kept is what was checked: a status rebuilt without its
    // unknown keys is counted at its own size.
    let kept_len = if surface == "status/1" && !data.is_null() {
        data.to_string().len()
    } else {
        text.len()
    };
    let pair = (plugin.to_string(), ws.to_string());
    let skey = (surface.to_string(), key.to_string());
    let output = super::output::folder(&state.plugin_platform.output_root, plugin, ws);
    let held = if data.is_null() {
        None
    } else if large(surface) {
        let file = stored_path(&output, surface, key);
        let rel = file
            .strip_prefix(&output)
            .map(PathBuf::from)
            .unwrap_or_default();
        // In the output folder, so under its quota (256 keys × 4 MiB would
        // be 1 GiB per surface).
        super::output::charge(state, plugin, text.len() as u64).await?;
        let bytes = text.as_bytes().to_vec();
        let dir = output.clone();
        tokio::task::spawn_blocking(move || super::output::write(&dir, &rel, &bytes))
            .await
            .map_err(|e| format!("storing the surface failed: {e}"))??;
        Some(Held::Stored(file))
    } else {
        Some(Held::Inline(Arc::new(data), kept_len))
    };
    // A stored file unpublished below, removed once the lock is let go.
    let mut dropped: Option<PathBuf> = None;
    {
        let mut surfaces = crate::lock(&state.plugin_platform.surfaces);
        let everyone_else = surfaces.inline_total((&pair, &skey));
        let held_map = surfaces.by_pair.entry(pair.clone()).or_default();
        match held {
            Some(held) => {
                let count = held_map.keys().filter(|(s, _)| s == surface).count();
                if !held_map.contains_key(&skey) && count >= KEYS_MAX {
                    return Err(format!(
                        "{surface}: at most {KEYS_MAX} keys per workspace (unpublish old ones)"
                    ));
                }
                if let Held::Inline(_, size) = &held {
                    let others: usize = held_map
                        .iter()
                        .filter(|(k, _)| **k != skey)
                        .map(|(_, h)| match h {
                            Held::Inline(_, n) => *n,
                            Held::Stored(_) => 0,
                        })
                        .sum();
                    if others + size > INLINE_BUDGET {
                        return Err(format!(
                            "{surface}: this plugin's published data here is capped at {} MiB \
                             (unpublish old keys)",
                            INLINE_BUDGET >> 20
                        ));
                    }
                    if everyone_else + size > INLINE_TOTAL {
                        return Err(format!(
                            "{surface}: the plugins' published data is capped at {} MiB on \
                             this host; try again later",
                            INLINE_TOTAL >> 20
                        ));
                    }
                }
                held_map.insert(skey, held);
            }
            None => {
                if let Some(Held::Stored(file)) = held_map.remove(&skey) {
                    dropped = Some(file);
                }
                if held_map.is_empty() {
                    surfaces.by_pair.remove(&pair);
                }
            }
        }
    }
    if let Some((dir, rel)) = dropped.as_deref().and_then(stored_parts) {
        let _ = tokio::task::spawn_blocking(move || super::output::remove(&dir, &rel)).await;
    }
    let frame = crate::ws::frames::plugin_surface(&plugin, &ws, &surface, &key);
    state.plugin_runtime.push_event(ws, frame.to_string());
    state.changes.notify_waiters();
    Ok(())
}

/// A stored surface's file as the output folder and the path beneath it
/// (`stored_path` puts it at `<output>/.surfaces/<name>`).
fn stored_parts(file: &std::path::Path) -> Option<(PathBuf, PathBuf)> {
    let dir = file.parent()?.parent()?.to_path_buf();
    let rel = file.strip_prefix(&dir).ok()?.to_path_buf();
    Some((dir, rel))
}

/// What `held` holds. A stored one is read again from a folder the
/// plugin's own programs can write: beneath it, never through a link,
/// capped, and checked again as the surface it claims to be.
async fn read_held(surface: &str, held: Held) -> Option<Value> {
    match held {
        Held::Inline(v, _) => Some((*v).clone()),
        Held::Stored(file) => {
            let surface = surface.to_string();
            tokio::task::spawn_blocking(move || {
                let (dir, rel) = stored_parts(&file)?;
                let bytes = super::output::read(&dir, &rel, 0, LARGE_MAX + 1).ok()?;
                if bytes.len() > LARGE_MAX {
                    return None;
                }
                let data: Value = serde_json::from_slice(&bytes).ok()?;
                check(&surface, &data).ok()?;
                Some(data)
            })
            .await
            .ok()
            .flatten()
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct SurfaceQuery {
    #[serde(default)]
    key: Option<String>,
    /// diagnostics/1: only this file's items; output/1: only this source's;
    /// status/1: only the status above this file (its key).
    #[serde(default)]
    file: Option<String>,
}

/// `GET /workspaces/{id}/surfaces/{kind}/{version}?key=&file=`: every
/// active plugin's published data of one surface in this workspace, as
/// `{"items": [{plugin, key, data}]}` (`file` narrows diagnostics to one
/// file, outputs to one source, and statuses to the one above that file).
pub(crate) async fn route(
    State(state): State<Arc<AppState>>,
    AxPath((ws, kind, version)): AxPath<(String, String, String)>,
    Query(q): Query<SurfaceQuery>,
) -> Response {
    let surface = format!("{kind}/{version}");
    if !SURFACES.contains(&surface.as_str()) {
        return super::not_found(&format!("surface {surface}"));
    }
    if crate::lock(&state.workspaces).get(&ws).is_none() {
        return super::not_found(&format!("workspace {ws}"));
    }
    let active: Vec<String> = super::active(&state, &ws)
        .await
        .iter()
        .map(|m| m.id.clone())
        .collect();
    let wanted: Vec<(String, String, Held)> = {
        let surfaces = crate::lock(&state.plugin_platform.surfaces);
        active
            .iter()
            .filter_map(|p| {
                surfaces
                    .by_pair
                    .get(&(p.clone(), ws.clone()))
                    .map(|m| (p, m))
            })
            .flat_map(|(p, m)| {
                m.iter()
                    .filter(|((s, k), _)| {
                        *s == surface && q.key.as_ref().is_none_or(|want| want == k)
                    })
                    .map(move |((_, k), h)| (p.clone(), k.clone(), h.clone()))
            })
            .collect()
    };
    let mut items = Vec::new();
    for (plugin, key, held) in wanted {
        let Some(mut data) = read_held(&surface, held).await else {
            continue;
        };
        if let Some(file) = &q.file {
            match surface.as_str() {
                "diagnostics/1" => {
                    if let Some(list) = data.get_mut("items").and_then(Value::as_array_mut) {
                        list.retain(|i| i.get("file").and_then(Value::as_str) == Some(file));
                        if list.is_empty() {
                            continue;
                        }
                    }
                }
                "output/1" if data.get("source").and_then(Value::as_str) != Some(file) => continue,
                "status/1" if key != *file => continue,
                _ => {}
            }
        }
        items.push(json!({"plugin": plugin, "key": key, "data": data}));
    }
    Json(json!({"surface": surface, "items": items})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_are_checked() {
        let good = json!({"items": [{"file": "main.tex", "severity": "error", "line": 3, "message": "Undefined control sequence"}]});
        check("diagnostics/1", &good).unwrap();
        for (bad, why) in [
            (
                json!({"items": [{"file": "../x", "severity": "error", "line": 1, "message": "m"}]}),
                "workspace path",
            ),
            (
                json!({"items": [{"file": "a", "severity": "fatal", "line": 1, "message": "m"}]}),
                "severity",
            ),
            (
                json!({"items": [{"file": "a", "severity": "error", "line": 0, "message": "m"}]}),
                "line",
            ),
            (
                json!({"items": [{"file": "a", "severity": "error", "line": 1}]}),
                "message",
            ),
        ] {
            let err = check("diagnostics/1", &bad).unwrap_err();
            assert!(err.contains(why), "{bad}: {err}");
        }
        let many: Vec<Value> = (0..201)
            .map(|i| json!({"file": "a", "severity": "info", "line": i + 1, "message": "m"}))
            .collect();
        assert!(check("diagnostics/1", &json!({"items": many})).is_err());
        check(
            "output/1",
            &json!({"source": "main.tex", "output": "output:main.pdf", "state": "ok", "changed_pages": [1, 3]}),
        )
        .unwrap();
        assert!(check(
            "output/1",
            &json!({"source": "main.tex", "output": "/etc/x", "state": "ok"})
        )
        .is_err());
        check(
            "sourcemap/1",
            &json!({"output": "output:main.pdf", "files": ["main.tex"], "records": [[0, 1, 1, 10.0, 20.0, 100.0, 12.0]]}),
        )
        .unwrap();
        assert!(check(
            "sourcemap/1",
            &json!({"output": "output:m.pdf", "files": [], "records": [[1, 2]]})
        )
        .is_err());
        assert!(check("nope/1", &json!({})).is_err());
    }

    #[test]
    fn references_are_ids_with_plain_shapes() {
        let good = json!({
            "shapes": [{"kind": "label", "pattern": "sec:[a-z0-9-]+|fig:[a-z0-9-]+"}],
            "ids": [
                {"id": "sec:intro", "key": "main.tex#sec:intro", "kind": "label",
                 "title": "Introduction", "span": {"path": "main.tex", "line": 5, "end_line": 9}},
                {"id": "fig:dose", "key": "fig:dose", "kind": "label", "title": "Dose response",
                 "view": "document"},
                {"id": "sec:all", "key": "k", "kind": "label", "title": "t",
                 "span": {"path": "ch/one.tex", "line": 3, "end_line": 0}},
            ],
        });
        check("references/1", &good).unwrap();
        // A shape whose every match opens a view: no ids needed. A locus
        // keeps its repeats bounded (at most two unbounded ones).
        check(
            "references/1",
            &json!({"shapes": [{"kind": "locus", "pattern": "chr[0-9XYM]{1,2}:[0-9,]{1,13}-[0-9,]{1,13}",
                "view": {"view": "genome", "args_from_match": {"locus": "<match>"}}}],
                "ids": []}),
        )
        .unwrap();
        // Two repeats in one alternative (Mycelium's topic ids) are fine;
        // a class keeps its brackets' `*` and `+` to itself.
        assert_eq!(unbounded_per_alternative("T-\\d*[A-Za-z][A-Za-z0-9]*"), 2);
        assert_eq!(
            unbounded_per_alternative("sec:[a-z0-9-]+|fig:[a-z0-9-]+"),
            1
        );
        assert_eq!(unbounded_per_alternative("F-\\d{1,4}|[*+]x"), 0);
        assert_eq!(unbounded_per_alternative("a{2,}b\\+c+"), 2);
        for (bad, why) in [
            (json!({"shapes": [], "ids": []}), "shapes per key"),
            (
                json!({"shapes": [{"kind": "locus", "pattern": "chr[0-9]+",
                    "view": {"view": "genome"}}], "ids": []}),
                "args_from_match must be an object",
            ),
            (
                json!({"shapes": [{"kind": "locus", "pattern": "chr[0-9]+",
                    "view": {"view": "genome", "args_from_match": {"locus": 7}}}], "ids": []}),
                "at most 8 strings",
            ),
            (
                json!({"shapes": [{"kind": "x", "pattern": "(a+)+"}], "ids": []}),
                "groups",
            ),
            (
                json!({"shapes": [{"kind": "x", "pattern": "\\w*\\w*\\w*Z"}], "ids": []}),
                "unbounded repeats",
            ),
            (
                json!({"shapes": [{"kind": "x", "pattern": "^F-\\d+$"}], "ids": []}),
                "without groups",
            ),
            (
                json!({"shapes": [{"kind": "x", "pattern": "F-\\d+"}],
                       "ids": [{"id": "F-1", "key": "k", "kind": "x", "title": "t",
                                "span": {"path": "../etc/passwd", "line": 1, "end_line": 1}}]}),
                "workspace path",
            ),
            (
                json!({"shapes": [{"kind": "x", "pattern": "F-\\d+"}],
                       "ids": [{"id": "F-1", "key": "k", "kind": "x", "title": "t",
                                "span": {"path": "a", "line": 4, "end_line": 2}}]}),
                "end_line",
            ),
            (
                json!({"shapes": [{"kind": "x", "pattern": "F-\\d+"}],
                       "ids": [{"id": "", "key": "k", "kind": "x", "title": "t"}]}),
                "ids[0].id",
            ),
        ] {
            let err = check("references/1", &bad).unwrap_err();
            assert!(err.contains(why), "{bad}: {err}");
        }
        let many: Vec<Value> = (0..5001)
            .map(|i| json!({"id": format!("F-{i}"), "key": i.to_string(), "kind": "x", "title": "t"}))
            .collect();
        assert!(check(
            "references/1",
            &json!({"shapes": [{"kind": "x", "pattern": "F-\\d+"}], "ids": many})
        )
        .is_err());
    }

    fn status(extra: Value) -> Value {
        let mut v = json!({"text": "2 changes waiting until PowerPoint closes"});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    #[test]
    fn a_status_is_kept_with_only_its_known_keys() {
        let kept = status_kept(&status(json!({
            "tone": "warn",
            "detail": "Slides 3 and 4.\nThey apply when the deck closes.",
            "actions": [
                {"id": "apply", "label": "Apply now", "tone": "primary", "icon": "play"},
                {"id": "discard", "label": "Discard", "tone": "danger"},
                {"id": "show_1", "label": "Show"},
            ],
            "colour": "#f00",
            "html": "<b>x</b>",
        })))
        .unwrap();
        assert_eq!(
            kept,
            json!({
                "text": "2 changes waiting until PowerPoint closes",
                "tone": "warn",
                "detail": "Slides 3 and 4.\nThey apply when the deck closes.",
                "actions": [
                    {"id": "apply", "label": "Apply now", "tone": "primary"},
                    {"id": "discard", "label": "Discard", "tone": "danger"},
                    {"id": "show_1", "label": "Show"},
                ],
            })
        );
        // The defaults: info, no buttons, no detail.
        assert_eq!(
            status_kept(&json!({"text": "ok"})).unwrap(),
            json!({"text": "ok", "tone": "info", "actions": []})
        );
        assert_eq!(
            status_kept(&json!({"text": "ok", "tone": null, "detail": null, "actions": null}))
                .unwrap(),
            json!({"text": "ok", "tone": "info", "actions": []})
        );
        // Lengths are characters: 120 CJK characters fit, 121 do not.
        assert!(status_kept(&json!({"text": "変".repeat(120)})).is_ok());
        assert!(status_kept(&json!({"text": "変".repeat(121)})).is_err());
        assert!(status_kept(&status(json!({"detail": "é".repeat(400)}))).is_ok());
        let label = "é".repeat(24);
        assert!(status_kept(&status(json!({"actions": [{"id": "a", "label": label}]}))).is_ok());
        // The same check through `check`, as `read_held` uses it.
        check("status/1", &json!({"text": "ok"})).unwrap();
    }

    #[test]
    fn a_status_outside_its_shape_or_caps_is_refused_in_words() {
        let long_label = "x".repeat(25);
        for (bad, why) in [
            (json!("text"), "is an object"),
            (json!([]), "is an object"),
            (json!({}), "text must be text"),
            (json!({"text": 7}), "text must be text"),
            (json!({"text": ""}), "1–120 characters"),
            (json!({"text": "x".repeat(121)}), "1–120 characters"),
            (json!({"text": "a\nb"}), "plain text"),
            (json!({"text": "a\tb"}), "plain text"),
            (json!({"text": "a\u{1b}[2Kb"}), "plain text"),
            (json!({"text": "a\u{7f}"}), "plain text"),
            (json!({"text": "evil\u{202e}txt.exe"}), "direction"),
            (json!({"text": "a\u{2066}b"}), "direction"),
            (
                status(json!({"tone": "error"})),
                "tone is info, ok, warn or busy",
            ),
            (status(json!({"tone": 1})), "tone is info"),
            (status(json!({"detail": 5})), "detail must be text"),
            (
                status(json!({"detail": "x".repeat(401)})),
                "0–400 characters",
            ),
            (status(json!({"detail": "a\u{0}b"})), "but line breaks"),
            (status(json!({"actions": {}})), "at most 3 buttons"),
            (
                status(json!({"actions": [
                    {"id": "a", "label": "A"}, {"id": "b", "label": "B"},
                    {"id": "c", "label": "C"}, {"id": "d", "label": "D"}]})),
                "at most 3 buttons",
            ),
            (
                status(json!({"actions": [{"label": "A"}]})),
                "actions[0].id",
            ),
            (
                status(json!({"actions": [{"id": "Apply", "label": "A"}]})),
                "actions[0].id",
            ),
            (
                status(json!({"actions": [{"id": "-a", "label": "A"}]})),
                "actions[0].id",
            ),
            (
                status(json!({"actions": [{"id": "a b", "label": "A"}]})),
                "actions[0].id",
            ),
            (
                status(json!({"actions": [{"id": "x".repeat(33), "label": "A"}]})),
                "actions[0].id",
            ),
            (
                status(json!({"actions": [{"id": "a", "label": "A"}, {"id": "a", "label": "B"}]})),
                "already a button",
            ),
            (
                status(json!({"actions": [{"id": "a"}]})),
                "label must be text",
            ),
            (
                status(json!({"actions": [{"id": "a", "label": ""}]})),
                "1–24 characters",
            ),
            (
                status(json!({"actions": [{"id": "a", "label": long_label}]})),
                "1–24 characters",
            ),
            (
                status(json!({"actions": [{"id": "a", "label": "A\nB"}]})),
                "plain text",
            ),
            (
                status(json!({"actions": [{"id": "a", "label": "A", "tone": "warn"}]})),
                "tone is primary or danger",
            ),
        ] {
            let err = status_kept(&bad).unwrap_err();
            assert!(err.contains(why), "{bad}: {err}");
        }
        assert!(status_action_id("a"));
        assert!(status_action_id("9_apply-now"));
        assert!(status_action_id(&"x".repeat(32)));
        assert!(!status_action_id(""));
        assert!(!status_action_id("_a"));
        assert!(!status_action_id("aé"));
    }

    #[test]
    fn a_status_names_a_file_its_plugin_acts_on() {
        let m = super::super::parse_manifest(
            r#"id = "demo"
name = "Demo"
version = "0.1.0"
summary = "x"
api = "0.5"

[[views]]
id = "doc"
title = "Doc"
slot = "file"

[[files]]
match = ["*.tex"]
view = "doc"
label = "LaTeX"

[[actions]]
match = ["*.pptx", "decks/**/*.docx"]
label = "Package status"
action = "pkg-note"
"#,
        )
        .unwrap();
        for ok in [
            "a.pptx",
            "talks/2026/a.pptx",
            "decks/x/y.docx",
            "ch/one.tex",
        ] {
            status_key_allowed(&m, ok).unwrap();
        }
        for (bad, why) in [
            ("notes.txt", "no file action or file kind"),
            ("other/y.docx", "no file action or file kind"),
            ("../a.pptx", "not a file path"),
            ("/abs/a.pptx", "not a file path"),
            ("a//b.pptx", "not a file path"),
            ("./a.pptx", "not a file path"),
            ("a\\b.pptx", "not a file path"),
            ("", "not a file path"),
        ] {
            let err = status_key_allowed(&m, bad).unwrap_err();
            assert!(err.contains(why), "{bad}: {err}");
        }
    }

    #[test]
    fn only_a_0_5_plugin_may_show_a_status() {
        let with_api = |api: &str| {
            super::super::parse_manifest(&format!(
                "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
                 api = \"{api}\"\n[[actions]]\nmatch = [\"*.pptx\"]\nlabel = \"Note\"\n\
                 action = \"note\"\n"
            ))
            .unwrap()
        };
        // An older plugin's reviewed capabilities never had a chip with
        // buttons: refused for publish and for the button route alike.
        for api in ["0.2", "0.3", "0.4"] {
            let m = with_api(api);
            let err = status_api_allowed(&m).unwrap_err();
            assert!(err.contains("needs api = \"0.5\" or later"), "{api}: {err}");
            let err = status_key_allowed(&m, "a.pptx").unwrap_err();
            assert!(err.contains("needs api = \"0.5\" or later"), "{api}: {err}");
        }
        // Compared as numbers: 0.10 and 1.0 come after 0.5.
        for api in ["0.5", "0.10", "1.0"] {
            status_key_allowed(&with_api(api), "a.pptx").unwrap_or_else(|e| panic!("{api}: {e}"));
        }
    }
}
