//! The frozen 0.5 world's fixture: a tool, a view, an event and 0.5's own
//! imports (`package-read`, `held`), built against plugins/api-0.5 (the SDK
//! as it was at 0.5.0), so the daemon's tests run a 0.5 component through
//! its own bindings. Never shipped.

use chimaera_plugin_api::serde_json::{json, Value};
use chimaera_plugin_api::{
    host, platform, ui, Context, Event, HoldBy, Plugin, ToolDef, ToolResult,
};

struct Fixture;

impl Plugin for Fixture {
    fn tools() -> Vec<ToolDef> {
        vec![ToolDef::new(
            "echo05",
            "Echo `text`; with `path`, that file's `held` answer and, for a zip package, its \
             sha256 and part count (package-read); and the last hold-ended path this build \
             heard.",
            json!({"type": "object", "properties": {
                "text": {"type": "string"}, "path": {"type": "string"},
                "package": {"type": "boolean"}
            }}),
        )]
    }

    fn call_tool(cx: Context, name: &str, args: Value) -> ToolResult {
        if name != "echo05" {
            return ToolResult::error(format!("unknown tool {name}"));
        }
        let text = args.get("text").and_then(Value::as_str).unwrap_or("");
        let _ = host::state_put(&cx, "last", &json!(text));
        let mut said = format!("0.5 says {text}");
        if let Some(path) = args.get("path").and_then(Value::as_str) {
            let held = match platform::held(&cx, path) {
                Ok(None) => "no",
                Ok(Some(HoldBy::Office)) => "office",
                Ok(Some(HoldBy::App)) => "app",
                Err(e) => return ToolResult::error(e),
            };
            said.push_str(&format!(" held {held}"));
            if args.get("package").and_then(Value::as_bool) == Some(true) {
                match platform::package_read(&cx, path, &[], 0, 0) {
                    Ok(view) => {
                        said.push_str(&format!(" {} {} parts", view.sha256, view.parts.len()))
                    }
                    Err(e) => return ToolResult::error(e),
                }
            }
        }
        let heard = host::state_get(&cx, "heard")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        ToolResult::text(format!("{said} (heard {heard})"))
    }

    fn on_event(cx: Context, event: Event) -> Option<String> {
        if let Event::HoldEnded(path) = event {
            let _ = host::state_put(&cx, "heard", &json!(path));
        }
        None
    }

    fn render(cx: Context, view: &str, _args: Value) -> Result<Value, String> {
        if view != "board" {
            return Err(format!("no such view {view}"));
        }
        let last = host::state_get(&cx, "last")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        Ok(ui::tree(ui::stack(vec![ui::text(&format!(
            "last: {last}"
        ))])))
    }
}

chimaera_plugin_api::export!(Fixture);
