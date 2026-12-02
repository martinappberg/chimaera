//! App origins: each proxied app served from an origin of its own on the
//! daemon's port, `http://<label>.localhost:<port>`, routed by the `Host`
//! header ahead of every daemon route ([`route`], the router's outermost
//! layer).
//!
//! Why: on the workbench's origin (path mode) an app that calls absolute
//! `/api/v1/…` or `/ws/…` reaches the daemon instead of itself, and its page
//! can script the workbench. On its own origin the app owns every path, and
//! the browser keeps it away from the workbench's DOM and token.
//!
//! The invariant: **an app origin serves only its app.** No daemon route, UI
//! asset or rescue answers on it, a valid bearer token included. Besides the
//! app it answers two reserved paths:
//! - `/.chimaera/enter?t=<id>&to=<path>`: the ticket arrives once, in the
//!   pane's first navigation, and becomes a host-only `chimaera_app` cookie
//!   (HttpOnly, `Secure; SameSite=None; Partitioned`: the one form a
//!   cross-site frame keeps in both Chrome and WebKit; `*.localhost` is a
//!   secure context over plain http). The label in the host is not a secret.
//! - `/.chimaera/ping`: a CORS answer to the workbench's origin, which tells a
//!   window whether `*.localhost` reaches the daemon and whether a partitioned
//!   cookie survives there (the window falls back to path mode otherwise).
//!
//! Every other request needs the cookie, and one from another site that is
//! not a document navigation is refused (in a frame every app shares the
//! workbench's cookie partition, so this is what keeps one app's page from
//! calling another's origin with its cookie). Responses get header-only
//! fixups ([`fix_response_headers`]); bodies stay opaque.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::{error_page, Mode, APP_COOKIE, PROBE_COOKIE};
use crate::AppState;

/// The reserved path that turns a ticket into the origin's cookie.
pub(crate) const ENTER_PATH: &str = "/.chimaera/enter";
/// The reserved path a window asks whether app origins work for it.
pub(crate) const PING_PATH: &str = "/.chimaera/ping";

/// The router's outermost layer: a request whose host is an app origin goes
/// to that app and nowhere else; anything else continues to the daemon.
pub(crate) async fn route(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let Some(host) = request_host(&req) else {
        return next.run(req).await;
    };
    let Some(label) = label_of_host(&host) else {
        return next.run(req).await;
    };
    serve(state, label, host, req).await
}

/// The host a request names: its `Host` header, else the URI's authority.
fn request_host(req: &Request) -> Option<String> {
    req.headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| req.uri().authority().map(|a| a.as_str().to_string()))
}

/// The app label a host names, `<label>.localhost[:port]` (any case, a
/// trailing dot allowed), or `None` for every other host.
pub(crate) fn label_of_host(host: &str) -> Option<String> {
    let host = host.trim().to_ascii_lowercase();
    if host.starts_with('[') {
        return None;
    }
    // Whatever follows the name: an app-shaped name with a malformed port
    // is still that app's, never the daemon's.
    let name = host.split_once(':').map_or(host.as_str(), |(name, _)| name);
    let name = name.strip_suffix('.').unwrap_or(name);
    let label = name.strip_suffix(".localhost")?;
    super::is_app_label(label).then(|| label.to_string())
}

/// The port in a `Host` value, if it names one.
fn host_port(host: &str) -> Option<u16> {
    let (_, port) = host.rsplit_once(':')?;
    port.parse().ok()
}

async fn serve(state: Arc<AppState>, label: String, host: String, req: Request) -> Response {
    let path = req.uri().path();
    if path == PING_PATH {
        return ping(&state, &host, &req);
    }
    let Some((id, _, _)) = super::by_label(&state, &label) else {
        return error_page(
            StatusCode::NOT_FOUND,
            "expired",
            "Preview session expired",
            "Reopen this page from chimaera to mint a fresh one.",
        );
    };
    if path == ENTER_PATH {
        return enter(&state, &id, &req);
    }
    if !cookie_values(req.headers(), APP_COOKIE).any(|v| v == id) {
        return error_page(
            StatusCode::FORBIDDEN,
            "enter",
            "Reopen this page from chimaera",
            "This app's page has to be opened from its pane again.",
        );
    }
    if refused_cross_site(req.method(), req.headers(), &host) {
        return error_page(
            StatusCode::FORBIDDEN,
            "cross-site",
            "Not from this app",
            "Another site's page can't use this app.",
        );
    }
    let pq = req
        .uri()
        .path_and_query()
        .map(|pq| pq.to_string())
        .unwrap_or_else(|| path.to_string());
    if req.method() == Method::GET && pane_navigation(req.headers()) {
        super::note_document(&state, &id, &pq);
    }
    let frame_port = host_port(&host);
    super::forward(state, id, pq, Mode::Origin { frame_port }, req).await
}

/// Every value of cookie `name` the request carries (a frame and a top-level
/// view may each have stored one).
fn cookie_values<'a>(headers: &'a HeaderMap, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .filter_map(move |pair| {
            let (k, v) = pair.split_once('=')?;
            (k.trim() == name).then(|| v.trim())
        })
}

/// A navigation the person made inside a framed pane: a frame's, with user
/// activation. A frame the app loads itself (a widget, a component) carries
/// none, and a top-level view reports its own page, so only these say where
/// a pane that can't read its cross-origin frame now is.
fn pane_navigation(headers: &HeaderMap) -> bool {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_ascii_lowercase)
    };
    matches!(
        header("sec-fetch-dest").as_deref(),
        Some("iframe" | "frame")
    ) && header("sec-fetch-user").as_deref() == Some("?1")
}

/// A request another site's page made that is not a plain navigation (a
/// GET or HEAD: a cross-site form POST would carry the app's cookies, which
/// are all `SameSite=None` here), or a WebSocket handshake from another
/// origin. Requests without fetch metadata (non-browser clients) pass here;
/// they still need the cookie.
fn refused_cross_site(method: &Method, headers: &HeaderMap, host: &str) -> bool {
    let site = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase);
    let dest = headers
        .get("sec-fetch-dest")
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase);
    let foreign = matches!(site.as_deref(), Some("cross-site" | "same-site"));
    let navigation = matches!(dest.as_deref(), Some("document" | "iframe" | "frame"))
        && (method == Method::GET || method == Method::HEAD);
    if foreign && !navigation {
        return true;
    }
    let upgrade = headers.contains_key(header::UPGRADE);
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    upgrade && origin.is_some_and(|o| !o.eq_ignore_ascii_case(&format!("http://{host}")))
}

/// `GET /.chimaera/enter?t=<id>&to=<path>`: set the origin's ticket cookie
/// and send the page on to `to` (same origin only). The fragment rides the
/// redirect by browser rule (a nested Chimaera's `#token=`).
fn enter(state: &AppState, id: &str, req: &Request) -> Response {
    let query: std::collections::HashMap<String, String> =
        axum::extract::Query::try_from_uri(req.uri())
            .map(|q| q.0)
            .unwrap_or_default();
    if query.get("t").map(String::as_str) != Some(id) {
        return error_page(
            StatusCode::FORBIDDEN,
            "enter",
            "Reopen this page from chimaera",
            "This app's page has to be opened from its pane again.",
        );
    }
    let to = safe_to(query.get("to").map(String::as_str).unwrap_or("/"));
    super::note_document(state, id, &to);
    let cookie = format!("{APP_COOKIE}={id}; Path=/; HttpOnly; Secure; SameSite=None; Partitioned");
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, to)
        .header(header::SET_COOKIE, cookie)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::REFERRER_POLICY, "no-referrer")
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::BAD_REQUEST.into_response())
}

/// Where an enter redirect may send the page: an absolute path on this
/// origin, never another origin (`//host`, `/\host`, a scheme) and never a
/// value a header can't carry. A non-ASCII path (the query decoder's UTF-8)
/// goes back to percent-encoding.
pub(crate) fn safe_to(raw: &str) -> String {
    let encoded: String = raw
        .bytes()
        .map(|b| {
            if b.is_ascii() {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let raw = encoded.as_str();
    let ok = raw.starts_with('/')
        && !raw.starts_with("//")
        && !raw.starts_with("/\\")
        && raw.bytes().all(|b| b > 0x20 && b != 0x7f)
        && HeaderValue::from_str(raw).is_ok();
    if ok {
        raw.to_string()
    } else {
        "/".to_string()
    }
}

/// `GET /.chimaera/ping`: answers only the workbench's own origin on this
/// port (CORS with credentials), sets the probe cookie, and says whether it
/// came back. No app data, no ticket needed. Refused while app origins are
/// off (`ProxyStore::set_app_origins`).
fn ping(state: &AppState, host: &str, req: &Request) -> Response {
    if !super::app_origins_on(state) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let port = host_port(host);
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let allowed = ["127.0.0.1", "localhost"].iter().any(|h| {
        let want = match port {
            Some(p) => format!("http://{h}:{p}"),
            None => format!("http://{h}"),
        };
        origin.eq_ignore_ascii_case(&want)
    });
    if !allowed || req.method() != Method::GET {
        return StatusCode::FORBIDDEN.into_response();
    }
    let has_probe = cookie_values(req.headers(), PROBE_COOKIE).any(|v| v == "1");
    let body = serde_json::json!({"ok": true, "cookie": has_probe}).to_string();
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::VARY, "Origin")
        .header(header::ACCESS_CONTROL_ALLOW_CREDENTIALS, "true")
        .body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    if let Ok(v) = HeaderValue::from_str(origin) {
        resp.headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
    }
    resp.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{PROBE_COOKIE}=1; Path=/.chimaera; Max-Age=600; HttpOnly; Secure; SameSite=None; Partitioned"
        ))
        .expect("static cookie"),
    );
    resp
}

/// The response fixups on an app origin, headers only:
/// - a redirect to the target's own address becomes a path on this origin;
/// - the app's cookies become partitioned, `Secure; SameSite=None` and
///   host-only, the one form a frame keeps (no other site's context ever
///   sends a partitioned cookie);
/// - its `frame-ancestors` becomes "itself or the workbench" (`X-Frame-Options`
///   dropped), so the pane may frame it and nothing else can usefully.
pub(crate) fn fix_response_headers(
    headers: &mut HeaderMap,
    up_host: &str,
    port: u16,
    frame_port: Option<u16>,
) {
    if let Some(loc) = headers
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|loc| origin_location(loc, up_host, port))
        .and_then(|loc| HeaderValue::from_str(&loc).ok())
    {
        headers.insert(header::LOCATION, loc);
    }

    let cookies: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| match v.to_str() {
            Ok(s) => partitioned_cookie(s).and_then(|c| HeaderValue::from_str(&c).ok()),
            Err(_) => None,
        })
        .collect();
    headers.remove(header::SET_COOKIE);
    for c in cookies {
        headers.append(header::SET_COOKIE, c);
    }

    let policies: Vec<HeaderValue> = headers
        .get_all(header::CONTENT_SECURITY_POLICY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(without_frame_ancestors)
        .filter_map(|p| HeaderValue::from_str(&p).ok())
        .collect();
    headers.remove(header::CONTENT_SECURITY_POLICY);
    for p in policies {
        headers.append(header::CONTENT_SECURITY_POLICY, p);
    }
    let port = frame_port.map(|p| format!(":{p}")).unwrap_or_default();
    if let Ok(v) = HeaderValue::from_str(&format!(
        "frame-ancestors 'self' http://127.0.0.1{port} http://localhost{port}"
    )) {
        headers.append(header::CONTENT_SECURITY_POLICY, v);
    }
    headers.remove(header::X_FRAME_OPTIONS);
}

/// A `Location` to the target's own address (`http://127.0.0.1:8888/x`) as a
/// path on the app origin; `None` leaves it as is (an absolute path is
/// already on this origin; a foreign URL stays foreign).
fn origin_location(loc: &str, host: &str, port: u16) -> Option<String> {
    for scheme in ["http", "https"] {
        for authority in [format!("{host}:{port}"), host.to_string()] {
            if let Some(rest) = loc.strip_prefix(&format!("{scheme}://{authority}")) {
                if rest.is_empty() {
                    return Some("/".to_string());
                }
                if rest.starts_with(['/', '?', '#']) {
                    return Some(if rest.starts_with('/') {
                        rest.to_string()
                    } else {
                        format!("/{rest}")
                    });
                }
            }
        }
    }
    None
}

/// One `Set-Cookie` line rewritten for an app origin: `Domain`, `SameSite`,
/// `Secure` and `Partitioned` replaced by `Secure; SameSite=None;
/// Partitioned`, everything else kept. A cookie named like one of ours is
/// dropped (it would shadow the origin's ticket).
pub(crate) fn partitioned_cookie(line: &str) -> Option<String> {
    let mut parts = line.split(';');
    let pair = parts.next()?.trim();
    let name = pair.split_once('=').map_or(pair, |(n, _)| n).trim();
    if name.is_empty() || name == APP_COOKIE || name == PROBE_COOKIE {
        return None;
    }
    let mut out = vec![pair.to_string()];
    for attr in parts.map(str::trim).filter(|a| !a.is_empty()) {
        let key = attr
            .split_once('=')
            .map_or(attr, |(k, _)| k)
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            key.as_str(),
            "domain" | "samesite" | "secure" | "partitioned"
        ) {
            out.push(attr.to_string());
        }
    }
    out.push("Secure; SameSite=None; Partitioned".to_string());
    Some(out.join("; "))
}

/// A CSP line without its `frame-ancestors` directive; `None` when nothing
/// else is left.
fn without_frame_ancestors(policy: &str) -> Option<String> {
    let kept: Vec<&str> = policy
        .split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .filter(|d| {
            !d.split_whitespace()
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("frame-ancestors"))
        })
        .collect();
    (!kept.is_empty()).then(|| kept.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: &str = "a0123456789abcdef01234567";

    #[test]
    fn app_hosts_parse_and_nothing_else_does() {
        assert_eq!(label_of_host(&format!("{L}.localhost")).as_deref(), Some(L));
        assert_eq!(
            label_of_host(&format!("{L}.localhost:61374")).as_deref(),
            Some(L)
        );
        assert_eq!(
            label_of_host(&format!("{}.LOCALHOST:1", L.to_uppercase())).as_deref(),
            Some(L),
            "any case"
        );
        assert_eq!(
            label_of_host(&format!("{L}.localhost.:80")).as_deref(),
            Some(L)
        );
        // A malformed port still names the app: it never falls to the daemon.
        for odd in [format!("{L}.localhost:"), format!("{L}.localhost:port")] {
            assert_eq!(label_of_host(&odd).as_deref(), Some(L), "{odd}");
        }
        for bad in [
            "127.0.0.1:61374".to_string(),
            "localhost:61374".to_string(),
            format!("x.{L}.localhost"),
            format!("{L}.localhost.evil.com"),
            format!("{L}.127.0.0.1"),
            "a0123.localhost".to_string(),
            "b0123456789abcdef01234567.localhost".to_string(),
            "a0123456789abcdef0123456g.localhost".to_string(),
            "[::1]:80".to_string(),
            "chimaera.localhost".to_string(),
        ] {
            assert_eq!(label_of_host(&bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_person_s_frame_navigation_moves_the_pane() {
        let h = |pairs: &[(&'static str, &'static str)]| {
            let mut m = HeaderMap::new();
            for (k, v) in pairs {
                m.insert(*k, HeaderValue::from_static(v));
            }
            m
        };
        assert!(pane_navigation(&h(&[
            ("sec-fetch-dest", "iframe"),
            ("sec-fetch-user", "?1")
        ])));
        // A widget's own iframe, a script's redirect, a top-level view.
        assert!(!pane_navigation(&h(&[("sec-fetch-dest", "iframe")])));
        assert!(!pane_navigation(&h(&[
            ("sec-fetch-dest", "document"),
            ("sec-fetch-user", "?1")
        ])));
        assert!(!pane_navigation(&h(&[])));
    }

    #[test]
    fn enter_redirects_only_to_paths_on_this_origin() {
        assert_eq!(safe_to("/lab?x=1"), "/lab?x=1");
        assert_eq!(safe_to("/"), "/");
        assert_eq!(
            safe_to("/caf\u{e9}"),
            "/caf%C3%A9",
            "a decoded non-ASCII path"
        );
        for bad in [
            "//evil.example/x",
            "/\\evil.example",
            "http://x/",
            "",
            "lab",
            "/a b",
            "/a\r\nx",
        ] {
            assert_eq!(safe_to(bad), "/", "{bad:?}");
        }
    }

    #[test]
    fn cookies_become_partitioned_and_host_only() {
        assert_eq!(
            partitioned_cookie(
                "_xsrf=abc; Path=/; Domain=localhost; SameSite=Lax; HttpOnly; Max-Age=60"
            )
            .as_deref(),
            Some("_xsrf=abc; Path=/; HttpOnly; Max-Age=60; Secure; SameSite=None; Partitioned")
        );
        assert_eq!(
            partitioned_cookie("a=1; secure; partitioned; samesite=strict").as_deref(),
            Some("a=1; Secure; SameSite=None; Partitioned")
        );
        assert_eq!(
            partitioned_cookie("plain=1").as_deref(),
            Some("plain=1; Secure; SameSite=None; Partitioned")
        );
        assert_eq!(partitioned_cookie("chimaera_app=p-x; Path=/"), None);
        assert_eq!(partitioned_cookie("chimaera_probe=1"), None);
        assert_eq!(partitioned_cookie("; Path=/"), None);
    }

    #[test]
    fn frame_ancestors_is_replaced_and_the_rest_kept() {
        let mut h = HeaderMap::new();
        h.append(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self'; frame-ancestors 'self'; img-src *"),
        );
        h.append(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("FRAME-ANCESTORS 'none'"),
        );
        h.insert(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("SAMEORIGIN"),
        );
        fix_response_headers(&mut h, "127.0.0.1", 8888, Some(61374));
        let lines: Vec<&str> = h
            .get_all(header::CONTENT_SECURITY_POLICY)
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(
            lines,
            vec![
                "default-src 'self'; img-src *",
                "frame-ancestors 'self' http://127.0.0.1:61374 http://localhost:61374",
            ]
        );
        assert!(h.get(header::X_FRAME_OPTIONS).is_none());
    }

    #[test]
    fn redirects_to_the_target_become_paths() {
        assert_eq!(
            origin_location("/lab", "127.0.0.1", 8888),
            None,
            "already here"
        );
        assert_eq!(
            origin_location("http://127.0.0.1:8888/tree?x", "127.0.0.1", 8888).as_deref(),
            Some("/tree?x")
        );
        assert_eq!(
            origin_location("http://127.0.0.1:8888", "127.0.0.1", 8888).as_deref(),
            Some("/")
        );
        assert_eq!(
            origin_location("http://127.0.0.1:8888?a", "127.0.0.1", 8888).as_deref(),
            Some("/?a")
        );
        assert_eq!(
            origin_location("https://example.com/x", "127.0.0.1", 8888),
            None
        );
        assert_eq!(
            origin_location("http://127.0.0.1:88889/x", "127.0.0.1", 8888),
            None,
            "a different port is a different server"
        );
    }

    #[test]
    fn cross_site_requests_are_refused_unless_navigations() {
        let host = format!("{L}.localhost:61374");
        let h = |pairs: &[(&'static str, &'static str)]| {
            let mut m = HeaderMap::new();
            for (k, v) in pairs {
                m.insert(*k, HeaderValue::from_static(v));
            }
            m
        };
        assert!(
            !refused_cross_site(&Method::GET, &h(&[]), &host),
            "no fetch metadata"
        );
        assert!(!refused_cross_site(
            &Method::GET,
            &h(&[
                ("sec-fetch-site", "same-origin"),
                ("sec-fetch-dest", "empty")
            ]),
            &host
        ));
        assert!(!refused_cross_site(
            &Method::GET,
            &h(&[("sec-fetch-site", "none"), ("sec-fetch-dest", "document")]),
            &host
        ));
        assert!(!refused_cross_site(
            &Method::GET,
            &h(&[
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-dest", "iframe")
            ]),
            &host
        ));
        assert!(refused_cross_site(
            &Method::GET,
            &h(&[
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-dest", "empty")
            ]),
            &host
        ));
        assert!(refused_cross_site(
            &Method::GET,
            &h(&[
                ("sec-fetch-site", "same-site"),
                ("sec-fetch-dest", "script")
            ]),
            &host
        ));
        // A cross-site form POST is a navigation that would carry the app's
        // `SameSite=None` cookies: refused; the same POST from the app passes.
        let post_nav =
            |site: &'static str| h(&[("sec-fetch-site", site), ("sec-fetch-dest", "iframe")]);
        assert!(refused_cross_site(
            &Method::POST,
            &post_nav("cross-site"),
            &host
        ));
        assert!(refused_cross_site(
            &Method::POST,
            &post_nav("same-site"),
            &host
        ));
        assert!(!refused_cross_site(
            &Method::POST,
            &post_nav("same-origin"),
            &host
        ));
        assert!(!refused_cross_site(
            &Method::HEAD,
            &post_nav("cross-site"),
            &host
        ));
        // A WebSocket handshake from another origin (Chrome sends no fetch
        // metadata on one).
        let mut ws = h(&[("upgrade", "websocket")]);
        ws.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:61374"),
        );
        assert!(refused_cross_site(&Method::GET, &ws, &host));
        ws.insert(
            header::ORIGIN,
            HeaderValue::from_str(&format!("http://{host}")).unwrap(),
        );
        assert!(!refused_cross_site(&Method::GET, &ws, &host));
    }
}
