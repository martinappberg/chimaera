//! The view's DevTools protocol: a method call and its answer, the isolated
//! worlds scripts run in, `js` over `Runtime.evaluate`, and a capture of a
//! view that may be asleep.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::AppHandle;
use tokio::sync::oneshot;
use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use windows::core::HSTRING;

use super::super::bridge::{on_main, JsFail, Realm};
use super::{live, with_pane, with_pane_mut, AGENT_WORLD, WORLD};

/// Call a DevTools method on `webview`; `done` gets its result object, or
/// the error as text. Main thread, for the shell's own small calls: the
/// answer is parsed here. A call WebView2 refuses outright drops `done`
/// unrun.
pub(super) fn cdp_send(
    webview: &ICoreWebView2,
    method: &str,
    params: &Value,
    done: impl FnOnce(Result<Value, String>) + 'static,
) {
    cdp_send_raw(webview, method, params, move |answer| {
        done(answer.map(|text| serde_json::from_str(&text).unwrap_or(Value::Null)))
    });
}

/// `cdp_send`, with the answer as the text it came in: a screenshot is tens
/// of MB of it, which the UI thread hands on unparsed.
fn cdp_send_raw(
    webview: &ICoreWebView2,
    method: &str,
    params: &Value,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
        move |status: windows::core::Result<()>, answer: String| {
            let result = match status {
                Ok(()) => Ok(answer),
                Err(e) if answer.trim().is_empty() => Err(e.message()),
                Err(_) => Err(protocol_error(&answer)),
            };
            // A panic must not unwind into WebView2.
            let _ = catch_unwind(AssertUnwindSafe(|| done(result)));
            Ok(())
        },
    ));
    // SAFETY: a live web view on the main thread; the strings outlive the
    // call, which copies them.
    let sent = unsafe {
        webview.CallDevToolsProtocolMethod(
            &HSTRING::from(method),
            &HSTRING::from(params.to_string()),
            &handler,
        )
    };
    if let Err(e) = sent {
        tracing::debug!(method, error = %e, "pane view: DevTools call refused");
    }
}

/// The message of a DevTools error object, or the text as it came.
fn protocol_error(answer: &str) -> String {
    serde_json::from_str::<Value>(answer)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| answer.to_string())
}

/// Call a DevTools method on view `label` and wait for its answer, parsed
/// off the UI thread.
pub(super) async fn cdp(
    app: &AppHandle,
    label: &str,
    method: &'static str,
    params: Value,
) -> Result<Value, JsFail> {
    let text = cdp_text(app, label, method, params).await?;
    Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// `cdp`, with the answer as its text.
async fn cdp_text(
    app: &AppHandle,
    label: &str,
    method: &'static str,
    params: Value,
) -> Result<String, JsFail> {
    let (tx, rx) = oneshot::channel::<Result<String, JsFail>>();
    let label = label.to_string();
    app.run_on_main_thread(move || {
        let Some(live) = live(&label) else {
            let _ = tx.send(Err(JsFail::Gone("no such view".into())));
            return;
        };
        cdp_send_raw(&live.webview, method, &params, move |result| {
            let _ = tx.send(result.map_err(JsFail::Script));
        });
    })
    .map_err(|e| JsFail::Gone(e.to_string()))?;
    rx.await
        .map_err(|_| JsFail::Gone("the view closed".into()))?
}

/// The execution context of isolated world `world` in the view's main
/// frame, made if the document has none yet.
async fn world_context(app: &AppHandle, label: &str, world: &str) -> Result<i64, JsFail> {
    for fresh in [false, true] {
        let known = if fresh {
            None
        } else {
            with_pane(label, |pane| pane.frame.clone()).flatten()
        };
        let frame = match known {
            Some(frame) => frame,
            None => {
                let tree = cdp(app, label, "Page.getFrameTree", json!({})).await?;
                let Some(id) = tree["frameTree"]["frame"]["id"].as_str() else {
                    return Err(JsFail::Script("the page has no frame yet".into()));
                };
                let id = id.to_string();
                let keep = id.clone();
                let label = label.to_string();
                let _ = on_main(app, move || {
                    with_pane_mut(&label, |pane| pane.frame = Some(keep));
                    Ok(())
                })
                .await;
                id
            }
        };
        let made = cdp(
            app,
            label,
            "Page.createIsolatedWorld",
            json!({"frameId": frame, "worldName": world}),
        )
        .await;
        match made {
            Ok(answer) => {
                if let Some(id) = answer["executionContextId"].as_i64() {
                    return Ok(id);
                }
            }
            Err(JsFail::Gone(why)) => return Err(JsFail::Gone(why)),
            // A frame id from before the page was swapped: ask again once.
            Err(JsFail::Script(why)) if fresh => return Err(JsFail::Script(why)),
            Err(JsFail::Script(_)) => {}
        }
    }
    Err(JsFail::Script("the page has no script world yet".into()))
}

/// What a DevTools exception says: the error's own description (its message
/// and stack), or the protocol's text.
fn exception_text(details: &Value) -> String {
    details["exception"]["description"]
        .as_str()
        .or_else(|| details["exception"]["value"].as_str())
        .or_else(|| details["text"].as_str())
        .unwrap_or("the script failed")
        .to_string()
}

/// The expression that runs `source` (an async function body) with string
/// arguments. Each argument is a JSON string literal, which is a JavaScript
/// one: nothing of it is read as code.
fn call_expression(source: &str, args: &[(&'static str, String)]) -> String {
    let names: Vec<&str> = args.iter().map(|(k, _)| *k).collect();
    let values: Vec<String> = args
        .iter()
        .map(|(_, v)| Value::String(v.clone()).to_string())
        .collect();
    format!(
        "(async function ({}) {{\n{source}\n}})({})",
        names.join(", "),
        values.join(", ")
    )
}

/// Run `source` (an async function body) in view `label` and wait for its
/// answer (`Ok(None)` = it returned nothing, or something other than a
/// string). `bridge.rs`'s `js` hook.
pub(in super::super) async fn js(
    app: &AppHandle,
    label: String,
    realm: Realm,
    source: String,
    args: Vec<(&'static str, String)>,
) -> Result<Option<String>, JsFail> {
    let mut params = json!({
        "expression": call_expression(&source, &args),
        "awaitPromise": true,
        "returnByValue": true,
    });
    match realm {
        Realm::Page => {}
        Realm::Bridge => params["contextId"] = world_context(app, &label, WORLD).await?.into(),
        Realm::Agent => params["contextId"] = world_context(app, &label, AGENT_WORLD).await?.into(),
    }
    let answer = cdp(app, &label, "Runtime.evaluate", params).await?;
    if let Some(details) = answer.get("exceptionDetails") {
        return Err(JsFail::Script(exception_text(details)));
    }
    Ok(answer["result"]["value"].as_str().map(str::to_string))
}

/// A capture answers within this (a full page is the slow case).
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);

/// A capture of view `label` starts (`on`) or ends. A sleeping view
/// (hidden, not an agent's) draws while any capture of it is under way; the
/// answer to a start is whether this capture counts as one of those, and so
/// must be ended.
async fn capturing(app: &AppHandle, label: &str, on: bool) -> Result<bool, String> {
    let key = label.to_string();
    on_main(app, move || {
        let turn = with_pane_mut(&key, |pane| {
            let sleeping = !pane.shown && !pane.awake(Instant::now());
            if on {
                if !sleeping {
                    return (false, None);
                }
                pane.capturing += 1;
                (true, pane.live.clone())
            } else {
                pane.capturing = pane.capturing.saturating_sub(1);
                let rest = sleeping && pane.capturing == 0;
                (true, pane.live.clone().filter(|_| rest))
            }
        });
        let Some((counted, live)) = turn else {
            return Err("no such view".to_string());
        };
        if let Some(live) = live {
            // SAFETY: a live controller on the main thread, no registry
            // borrow.
            let _ = unsafe { live.controller.SetIsVisible(on) };
        }
        Ok(counted)
    })
    .await
}

/// `Page.captureScreenshot` on view `label`: the image, base64. A view
/// asleep with its hidden pane (a background tab, a menu over it) does not
/// draw, and a capture would wait for a frame that never comes: it draws for
/// the length of the capture, behind its hidden box.
pub(super) async fn capture(app: &AppHandle, label: &str, params: Value) -> Result<String, String> {
    const NOTHING: &str = "the view drew nothing";
    let counted = capturing(app, label, true).await?;
    let shot = tokio::time::timeout(
        CAPTURE_TIMEOUT,
        cdp_text(app, label, "Page.captureScreenshot", params),
    )
    .await;
    if counted {
        // Shown or woken meanwhile: it keeps drawing.
        let _ = capturing(app, label, false).await;
    }
    let text = shot
        .map_err(|_| NOTHING.to_string())?
        .map_err(JsFail::text)?;
    // Tens of MB for a full page: read off the async workers too, and the
    // image is moved out, never copied again.
    tauri::async_runtime::spawn_blocking(move || shot_data(&text))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| NOTHING.to_string())
}

/// The image of a `Page.captureScreenshot` answer.
fn shot_data(answer: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Shot {
        data: String,
    }
    serde_json::from_str::<Shot>(answer)
        .ok()
        .map(|shot| shot.data)
}

#[cfg(test)]
mod tests {
    use super::{call_expression, protocol_error, shot_data};

    #[test]
    fn arguments_are_string_literals_never_code() {
        let source = call_expression(
            "return arg;",
            &[("arg", "\"); alert(1); (\"\u{2028}</script>".to_string())],
        );
        assert!(source.starts_with("(async function (arg) {\nreturn arg;\n})("));
        // The argument is one JSON string: its quote is escaped.
        assert!(source.ends_with("(\"\\\"); alert(1); (\\\"\u{2028}</script>\")"));
    }

    #[test]
    fn a_capture_answer_gives_up_its_image() {
        assert_eq!(
            shot_data(r#"{"data":"iVBORw0KGgo="}"#).as_deref(),
            Some("iVBORw0KGgo=")
        );
        assert_eq!(shot_data("{}"), None);
        assert_eq!(shot_data(""), None);
    }

    #[test]
    fn a_protocol_error_reads_as_its_message() {
        assert_eq!(
            protocol_error(r#"{"code":-32000,"message":"Cannot find context"}"#),
            "Cannot find context"
        );
        assert_eq!(protocol_error("not json"), "not json");
    }
}
