use super::support::*;
use crate::*;

#[tokio::test]
async fn health_without_token_is_401() {
    let res = app(test_state())
        .oneshot(
            Request::builder()
                .uri("/api/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json, serde_json::json!({"error": "unauthorized"}));
}

/// A missing hashed asset chunk must 404 — never fall back to index.html (a
/// stale browser would otherwise get HTML for `/assets/index-*.js` and break
/// silently instead of being told to hard-reload).
#[tokio::test]
async fn missing_asset_chunk_is_404_not_index_html() {
    let res = app(test_state())
        .oneshot(
            Request::builder()
                .uri("/assets/does-not-exist-deadbeef.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        res.status(),
        StatusCode::NOT_FOUND,
        "a missing /assets/* chunk must 404, not serve index.html"
    );
}

/// A client-side SPA route (extension-less, not under /assets) still falls
/// back to index.html so the app boots and routes on the client.
#[tokio::test]
async fn spa_route_falls_back_to_index_html() {
    let res = app(test_state())
        .oneshot(
            Request::builder()
                .uri("/workspace/some-client-route")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ct = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        ct.contains("text/html"),
        "SPA route should serve index.html, got {ct}"
    );
}

#[tokio::test]
async fn health_with_token_is_200() {
    let res = app(test_state())
        .oneshot(
            Request::builder()
                .uri("/api/v1/health")
                .header(header::AUTHORIZATION, "Bearer test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["name"], "chimaera");
    assert_eq!(json["version"], chimaera_core::VERSION);
    assert_eq!(json["hostname"], "testhost");
    assert_eq!(json["pid"], 4242);
    assert!(json["uptime_secs"].is_u64());
}

#[tokio::test]
async fn root_serves_html_without_auth() {
    let res = app(test_state())
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let content_type = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    assert!(content_type.starts_with("text/html"));
    assert_eq!(
        res.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store"),
        "a daemon handoff must not leave reloads on a cached entry bundle"
    );
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(body.to_vec()).unwrap();
    assert!(html.contains(&format!(
        "<meta name=\"chimaera-build\" content=\"{}\"",
        chimaera_core::BUILD_ID
    )));
    assert!(!html.contains("__CHIMAERA_BUILD_ID__"));
}

async fn first_startup_asset() -> String {
    let root = app(test_state())
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body = root.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(body.to_vec()).unwrap();
    let start = html.find("/assets/").expect("built index has an asset");
    let end = html[start..]
        .find('"')
        .map(|offset| start + offset)
        .expect("asset URL ends at an attribute quote");
    html[start..end].to_owned()
}

#[tokio::test]
async fn hashed_assets_are_immutable() {
    let asset = first_startup_asset().await;
    let res = app(test_state())
        .oneshot(Request::builder().uri(&asset).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "missing built asset {asset}");
    assert_eq!(
        res.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );
}

#[tokio::test]
async fn startup_asset_gzip_matches_the_original_and_respects_opt_out() {
    use std::io::Read;

    let asset = first_startup_asset().await;
    let router = app(test_state());
    let fetch = |encoding| {
        router.clone().oneshot(
            Request::builder()
                .uri(&asset)
                .header(header::ACCEPT_ENCODING, encoding)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let plain = fetch("br, gzip;q=0").await.unwrap();
    let zipped = fetch("gzip, deflate, br").await.unwrap();
    assert!(!plain.headers().contains_key(header::CONTENT_ENCODING));
    assert_eq!(zipped.headers()[header::CONTENT_ENCODING], "gzip");
    for response in [&plain, &zipped] {
        assert_eq!(response.headers()[header::VARY], "Accept-Encoding");
    }
    for key in [header::CONTENT_TYPE, header::CACHE_CONTROL] {
        assert_eq!(plain.headers()[&key], zipped.headers()[&key]);
    }
    let original = plain.into_body().collect().await.unwrap().to_bytes();
    let compressed = zipped.into_body().collect().await.unwrap().to_bytes();
    assert!(compressed.len() < original.len());
    let mut decoded = Vec::new();
    flate2::read::GzDecoder::new(&compressed[..])
        .read_to_end(&mut decoded)
        .unwrap();
    assert!(decoded == original);
}

#[tokio::test]
async fn spa_fallback_serves_index() {
    let res = app(test_state())
        .oneshot(
            Request::builder()
                .uri("/some/client/route")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let content_type = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    assert!(content_type.starts_with("text/html"));
}

#[tokio::test]
async fn unknown_api_path_is_404() {
    let res = app(test_state())
        .oneshot(
            Request::builder()
                .uri("/api/v1/nope")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}
