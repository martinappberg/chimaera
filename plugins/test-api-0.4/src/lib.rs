//! The frozen 0.4 world's fixture: a tool, a view, an event and a few host
//! calls, built against plugins/api-0.4 (the SDK as it was at 0.4.0), so the
//! daemon's tests run a 0.4 component through its own bindings. Never
//! shipped.

use chimaera_plugin_api::serde_json::{json, Value};
use chimaera_plugin_api::{host, ui, Context, Event, Plugin, ToolDef, ToolResult};

struct Fixture;

impl Plugin for Fixture {
    fn tools() -> Vec<ToolDef> {
        vec![ToolDef::new(
            "echo04",
            "Echo `text`, with the bytes of `path` from `offset` (host.read-at), and the last \
             file-changed path this build heard.",
            json!({"type": "object", "properties": {
                "text": {"type": "string"}, "path": {"type": "string"},
                "offset": {"type": "number"}
            }}),
        )]
    }

    fn call_tool(cx: Context, name: &str, args: Value) -> ToolResult {
        if name != "echo04" {
            return ToolResult::error(format!("unknown tool {name}"));
        }
        let text = args.get("text").and_then(Value::as_str).unwrap_or("");
        let _ = host::state_put(&cx, "last", &json!(text));
        let read = match args.get("path").and_then(Value::as_str) {
            Some(path) => {
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0);
                match host::read_at(&cx, path, offset, 16) {
                    Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Err(e) => return ToolResult::error(e),
                }
            }
            None => String::new(),
        };
        let heard = host::state_get(&cx, "heard")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        ToolResult::text(format!("0.4 says {text}{read} (heard {heard})"))
    }

    fn on_event(cx: Context, event: Event) -> Option<String> {
        if let Event::FileChanged(path) = event {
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
