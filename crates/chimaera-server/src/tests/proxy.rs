//! Browser-pane reverse proxy: mint policy, the streaming data plane, the
//! absolute-path rescue, and the WebSocket tunnel — driven against real
//! in-test TCP targets (the proxy dials real sockets, so oneshot works).

use super::support::*;
use crate::*;

use axum::http::HeaderMap;

/// A tiny raw HTTP/1.1 target: echoes the request line + interesting headers
/// as JSON (marker "echo-target"), and answers /redirect with a 302 to an
/// absolute path — the shape Jupyter's login/lab redirects have.
async fn spawn_echo_target() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                    if buf.len() > 64 * 1024 {
                        return;
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let mut lines = head.lines();
                let reqline = lines.next().unwrap_or_default().to_string();
                let mut headers = std::collections::HashMap::new();
                for l in lines {
                    if let Some((k, v)) = l.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let path = reqline.split_whitespace().nth(1).unwrap_or("").to_string();
                let resp = if path.starts_with("/redirect") {
                    "HTTP/1.1 302 Found\r\nLocation: /lab?next=1\r\nContent-Length: 0\r\n\
                     Connection: close\r\n\r\n"
                        .to_string()
                } else if path.starts_with("/headers") {
                    // What Jupyter-class apps send: their own cookies, an
                    // anti-framing policy, and a redirect to their own address.
                    let own = headers.get("host").cloned().unwrap_or_default();
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{own}/tree\r\n\
                         Set-Cookie: _xsrf=x1; Path=/; SameSite=Lax\r\n\
                         Set-Cookie: chimaera_app=forged; Path=/\r\n\
                         Content-Security-Policy: frame-ancestors 'self'; default-src 'self'\r\n\
                         X-Frame-Options: DENY\r\nContent-Length: 0\r\n\
                         Connection: close\r\n\r\n"
                    )
                } else {
                    let body = serde_json::json!({
                        "marker": "echo-target",
                        "path": path,
                        "host": headers.get("host"),
                        "origin": headers.get("origin"),
                        "referer": headers.get("referer"),
                        "cookie": headers.get("cookie"),
                        "guard": headers.get("x-chimaera-proxied"),
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    addr
}

async fn mint(state: &Arc<AppState>, host: &str, port: u16) -> String {
    let (status, body) = request(
        state,
        Method::POST,
        "/api/v1/proxy",
        Some(serde_json::json!({"host": host, "port": port})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["id"].as_str().unwrap().to_string()
}

/// Oneshot GET with arbitrary extra headers, returning the raw response.
async fn get_with_headers(
    state: &Arc<AppState>,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, bytes::Bytes) {
    let mut builder = Request::builder().method(Method::GET).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let res = app(state.clone())
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes)
}

fn body_json(bytes: &bytes::Bytes) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap_or(serde_json::Value::Null)
}

#[tokio::test]
async fn mint_requires_bearer_and_validates_targets() {
    let state = test_state_with_port(9700);

    // No bearer → 401 (the middleware, like every /api/v1 route).
    let res = app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/proxy")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"host":"127.0.0.1","port":8888}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Garbage hosts are refused before any classification.
    for bad in ["user@host", "host x", "-oProxyCommand=x", ""] {
        let (status, _) = request(
            &state,
            Method::POST,
            "/api/v1/proxy",
            Some(serde_json::json!({"host": bad, "port": 8888})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "host {bad:?}");
    }

    // The daemon's own port is not a proxy target (same-origin loop).
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/proxy",
        Some(serde_json::json!({"host": "localhost", "port": 9700})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // A host that is neither loopback, this host, nor a compute node needs
    // explicit confirmation…
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/proxy",
        Some(serde_json::json!({"host": "elsewhere.example.org", "port": 8888})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"], "confirm_required");

    // …and is minted once the user confirmed.
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/proxy",
        Some(serde_json::json!({"host": "elsewhere.example.org", "port": 8888, "confirm": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["id"].as_str().unwrap().starts_with("p-"));

    // The daemon's own hostname qualifies without confirmation.
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/proxy",
        Some(serde_json::json!({"host": "testhost", "port": 8888})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn mint_is_idempotent_per_target() {
    let state = test_state();
    let a = mint(&state, "127.0.0.1", 18888).await;
    let b = mint(&state, "127.0.0.1", 18888).await;
    let c = mint(&state, "127.0.0.1", 18889).await;
    assert_eq!(a, b, "same target, same session");
    assert_ne!(a, c, "different port, different session");
}

#[tokio::test]
async fn proxied_request_streams_back_with_headers_rewritten() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let id = mint(&state, "127.0.0.1", target.port()).await;

    let (status, headers, bytes) = get_with_headers(
        &state,
        &format!("/proxy/{id}/hello/world?x=1&y=2"),
        &[
            ("origin", "http://127.0.0.1:9700"),
            ("referer", &format!("http://127.0.0.1:9700/proxy/{id}/lab")),
            ("cookie", &format!("chimaera_proxy={id}; _xsrf=keepme")),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let echo = body_json(&bytes);
    assert_eq!(echo["marker"], "echo-target");
    assert_eq!(
        echo["path"], "/hello/world?x=1&y=2",
        "prefix stripped, query kept"
    );
    assert_eq!(
        echo["host"],
        format!("127.0.0.1:{}", target.port()),
        "a loopback target is presented as loopback (Jupyter allow_remote_access)"
    );
    assert_eq!(
        echo["origin"],
        format!("http://127.0.0.1:{}", target.port()),
        "Origin moves to the loopback authority (Jupyter WS origin checks)"
    );
    assert_eq!(
        echo["referer"],
        format!("http://127.0.0.1:{}/lab", target.port()),
        "Referer is de-prefixed and re-homed; the proxy id never leaks upstream"
    );
    assert_eq!(
        echo["cookie"], "_xsrf=keepme",
        "our rescue cookie is stripped"
    );
    assert_eq!(echo["guard"], "1", "loop-guard header travels upstream");
    assert_eq!(
        header_str(&headers, "referrer-policy"),
        "same-origin",
        "injected when the app sets none"
    );
}

#[tokio::test]
async fn redirects_rewrite_under_the_prefix_and_documents_claim_the_cookie() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let id = mint(&state, "127.0.0.1", target.port()).await;

    let (status, headers, _) = get_with_headers(
        &state,
        &format!("/proxy/{id}/redirect"),
        &[("sec-fetch-dest", "iframe"), ("accept", "text/html")],
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        header_str(&headers, "location"),
        format!("/proxy/{id}/lab?next=1"),
        "absolute-path Location comes back under the prefix"
    );
    let cookie = header_str(&headers, "set-cookie");
    assert!(
        cookie.starts_with(&format!("chimaera_proxy={id};")),
        "document navigation claims the rescue cookie: {cookie}"
    );
    assert!(cookie.contains("HttpOnly"), "{cookie}");

    // A subresource fetch does NOT claim the cookie.
    let (_, headers, _) =
        get_with_headers(&state, &format!("/proxy/{id}/static/main.js"), &[]).await;
    assert!(headers.get("set-cookie").is_none());
}

#[tokio::test]
async fn bare_proxy_id_redirects_to_slash_form() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let id = mint(&state, "127.0.0.1", target.port()).await;
    let (status, headers, _) =
        get_with_headers(&state, &format!("/proxy/{id}?token=abc"), &[]).await;
    assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        header_str(&headers, "location"),
        format!("/proxy/{id}/?token=abc"),
        "query (Jupyter's ?token=) survives the slash redirect"
    );

    // The slashed form IS the app's root document — it must reach the target,
    // never fall through to the SPA shell (axum's {*path} refuses an empty
    // tail, so this needs its own route; found live as a workbench-in-a-pane
    // recursion).
    let (status, _, bytes) = get_with_headers(&state, &format!("/proxy/{id}/"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let echo = body_json(&bytes);
    assert_eq!(echo["marker"], "echo-target");
    assert_eq!(echo["path"], "/");
}

#[tokio::test]
async fn fallback_rescues_absolute_paths_via_cookie_and_referer() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let id = mint(&state, "127.0.0.1", target.port()).await;

    // Cookie rescue (what a WebSocket handshake or redirected navigation has).
    let (status, _, bytes) = get_with_headers(
        &state,
        "/static/lab/main.js?v=1",
        &[("cookie", &format!("chimaera_proxy={id}"))],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let echo = body_json(&bytes);
    assert_eq!(echo["marker"], "echo-target");
    assert_eq!(
        echo["path"], "/static/lab/main.js?v=1",
        "original path, unprefixed"
    );

    // Referer rescue (what a page's subresource/XHR requests carry).
    let (status, _, bytes) = get_with_headers(
        &state,
        "/api/kernels?1",
        &[("referer", &format!("http://x/proxy/{id}/lab"))],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_json(&bytes)["path"], "/api/kernels?1");

    // A dead id rescues nothing.
    let (_, _, bytes) = get_with_headers(
        &state,
        "/static/x.js",
        &[(
            "cookie",
            "chimaera_proxy=p-deadbeefdeadbeefdeadbeefdeadbeef",
        )],
    )
    .await;
    assert_ne!(body_json(&bytes)["marker"], "echo-target");
}

#[tokio::test]
async fn workbench_surface_is_never_rescued() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let id = mint(&state, "127.0.0.1", target.port()).await;
    let cookie = format!("chimaera_proxy={id}");

    // "/" is the app shell, cookie or not.
    let (_, _, bytes) = get_with_headers(&state, "/", &[("cookie", &cookie)]).await;
    assert_ne!(
        body_json(&bytes)["marker"],
        "echo-target",
        "/ must stay chimaera"
    );

    // A top-level document navigation is the workbench, not a pane iframe.
    let (_, _, bytes) = get_with_headers(
        &state,
        "/anything",
        &[("cookie", &cookie), ("sec-fetch-dest", "document")],
    )
    .await;
    assert_ne!(
        body_json(&bytes)["marker"],
        "echo-target",
        "top-level navigations must stay chimaera"
    );

    // Reserved daemon namespaces are never proxied.
    let (status, _, bytes) = get_with_headers(&state, "/api/v1/nope", &[("cookie", &cookie)]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_ne!(body_json(&bytes)["marker"], "echo-target");
    let (_, _, bytes) = get_with_headers(&state, "/ws/nope", &[("cookie", &cookie)]).await;
    assert_ne!(body_json(&bytes)["marker"], "echo-target");

    // A STALE chimaera chunk (missing /assets/*, workbench Referer) must 404,
    // NOT get cookie-rescued to the app — else a redeploy silently breaks the
    // SPA for anyone with a browser pane open. `/assets/` is chimaera's own
    // namespace; only a proxied app's asset (which carries a /proxy Referer)
    // is rescued there.
    let (status, _, bytes) =
        get_with_headers(&state, "/assets/index-OLD.js", &[("cookie", &cookie)]).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "stale workbench chunk must 404"
    );
    assert_ne!(body_json(&bytes)["marker"], "echo-target");
    // …but a proxied app's own /assets bundle (with a /proxy/{id} Referer, the
    // shape marimo's subresource requests have) is still rescued.
    let (status, _, bytes) = get_with_headers(
        &state,
        "/assets/app.js",
        &[("referer", &format!("http://x/proxy/{id}/"))],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body_json(&bytes)["marker"],
        "echo-target",
        "a proxied app's /assets bundle still rescues via its Referer"
    );
}

#[tokio::test]
async fn unknown_revoked_and_unreachable_sessions_answer_honestly() {
    let state = test_state();

    // Unknown id → the expired page.
    let (status, headers, _) = get_with_headers(&state, "/proxy/p-nosuchsession/x", &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(header_str(&headers, "x-chimaera-proxy"), "expired");

    // Unreachable target → the 502 page (mint a port nothing listens on).
    let port = {
        let sock = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        sock.local_addr().unwrap().port()
    };
    let id = mint(&state, "127.0.0.1", port).await;
    let (status, headers, _) = get_with_headers(&state, &format!("/proxy/{id}/x"), &[]).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(header_str(&headers, "x-chimaera-proxy"), "unreachable");

    // Revoked → expired.
    let (status, _) = request(&state, Method::DELETE, &format!("/api/v1/proxy/{id}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, headers, _) = get_with_headers(&state, &format!("/proxy/{id}/x"), &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(header_str(&headers, "x-chimaera-proxy"), "expired");
}

#[tokio::test]
async fn loop_guard_refuses_re_proxied_requests() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let id = mint(&state, "127.0.0.1", target.port()).await;
    let (status, headers, _) = get_with_headers(
        &state,
        &format!("/proxy/{id}/x"),
        &[("x-chimaera-proxied", "1")],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(header_str(&headers, "x-chimaera-proxy"), "loop");
}

#[tokio::test]
async fn websocket_echo_through_the_tunnel() {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    let state = test_state();

    // A real WS echo target.
    let ws_target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_target.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((sock, _)) = ws_target.accept().await {
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(sock).await else {
                    return;
                };
                use futures::StreamExt;
                while let Some(Ok(msg)) = ws.next().await {
                    if (msg.is_text() || msg.is_binary()) && ws.send(msg).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let id = mint(&state, "127.0.0.1", ws_addr.port()).await;

    // The daemon on a real listener (upgrades need a live hyper server).
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app(state.clone());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/proxy/{id}/channels"))
            .await
            .expect("ws connect through the proxy");
    socket
        .send(WsMessage::text("kernel-bytes-through-the-tunnel"))
        .await
        .unwrap();
    match next_ws_frame(&mut socket).await {
        WsMessage::Text(text) => assert_eq!(text.as_str(), "kernel-bytes-through-the-tunnel"),
        other => panic!("expected echoed text frame, got {other:?}"),
    }
}

/// A target that answers every request with `extra` (raw header lines, each
/// ending in CRLF) on its response head: `/redirect…` a 302 to an absolute
/// path, `/missing…` a 404 page, anything else a 200 document. No body ever
/// echoes the request, so nothing about the caller leaves the test.
async fn spawn_policy_target(extra: &'static str) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                    if buf.len() > 64 * 1024 {
                        return;
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let (status, more, body) = if path.starts_with("/redirect") {
                    ("302 Found", "Location: /next\r\n", "")
                } else if path.starts_with("/missing") {
                    (
                        "404 Not Found",
                        "Content-Type: text/html\r\n",
                        "<p>gone</p>",
                    )
                } else {
                    (
                        "200 OK",
                        "Content-Type: text/html\r\n",
                        "<a href=\"http://example.invalid/\">out</a>",
                    )
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\n{more}{extra}Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    addr
}

/// The one Referrer-Policy value a response carries (exactly one: the floor
/// replaces every line the app sent, so no browser has a list to reinterpret).
fn sole_policy(headers: &HeaderMap) -> String {
    let all: Vec<_> = headers.get_all("referrer-policy").iter().collect();
    assert_eq!(all.len(), 1, "exactly one Referrer-Policy line: {all:?}");
    all[0].to_str().unwrap().to_string()
}

#[tokio::test]
async fn upstream_weak_referrer_policy_is_floored() {
    // (the app's raw header lines, the policy the pane's browser must see).
    // Anything that could send the full /proxy/{id} URL cross-origin is
    // replaced by same-origin; anything at least that strict passes through.
    let cases: [(&'static str, &str); 20] = [
        ("Referrer-Policy: unsafe-url\r\n", "same-origin"),
        (
            "Referrer-Policy: no-referrer-when-downgrade\r\n",
            "same-origin",
        ),
        ("Referrer-Policy: UNSAFE-URL\r\n", "same-origin"),
        ("Referrer-Policy: \r\n", "same-origin"),
        ("Referrer-Policy: bogus\r\n", "same-origin"),
        ("Referrer-Policy: no-referrer\r\n", "no-referrer"),
        ("Referrer-Policy: same-origin\r\n", "same-origin"),
        ("Referrer-Policy: origin\r\n", "origin"),
        ("Referrer-Policy: strict-origin\r\n", "strict-origin"),
        (
            "Referrer-Policy: origin-when-cross-origin\r\n",
            "origin-when-cross-origin",
        ),
        (
            "Referrer-Policy: strict-origin-when-cross-origin\r\n",
            "strict-origin-when-cross-origin",
        ),
        // Browsers take the LAST recognized token of the list.
        (
            "Referrer-Policy: strict-origin, unsafe-url\r\n",
            "same-origin",
        ),
        (
            "Referrer-Policy: unsafe-url, strict-origin-when-cross-origin\r\n",
            "strict-origin-when-cross-origin",
        ),
        ("Referrer-Policy: no-referrer, bogus\r\n", "no-referrer"),
        ("Referrer-Policy: bogus, unsafe-url,\r\n", "same-origin"),
        // Several header lines are one list, in order.
        (
            "Referrer-Policy: no-referrer\r\nReferrer-Policy: unsafe-url\r\n",
            "same-origin",
        ),
        (
            "Referrer-Policy: unsafe-url\r\nReferrer-Policy: origin\r\n",
            "origin",
        ),
        // Mixed case resolves the same way, and leaves as the canonical token.
        ("Referrer-Policy: No-Referrer\r\n", "no-referrer"),
        (
            "Referrer-Policy: Strict-Origin, Unsafe-Url\r\n",
            "same-origin",
        ),
        // No policy at all: the proxy's own default.
        ("", "same-origin"),
    ];
    let state = test_state();
    for (lines, want) in cases {
        let target = spawn_policy_target(lines).await;
        let id = mint(&state, "127.0.0.1", target.port()).await;
        let (status, headers, _) =
            get_with_headers(&state, &format!("/proxy/{id}/page"), &[]).await;
        assert_eq!(status, StatusCode::OK, "{lines:?}");
        assert_eq!(sole_policy(&headers), want, "app sent {lines:?}");
    }
}

#[tokio::test]
async fn referrer_floor_covers_redirects_errors_and_the_rescue() {
    let state = test_state();
    let target = spawn_policy_target("Referrer-Policy: unsafe-url\r\n").await;
    let id = mint(&state, "127.0.0.1", target.port()).await;

    // The app's redirect: Location still re-prefixed, policy floored.
    let (status, headers, _) =
        get_with_headers(&state, &format!("/proxy/{id}/redirect"), &[]).await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        header_str(&headers, "location"),
        format!("/proxy/{id}/next")
    );
    assert_eq!(sole_policy(&headers), "same-origin");

    // The app's own error page.
    let (status, headers, _) = get_with_headers(&state, &format!("/proxy/{id}/missing"), &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(sole_policy(&headers), "same-origin");

    // The absolute-path rescue (no /proxy prefix on the request, Referer
    // names the app) answers through the same floor.
    let (status, headers, _) = get_with_headers(
        &state,
        "/static/page.html",
        &[("referer", &format!("http://127.0.0.1:9700/proxy/{id}/lab"))],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sole_policy(&headers), "same-origin");

    // The proxy's own answers: the bare-id redirect and the failure pages.
    let (status, headers, _) = get_with_headers(&state, &format!("/proxy/{id}"), &[]).await;
    assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(sole_policy(&headers), "same-origin");
    let (status, headers, _) = get_with_headers(&state, "/proxy/p-nosuchsession/x", &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(sole_policy(&headers), "same-origin");
}

// --- app origins ------------------------------------------------------------

/// Mint `port` on loopback and return (id, label).
async fn mint_labeled(state: &Arc<AppState>, port: u16) -> (String, String) {
    let (status, body) = request(
        state,
        Method::POST,
        "/api/v1/proxy",
        Some(serde_json::json!({"host": "127.0.0.1", "port": port})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let label = body["label"].as_str().unwrap().to_string();
    assert!(crate::proxy::is_app_label(&label), "{label}");
    (body["id"].as_str().unwrap().to_string(), label)
}

/// Oneshot request on an app origin's host.
async fn on_app(
    state: &Arc<AppState>,
    method: Method,
    label: &str,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, bytes::Bytes) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", format!("{label}.localhost:61374"));
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let res = app(state.clone())
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes)
}

#[tokio::test]
async fn an_app_origin_enters_once_and_then_owns_every_path() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let (id, label) = mint_labeled(&state, target.port()).await;

    // The enter redirect: the ticket becomes the origin's cookie, the page
    // goes on to `to`, and nothing of the ticket leaves in a Referer.
    let (status, headers, _) = on_app(
        &state,
        Method::GET,
        &label,
        &format!("/.chimaera/enter?t={id}&to=%2Flab%3Fx%3D1"),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(header_str(&headers, "location"), "/lab?x=1");
    assert_eq!(
        header_str(&headers, "set-cookie"),
        format!("chimaera_app={id}; Path=/; HttpOnly; Secure; SameSite=None; Partitioned")
    );
    assert_eq!(header_str(&headers, "referrer-policy"), "no-referrer");
    assert_eq!(header_str(&headers, "cache-control"), "no-store");
    // `to` never leaves the origin.
    let (_, headers, _) = on_app(
        &state,
        Method::GET,
        &label,
        &format!("/.chimaera/enter?t={id}&to=%2F%2Fevil.example%2Fx"),
        &[],
    )
    .await;
    assert_eq!(header_str(&headers, "location"), "/");

    // With the cookie, every path is the app's — the daemon's own
    // namespaces, its UI and a valid bearer token included.
    let cookie = format!("chimaera_app={id}; theme=dark");
    let bearer = format!("Bearer {}", state.token);
    for (method, path) in [
        (Method::GET, "/api/v1/health"),
        (Method::POST, "/api/v1/shutdown"),
        (Method::GET, "/ws/events"),
        (Method::GET, "/"),
        (Method::GET, "/assets/index-x.js"),
        (Method::GET, "/raw/t-x/a.html"),
        (Method::POST, "/mcp/x"),
        (Method::GET, "/agent-events/x"),
        (Method::GET, "/proxy/p-other/x"),
    ] {
        let (status, _, bytes) = on_app(
            &state,
            method.clone(),
            &label,
            path,
            &[("cookie", &cookie), ("authorization", &bearer)],
        )
        .await;
        let body = body_json(&bytes);
        assert_eq!(status, StatusCode::OK, "{method} {path}");
        assert_eq!(
            body["marker"], "echo-target",
            "{method} {path} reached the app"
        );
        assert_eq!(body["path"], path, "{method} {path}: the path as asked");
        assert_eq!(body["host"], format!("127.0.0.1:{}", target.port()));
        assert_eq!(
            body["cookie"], "theme=dark",
            "the ticket never goes upstream"
        );
    }

    // The workbench's host is untouched: the cookie opens nothing there.
    let (status, _, _) = get_with_headers(&state, "/api/v1/health", &[("cookie", &cookie)]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_app_origin_needs_its_own_ticket() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let (id, label) = mint_labeled(&state, target.port()).await;
    let other = spawn_echo_target().await;
    let (other_id, _) = mint_labeled(&state, other.port()).await;

    for cookie in [
        None,
        Some("chimaera_app=p-nosuchsession".to_string()),
        Some(format!("chimaera_app={other_id}")),
        Some(format!("chimaera_proxy={id}")),
    ] {
        let headers: Vec<(&str, &str)> = cookie.iter().map(|c| ("cookie", c.as_str())).collect();
        let (status, h, bytes) = on_app(&state, Method::GET, &label, "/lab", &headers).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{cookie:?}");
        assert_eq!(header_str(&h, "x-chimaera-proxy"), "enter");
        assert_ne!(body_json(&bytes)["marker"], "echo-target");
    }
    // Another app's ticket doesn't enter this one.
    let (status, h, _) = on_app(
        &state,
        Method::GET,
        &label,
        &format!("/.chimaera/enter?t={other_id}&to=%2F"),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(h.get("set-cookie").is_none());

    // Another site's page can't use the app, even with its cookie; a
    // navigation can.
    let cookie = format!("chimaera_app={id}");
    let (status, h, _) = on_app(
        &state,
        Method::GET,
        &label,
        "/api/contents",
        &[
            ("cookie", &cookie),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-dest", "empty"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(header_str(&h, "x-chimaera-proxy"), "cross-site");
    let (status, _, _) = on_app(
        &state,
        Method::GET,
        &label,
        "/lab",
        &[
            ("cookie", &cookie),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-dest", "iframe"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // An unknown label, and a revoked one, are the expired page — never the
    // workbench.
    let (status, h, bytes) =
        on_app(&state, Method::GET, "a000000000000000000000000", "/", &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(header_str(&h, "x-chimaera-proxy"), "expired");
    assert!(!String::from_utf8_lossy(&bytes).contains("<script"));
    let (status, _) = request(&state, Method::DELETE, &format!("/api/v1/proxy/{id}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, h, _) = on_app(&state, Method::GET, &label, "/lab", &[("cookie", &cookie)]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(header_str(&h, "x-chimaera-proxy"), "expired");
}

#[tokio::test]
async fn an_app_origin_rewrites_cookies_framing_and_self_redirects() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let (id, label) = mint_labeled(&state, target.port()).await;
    let cookie = format!("chimaera_app={id}");

    let (status, headers, _) = on_app(
        &state,
        Method::GET,
        &label,
        "/headers",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    // A redirect to the app's own address stays on its origin.
    assert_eq!(header_str(&headers, "location"), "/tree");
    // Its cookies keep in a frame; one named like the ticket is dropped.
    let cookies: Vec<&str> = headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(
        cookies,
        vec!["_xsrf=x1; Path=/; Secure; SameSite=None; Partitioned"]
    );
    // The workbench may frame it; the app's other directives stand.
    let policies: Vec<&str> = headers
        .get_all("content-security-policy")
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(
        policies,
        vec![
            "default-src 'self'",
            "frame-ancestors 'self' http://127.0.0.1:61374 http://localhost:61374",
        ]
    );
    assert!(headers.get("x-frame-options").is_none());
    // An absolute-path redirect is already on the origin: untouched, and no
    // rescue cookie is ever claimed there.
    let (_, headers, _) = on_app(
        &state,
        Method::GET,
        &label,
        "/redirect",
        &[("cookie", &cookie), ("sec-fetch-dest", "document")],
    )
    .await;
    assert_eq!(header_str(&headers, "location"), "/lab?next=1");
    assert!(headers
        .get_all("set-cookie")
        .iter()
        .all(|v| !v.to_str().unwrap().starts_with("chimaera_proxy=")));
}

#[tokio::test]
async fn the_ping_answers_the_workbench_only_and_health_knows_the_page() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let (id, label) = mint_labeled(&state, target.port()).await;

    let (status, headers, bytes) = on_app(
        &state,
        Method::GET,
        &label,
        "/.chimaera/ping",
        &[("origin", "http://127.0.0.1:61374")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header_str(&headers, "access-control-allow-origin"),
        "http://127.0.0.1:61374"
    );
    assert_eq!(
        header_str(&headers, "access-control-allow-credentials"),
        "true"
    );
    assert!(header_str(&headers, "set-cookie").starts_with("chimaera_probe=1; Path=/.chimaera;"));
    assert_eq!(body_json(&bytes)["cookie"], false);
    let (_, _, bytes) = on_app(
        &state,
        Method::GET,
        &label,
        "/.chimaera/ping",
        &[
            ("origin", "http://localhost:61374"),
            ("cookie", "chimaera_probe=1"),
        ],
    )
    .await;
    assert_eq!(body_json(&bytes)["cookie"], true);
    for origin in ["http://evil.example", "http://127.0.0.1:1", "null"] {
        let (status, headers, _) = on_app(
            &state,
            Method::GET,
            &label,
            "/.chimaera/ping",
            &[("origin", origin)],
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{origin}");
        assert!(headers.get("access-control-allow-origin").is_none());
    }

    // A frame navigation the person made is where its pane is; the app's own
    // subframes (no user activation) and its fetches are not.
    let cookie = format!("chimaera_app={id}");
    let _ = on_app(
        &state,
        Method::GET,
        &label,
        "/lab/tree?x=1",
        &[
            ("cookie", &cookie),
            ("sec-fetch-dest", "iframe"),
            ("sec-fetch-user", "?1"),
        ],
    )
    .await;
    let _ = on_app(
        &state,
        Method::GET,
        &label,
        "/component/widget.html",
        &[("cookie", &cookie), ("sec-fetch-dest", "iframe")],
    )
    .await;
    let _ = on_app(
        &state,
        Method::GET,
        &label,
        "/api/contents",
        &[("cookie", &cookie), ("sec-fetch-dest", "empty")],
    )
    .await;
    let (status, body) = request(
        &state,
        Method::GET,
        &format!("/api/v1/proxy/{id}/health"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["document"], "/lab/tree?x=1");
}

#[tokio::test]
async fn a_daemon_without_both_loopbacks_hands_out_no_app_origins() {
    let state = test_state();
    let target = spawn_echo_target().await;
    let (_, label) = mint_labeled(&state, target.port()).await;
    crate::lock(&state.proxies).set_app_origins(false);
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/proxy",
        Some(serde_json::json!({"host": "127.0.0.1", "port": target.port()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("label").is_none(), "{body}");
    assert!(body["url"].as_str().unwrap().starts_with("/proxy/p-"));
    let (status, headers, _) = on_app(
        &state,
        Method::GET,
        &label,
        "/.chimaera/ping",
        &[("origin", "http://127.0.0.1:61374")],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(headers.get("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn app_labels_are_stable_per_daemon_and_differ_between_daemons() {
    let dir = chimaera_core::test_support::temp_path("chimaera-proxy-labels");
    let one = test_state_with_data_dir(9700, dir.join("a"));
    let (_, label) = mint_labeled(&one, 18888).await;
    // The same daemon after a restart (same data dir): the same origin.
    let again = test_state_with_data_dir(9700, dir.join("a"));
    assert_eq!(mint_labeled(&again, 18888).await.1, label);
    assert_ne!(mint_labeled(&again, 18889).await.1, label, "another target");
    // Another daemon (an isolated one, a test daemon): another origin.
    let other = test_state_with_data_dir(9701, dir.join("b"));
    assert_ne!(mint_labeled(&other, 18888).await.1, label);

    // The same data dir under another hostname: on macOS the same origin (a
    // Mac's hostname follows its network); elsewhere another one (two nodes
    // over a shared home).
    let renamed = {
        let data_dir = dir.join("a");
        let state = AppState::new(
            "test-token".to_string(),
            "another-host".to_string(),
            4242,
            9700,
            data_dir.clone(),
            data_dir.join("config"),
        );
        crate::lock(&state.proxies).set_app_origins(true);
        Arc::new(state)
    };
    let renamed_label = mint_labeled(&renamed, 18888).await.1;
    if cfg!(target_os = "macos") {
        assert_eq!(renamed_label, label);
    } else {
        assert_ne!(renamed_label, label);
    }
}

#[tokio::test]
async fn websocket_on_an_app_origin_reaches_the_app() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    let state = test_state();
    let ws_target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_target.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((sock, _)) = ws_target.accept().await {
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(sock).await else {
                    return;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    if msg.is_text() && ws.send(msg).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let (id, label) = mint_labeled(&state, ws_addr.port()).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app(state.clone());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    // `/ws/events` on the app's origin is the app's socket, not the daemon's.
    let host = format!("{label}.localhost:{}", addr.port());
    let connect = |origin: String| {
        let host = host.clone();
        let id = id.clone();
        async move {
            let mut req = format!("ws://{addr}/ws/events")
                .into_client_request()
                .unwrap();
            let h = req.headers_mut();
            h.insert("host", host.parse().unwrap());
            h.insert("origin", origin.parse().unwrap());
            h.insert("cookie", format!("chimaera_app={id}").parse().unwrap());
            let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            tokio_tungstenite::client_async(req, stream).await
        }
    };
    let (mut socket, _) = connect(format!("http://{host}"))
        .await
        .expect("ws connect on the app origin");
    socket.send(WsMessage::text("to-the-app")).await.unwrap();
    match next_ws_frame(&mut socket).await {
        WsMessage::Text(text) => assert_eq!(text.as_str(), "to-the-app"),
        other => panic!("expected the app's echo, got {other:?}"),
    }
    // A handshake from another origin (the workbench's page, another app) is
    // refused even with the cookie.
    assert!(connect(format!("http://127.0.0.1:{}", addr.port()))
        .await
        .is_err());
}
