use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use embedded::Assets;

// A module of its own, so the lint's allow reaches the impl the derive
// writes beside the struct.
#[allow(
    clippy::disallowed_methods,
    reason = "rust-embed's derive canonicalizes its folder in a debug build; no path here is compared"
)]
mod embedded {
    #[derive(rust_embed::RustEmbed)]
    #[folder = "../../web-ui/dist"]
    pub(super) struct Assets;
}

const BUILD_PLACEHOLDER: &str = "__CHIMAERA_BUILD_ID__";

/// Serve one embedded UI file, if it exists. The routing rules around it —
/// SPA fallback to index.html, the proxy rescue, the /assets 404 rule — live
/// in `proxy::fallback` (the router's fallback handler).
pub(crate) fn try_serve(path: &str, headers: &HeaderMap) -> Option<Response> {
    // Only public, hashed UI assets have prebuilt variants. Never compress
    // authenticated data or proxied responses. Webviews advertise plain
    // "gzip" in a list. Fall back to identity for weighted offers (incl. q=0).
    let varies = path.starts_with("assets/") && (path.ends_with(".js") || path.ends_with(".css"));
    let accepts_gzip = varies
        && headers
            .get_all(header::ACCEPT_ENCODING)
            .iter()
            .any(|value| {
                value.to_str().is_ok_and(|list| {
                    list.split(',')
                        .any(|coding| coding.trim().eq_ignore_ascii_case("gzip"))
                })
            });
    let compressed = if accepts_gzip {
        Assets::get(&format!("{path}.gz"))
    } else {
        None
    };
    let gzip = compressed.is_some();
    let file = compressed.or_else(|| Assets::get(path))?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    // The entry document carries the identity of the exact asset graph that
    // supplied it. A later health response cannot provide this safely: the
    // daemon may have handed off between the document and that first poll.
    let body = if path == "index.html" {
        String::from_utf8(file.data.into_owned())
            .ok()?
            .replace(BUILD_PLACEHOLDER, chimaera_core::BUILD_ID)
            .into_bytes()
    } else {
        file.data.into_owned()
    };
    // A reload after a daemon handoff must obtain the new entry document.
    // Hashed assets are the opposite: their name identifies their bytes and
    // may be cached forever. This pair makes release transitions atomic from
    // the browser's point of view.
    let cache = if path == "index.html" {
        "no-store"
    } else if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut response = (
        [
            (header::CONTENT_TYPE, mime.as_ref()),
            (header::CACHE_CONTROL, cache),
        ],
        body,
    )
        .into_response();
    if varies {
        response
            .headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if gzip {
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    Some(response)
}
