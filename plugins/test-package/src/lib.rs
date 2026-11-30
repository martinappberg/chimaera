//! The package fixture (API 0.5): one MCP tool per 0.5 import, so the
//! daemon's tests drive `package-read`, `package-write`, `held`,
//! `watch-hold` and the `status/1` surface through a real component, and a
//! log of what it heard (`hold-ended`, status actions). Never shipped.

use chimaera_plugin_api::serde_json::{json, Map, Value};
use chimaera_plugin_api::{
    host, platform, Context, Event, HoldBy, PackageEdit, Plugin, ToolDef, ToolResult, WriteOutcome,
};

struct Fixture;

fn schema() -> Value {
    json!({"type": "object"})
}

fn hold_name(by: HoldBy) -> &'static str {
    match by {
        HoldBy::Office => "office",
        HoldBy::App => "app",
    }
}

/// Standard base64 with padding: a part that is not UTF-8 text.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// `{name: text}` pairs of an argument object.
fn pairs(args: &Value, key: &str) -> Vec<(String, String)> {
    args.get(key)
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// What the fixture heard, kept in state: `{"held_ended": [..], "actions": [..]}`.
fn log(cx: &Context) -> Value {
    host::state_get(cx, "log")
        .ok()
        .flatten()
        .unwrap_or_else(|| json!({"held_ended": [], "actions": []}))
}

fn log_push(cx: &Context, key: &str, value: Value) {
    let mut all = log(cx);
    if let Some(list) = all.get_mut(key).and_then(Value::as_array_mut) {
        list.push(value);
    }
    let _ = host::state_put(cx, "log", &all);
}

fn answer(value: Value) -> ToolResult {
    ToolResult::text(value.to_string())
}

fn read(cx: &Context, args: &Value) -> ToolResult {
    let Some(path) = str_arg(args, "path") else {
        return ToolResult::error("path is required");
    };
    let names: Vec<String> = args
        .get("parts")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let cap = args.get("cap").and_then(Value::as_u64).unwrap_or(1 << 20) as u32;
    match platform::package_read(cx, path, &names, offset, cap) {
        Ok(view) => answer(json!({
            "sha256": view.sha256,
            "size": view.size,
            "parts": view.parts.iter().map(|p| json!({"name": p.name, "size": p.size})).collect::<Vec<_>>(),
            "data": view.data.iter().map(|d| match std::str::from_utf8(&d.bytes) {
                Ok(text) => json!({"name": d.name, "text": text, "truncated": d.truncated}),
                Err(_) => json!({"name": d.name, "base64": base64(&d.bytes), "truncated": d.truncated}),
            }).collect::<Vec<_>>(),
        })),
        Err(e) => ToolResult::error(e),
    }
}

fn write(cx: &Context, args: &Value) -> ToolResult {
    let Some(target) = str_arg(args, "target") else {
        return ToolResult::error("target is required");
    };
    let mut edit = PackageEdit::new();
    for (name, text) in pairs(args, "replace") {
        edit = edit.replace(name, text.into_bytes());
    }
    for (name, text) in pairs(args, "add") {
        edit = edit.add(name, text.into_bytes());
    }
    for (name, path) in pairs(args, "add_file") {
        edit = edit.add_file(name, path);
    }
    for (name, path) in pairs(args, "add_output") {
        edit = edit.add_output(name, path);
    }
    if let Some(list) = args.get("remove").and_then(Value::as_array) {
        for name in list.iter().filter_map(Value::as_str) {
            edit = edit.remove(name);
        }
    }
    if args.get("over_hold").and_then(Value::as_bool) == Some(true) {
        edit = edit.over_hold(true);
    }
    if let Some(note) = str_arg(args, "note") {
        edit = edit.note(note);
    }
    match platform::package_write(
        cx,
        target,
        str_arg(args, "source"),
        str_arg(args, "expect"),
        &edit,
    ) {
        Ok(WriteOutcome::Written(hash)) => answer(json!({"written": hash})),
        Ok(WriteOutcome::Changed(hash)) => answer(json!({"changed": hash})),
        Ok(WriteOutcome::Held(by)) => answer(json!({"held": hold_name(by)})),
        Err(e) => ToolResult::error(e),
    }
}

fn held(cx: &Context, args: &Value) -> ToolResult {
    let Some(path) = str_arg(args, "path") else {
        return ToolResult::error("path is required");
    };
    let held = match platform::held(cx, path) {
        Ok(h) => h,
        Err(e) => return ToolResult::error(e),
    };
    let mut watching = false;
    if args.get("watch").and_then(Value::as_bool) == Some(true) {
        if let Err(e) = platform::watch_hold(cx, path) {
            return ToolResult::error(e);
        }
        watching = true;
    }
    answer(json!({"held": held.map(hold_name), "watching": watching}))
}

fn status(cx: &Context, args: &Value) -> ToolResult {
    let Some(path) = str_arg(args, "path") else {
        return ToolResult::error("path is required");
    };
    let data = match args.get("text") {
        None | Some(Value::Null) => Value::Null,
        Some(_) => {
            let mut data = Map::new();
            for key in ["text", "tone", "detail", "actions"] {
                if let Some(v) = args.get(key) {
                    data.insert(key.into(), v.clone());
                }
            }
            Value::Object(data)
        }
    };
    match platform::publish(cx, "status/1", path, &data) {
        Ok(()) => answer(json!({"published": !data.is_null()})),
        Err(e) => ToolResult::error(e),
    }
}

impl Plugin for Fixture {
    fn tools() -> Vec<ToolDef> {
        vec![
            ToolDef::new(
                "pkg_read",
                "package-read: {path, parts?, offset?, cap?}.",
                schema(),
            ),
            ToolDef::new(
                "pkg_write",
                "package-write: {target, source?, expect?, replace?, add?, add_file?, \
                 add_output?, remove?, over_hold?, note?}.",
                schema(),
            ),
            ToolDef::new(
                "pkg_held",
                "held, then watch-hold: {path, watch?}.",
                schema(),
            ),
            ToolDef::new(
                "pkg_status",
                "Publish status/1 for {path, text?, tone?, detail?, actions?}; no text removes it.",
                schema(),
            ),
            ToolDef::new("pkg_log", "What the fixture heard.", schema()),
        ]
    }

    fn call_tool(cx: Context, name: &str, args: Value) -> ToolResult {
        match name {
            "pkg_read" => read(&cx, &args),
            "pkg_write" => write(&cx, &args),
            "pkg_held" => held(&cx, &args),
            "pkg_status" => status(&cx, &args),
            "pkg_log" => answer(log(&cx)),
            other => ToolResult::error(format!("unknown tool {other}")),
        }
    }

    fn on_event(cx: Context, event: Event) -> Option<String> {
        if let Event::HoldEnded(path) = event {
            log_push(&cx, "held_ended", json!(path));
        }
        None
    }

    fn on_action(
        cx: Context,
        _view: &str,
        action: &str,
        payload: Value,
    ) -> Result<Option<Value>, String> {
        let file = payload
            .get("file")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if payload.get("status").and_then(Value::as_bool) == Some(true) {
            log_push(&cx, "actions", json!({"action": action, "file": file}));
        }
        Ok(Some(json!({"message": format!("{action} on {file}")})))
    }
}

chimaera_plugin_api::export!(Fixture);

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn base64_pads() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(&[0xff, 0xfe]), "//4=");
    }
}
