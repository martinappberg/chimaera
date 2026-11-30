//! Plugin API 0.5's packages and holds, proven with their fixture
//! (`plugins/test-package`, built into `plugins/dist-test` by
//! `scripts/build-plugins.sh`) through the real component: `package-read`,
//! `package-write` in place and from a template (a workspace file and an
//! output file), a version changed on disk between the read and the write,
//! a refused path, a held file written only over the hold, the activity
//! entry, the announcement an open viewer and a watching plugin hear, and
//! `hold-ended`. A 0.4 component keeps running beside 0.5.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::support::*;
use crate::{lock, AppState};

const PID: &str = "test-package";
/// A real deck: PowerPoint's own output, macro-free.
const DECK: &str = "../../web-ui/src/lib/previews/fixtures/pptx-timing/decks/entrances.pptx";

fn deck() -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(DECK)).unwrap()
}

async fn switch(state: &Arc<AppState>, ws: &str, pid: &str, on: bool) {
    let (status, body) = request(
        state,
        Method::PUT,
        &format!("/api/v1/workspaces/{ws}/plugins/{pid}"),
        Some(json!({"on": on})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A workspace with the package fixture on and the deck at `talks/a.pptx`.
async fn package_workspace(label: &str) -> (Arc<AppState>, String, PathBuf) {
    crate::plugins::test_catalog::package();
    let state = test_state();
    let ws = make_workspace(&state, label).await;
    switch(&state, &ws, PID, true).await;
    let root = lock(&state.workspaces).get(&ws).unwrap().root;
    std::fs::create_dir_all(root.join("talks")).unwrap();
    std::fs::write(root.join("talks/a.pptx"), deck()).unwrap();
    (state, ws, root)
}

/// One of the fixture's tools, as a session calls it: its MCP result.
async fn tool(state: &Arc<AppState>, ws: &str, name: &str, args: Value) -> Value {
    let m = crate::plugins::test_catalog::package();
    state
        .plugin_runtime
        .call_tool(state, &m, ws, "s-pkg", name, &args)
        .await
}

fn text_of(answer: &Value) -> String {
    answer["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// A tool's JSON answer; a tool error fails the test with its words.
async fn ok(state: &Arc<AppState>, ws: &str, name: &str, args: Value) -> Value {
    let answer = tool(state, ws, name, args).await;
    assert_ne!(answer["isError"], true, "{name}: {}", text_of(&answer));
    serde_json::from_str(&text_of(&answer)).unwrap()
}

/// A tool's error, in the host's words.
async fn refused(state: &Arc<AppState>, ws: &str, name: &str, args: Value) -> String {
    let answer = tool(state, ws, name, args).await;
    assert_eq!(answer["isError"], true, "{name} answered {answer}");
    text_of(&answer)
}

fn sha(bytes: &[u8]) -> String {
    crate::fs::sha256_hex(bytes)
}

fn part(bytes: &[u8], name: &str) -> Vec<u8> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut file = zip.by_name(name).unwrap();
    let mut out = Vec::new();
    file.read_to_end(&mut out).unwrap();
    out
}

/// The newest `package-write` entries of the fixture's activity log (they
/// land just after the write).
async fn writes_logged(state: &Arc<AppState>, n: usize) -> Vec<Value> {
    let started = Instant::now();
    loop {
        let log: Vec<Value> = crate::plugins::activity::recent(&state.plugin_catalog.root, PID, 50)
            .into_iter()
            .filter(|e| e["kind"] == "package-write")
            .collect();
        if log.len() >= n {
            return log;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{n} package-write entries never landed: {log:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Read, edit in place, and lose to a version changed on disk; a template
/// made into a new deck from the workspace and from the output folder; a
/// path no pattern covers. Each write lands like an outside write: the
/// viewer's announcement, a watching plugin's `file-changed`, the log.
#[tokio::test]
async fn reads_and_writes_a_deck_never_over_a_newer_version() {
    let (state, ws, root) = package_workspace("pkg-rw").await;
    let before = deck();
    let view = ok(
        &state,
        &ws,
        "pkg_read",
        json!({"path": "talks/a.pptx", "parts": ["ppt/slides/slide1.xml", "[Content_Types].xml"]}),
    )
    .await;
    assert_eq!(view["sha256"], sha(&before));
    assert_eq!(view["size"], before.len());
    let names: Vec<&str> = view["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names[0], "[Content_Types].xml");
    assert!(names.contains(&"ppt/presentation.xml"), "{names:?}");
    let slide = view["data"][0]["text"].as_str().unwrap().to_string();
    assert_eq!(slide.as_bytes(), part(&before, "ppt/slides/slide1.xml"));
    assert!(view["data"][1]["text"].as_str().unwrap().contains("<Types"));

    // A second plugin watches the deck, and a window shows it.
    crate::plugins::test_catalog::platform();
    switch(&state, &ws, "test-platform", true).await;
    let (status, body) = request(
        &state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/plugins/test-platform/views/board/actions"),
        Some(json!({"action": "watch", "payload": {"paths": ["talks/a.pptx"]}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut touched = state.fs_touched.subscribe();

    let edited = slide.replacen("<p:sld", "<!-- edited --><p:sld", 1);
    let written = ok(
        &state,
        &ws,
        "pkg_write",
        json!({
            "target": "talks/a.pptx",
            "expect": sha(&before),
            "replace": {"ppt/slides/slide1.xml": edited},
            "add": {"customXml/item9.xml": "<x/>"},
            "note": "edited slide 1",
        }),
    )
    .await;
    let after = std::fs::read(root.join("talks/a.pptx")).unwrap();
    assert_eq!(written, json!({"written": sha(&after)}));
    assert_eq!(part(&after, "ppt/slides/slide1.xml"), edited.as_bytes());
    assert_eq!(part(&after, "customXml/item9.xml"), b"<x/>");
    assert_eq!(
        part(&after, "ppt/presentation.xml"),
        part(&before, "ppt/presentation.xml")
    );
    // No temp beside it.
    let mut listing: Vec<String> = std::fs::read_dir(root.join("talks"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    listing.sort();
    assert_eq!(listing, ["a.pptx"]);
    // Announced like any outside write: what a window watching the file
    // re-stats on, and the watching plugin's `file-changed`.
    let paths = touched.try_recv().expect("the write is announced");
    assert!(
        paths.iter().any(|p| p == &root.join("talks/a.pptx")),
        "{paths:?}"
    );
    let started = Instant::now();
    loop {
        let (status, body) = request(
            &state,
            Method::GET,
            &format!("/api/v1/workspaces/{ws}/plugins/test-platform/query/events"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body["data"].to_string().contains("changed talks/a.pptx") {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "file-changed never reached the watcher: {body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let entry = &writes_logged(&state, 1).await[0];
    assert_eq!(entry["ws"], ws);
    assert_eq!(entry["path"], "talks/a.pptx");
    assert_eq!(entry["old"], sha(&before));
    assert_eq!(entry["new"], sha(&after));
    assert_eq!(entry["source"], Value::Null);
    assert_eq!(
        entry["parts"],
        json!({"replaced": 1, "added": 1, "removed": 0})
    );
    assert_eq!(
        entry["names"],
        json!(["ppt/slides/slide1.xml", "customXml/item9.xml"])
    );
    assert_eq!(entry["over_hold"], Value::Null);
    assert_eq!(entry["session"], "s-pkg");
    assert_eq!(entry["note"], "edited slide 1");

    // Read, then someone else saves: the write answers `changed` with the
    // hash on disk, and writes nothing.
    let read = ok(&state, &ws, "pkg_read", json!({"path": "talks/a.pptx"})).await;
    let theirs = deck();
    std::fs::write(root.join("talks/a.pptx"), &theirs).unwrap();
    let lost = ok(
        &state,
        &ws,
        "pkg_write",
        json!({
            "target": "talks/a.pptx",
            "expect": read["sha256"],
            "remove": ["customXml/item9.xml"],
        }),
    )
    .await;
    assert_eq!(lost, json!({"changed": sha(&theirs)}));
    assert_eq!(std::fs::read(root.join("talks/a.pptx")).unwrap(), theirs);
    // Gone: `changed` with no hash.
    let gone = ok(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "talks/b.pptx", "expect": sha(&theirs), "remove": ["docProps/thumbnail.jpeg"]}),
    )
    .await;
    assert_eq!(gone, json!({"changed": null}));

    // A template made into a new deck; asked again, the deck exists.
    let made = json!({
        "target": "talks/made.pptx",
        "source": "talks/a.pptx",
        "add": {"customXml/made.xml": "<made/>"},
        "note": "from a template",
    });
    let first = ok(&state, &ws, "pkg_write", made.clone()).await;
    let new = std::fs::read(root.join("talks/made.pptx")).unwrap();
    assert_eq!(first, json!({"written": sha(&new)}));
    assert_eq!(part(&new, "customXml/made.xml"), b"<made/>");
    assert_eq!(
        ok(&state, &ws, "pkg_write", made).await,
        json!({"changed": null})
    );
    // From the plugin's output folder, with a picture streamed from the
    // workspace.
    let out = crate::plugins::output::folder(&state.plugin_platform.output_root, PID, &ws);
    std::fs::create_dir_all(out.join("themes")).unwrap();
    std::fs::write(out.join("themes/t.potx"), deck()).unwrap();
    std::fs::write(root.join("pic.png"), vec![3u8; 100_000]).unwrap();
    let themed = ok(
        &state,
        &ws,
        "pkg_write",
        json!({
            "target": "talks/themed.pptx",
            "source": "output:themes/t.potx",
            "add_file": {"ppt/media/image9.png": "pic.png"},
        }),
    )
    .await;
    let themed_bytes = std::fs::read(root.join("talks/themed.pptx")).unwrap();
    assert_eq!(themed, json!({"written": sha(&themed_bytes)}));
    assert_eq!(part(&themed_bytes, "ppt/media/image9.png").len(), 100_000);
    let log = writes_logged(&state, 3).await;
    assert_eq!(log[0]["source"], "output:themes/t.potx");
    assert_eq!(log[0]["old"], Value::Null);
    assert_eq!(log[1]["source"], "talks/a.pptx");

    // A path no `writes` pattern covers, and one that leaves the workspace.
    std::fs::create_dir_all(root.join("notes")).unwrap();
    let why = refused(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "notes/a.potx", "source": "talks/a.pptx"}),
    )
    .await;
    assert!(why.contains("no [access] writes pattern"), "{why}");
    let why = refused(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "../a.pptx", "source": "talks/a.pptx"}),
    )
    .await;
    assert!(why.contains("`..` is refused"), "{why}");
    assert!(!root.join("notes/a.potx").exists());
}

/// Through the real imports: 30 writes a minute per plugin and workspace
/// (a write that answers `changed` counts too), and a plugin can't make an
/// office owner file beside a deck.
#[tokio::test]
async fn writes_are_rate_limited_and_never_make_an_owner_file() {
    let (state, ws, root) = package_workspace("pkg-rate").await;
    let why = refused(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "talks/~$a.pptx", "source": "talks/a.pptx"}),
    )
    .await;
    assert!(why.contains("starting with \".\" or \"~$\""), "{why}");
    assert!(!root.join("talks/~$a.pptx").exists());
    let stale = json!({
        "target": "talks/a.pptx",
        "expect": "0".repeat(64),
        "remove": ["docProps/thumbnail.jpeg"],
    });
    for _ in 0..30 {
        let answer = ok(&state, &ws, "pkg_write", stale.clone()).await;
        assert_eq!(answer, json!({"changed": sha(&deck())}));
    }
    let why = refused(&state, &ws, "pkg_write", stale).await;
    assert!(why.contains("at most 30 a minute"), "{why}");
}

/// A deck PowerPoint has open (its owner file beside it) is written only
/// over the hold, and the entry says so; a watched hold's end arrives as
/// `hold-ended`.
#[tokio::test]
async fn a_held_deck_is_written_only_over_the_hold() {
    let (state, ws, root) = package_workspace("pkg-held").await;
    let before = deck();
    let owner = root.join("talks/~$a.pptx");
    std::fs::write(&owner, b"someone").unwrap();
    let held = ok(&state, &ws, "pkg_held", json!({"path": "talks/a.pptx"})).await;
    assert_eq!(held, json!({"held": "office", "watching": false}));
    let edit = json!({
        "target": "talks/a.pptx",
        "expect": sha(&before),
        "add": {"customXml/h.xml": "<h/>"},
    });
    assert_eq!(
        ok(&state, &ws, "pkg_write", edit.clone()).await,
        json!({"held": "office"})
    );
    assert_eq!(std::fs::read(root.join("talks/a.pptx")).unwrap(), before);
    let mut over = edit;
    over["over_hold"] = json!(true);
    let written = ok(&state, &ws, "pkg_write", over).await;
    let after = std::fs::read(root.join("talks/a.pptx")).unwrap();
    assert_eq!(written, json!({"written": sha(&after)}));
    assert_eq!(writes_logged(&state, 1).await[0]["over_hold"], "office");

    // Watched: the hold's end reaches the plugin as `hold-ended`.
    let watched = ok(
        &state,
        &ws,
        "pkg_held",
        json!({"path": "talks/a.pptx", "watch": true}),
    )
    .await;
    assert_eq!(watched, json!({"held": "office", "watching": true}));
    std::fs::remove_file(&owner).unwrap();
    let started = Instant::now();
    loop {
        let log = ok(&state, &ws, "pkg_log", json!({})).await;
        if log["held_ended"] == json!(["talks/a.pptx"]) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "hold-ended never arrived: {log}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // Not held now: nothing to wait for.
    let why = refused(
        &state,
        &ws,
        "pkg_held",
        json!({"path": "talks/a.pptx", "watch": true}),
    )
    .await;
    assert!(why.contains("not held now"), "{why}");
}

/// The fixture deck with `extra` parts added.
fn deck_with(extra: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let src = deck();
    let mut from = zip::ZipArchive::new(std::io::Cursor::new(&src)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..from.len() {
        out.raw_copy_file(from.by_index_raw(i).unwrap()).unwrap();
    }
    for (name, bytes) in extra {
        out.start_file(
            *name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        out.write_all(bytes).unwrap();
    }
    out.finish().unwrap().into_inner()
}

const SLIDE1: &str = "ppt/slides/slide1.xml";
const SLIDE1_RELS: &str = "ppt/slides/_rels/slide1.xml.rels";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Slide 1's relationships with `rels` added.
fn rels_with(rels: &str) -> String {
    let had = String::from_utf8(part(&deck(), SLIDE1_RELS)).unwrap();
    had.replacen("</Relationships>", &format!("{rels}</Relationships>"), 1)
}

/// Slide 1 with `shape` added at the end of its shape tree.
fn slide_with(shape: &str) -> String {
    let had = String::from_utf8(part(&deck(), SLIDE1)).unwrap();
    assert!(had.contains("</p:spTree>"));
    had.replacen("</p:spTree>", &format!("{shape}</p:spTree>"), 1)
}

/// A slide part that embeds an OLE object, with its relationships and
/// payload: what a deck holding one carries.
fn ole_parts() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "ppt/slides/slide9.xml",
            br#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:cSld><p:spTree><p:graphicFrame><p:oleObj r:id="rId2" progId="Package"><p:embed/></p:oleObj></p:graphicFrame></p:spTree></p:cSld></p:sld>"#.to_vec(),
        ),
        (
            "ppt/slides/_rels/slide9.xml.rels",
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="{REL}/oleObject" Target="../embeddings/oleObject1.bin"/></Relationships>"#
            )
            .into_bytes(),
        ),
        (
            "ppt/embeddings/oleObject1.bin",
            b"\xD0\xCF\x11\xE0 an embedded package".to_vec(),
        ),
    ]
}

/// API 0.6: a write may not add embedded objects, links other than web and mail
/// links, run-program or macro actions, however they are spelled; it may
/// add web and mail links, and keep what the file already had. A template from the
/// plugin's own output folder has no baseline; the same template in the
/// workspace is its own. A refusal changes nothing and leaves no temp.
#[tokio::test]
async fn a_write_may_not_add_active_content() {
    let (state, ws, root) = package_workspace("pkg-active").await;
    let before = deck();
    let expect = sha(&before);
    let unchanged = |why: &str| {
        assert!(
            why.contains("may not add") && why.contains("nothing was written"),
            "{why}"
        );
        assert_eq!(std::fs::read(root.join("talks/a.pptx")).unwrap(), before);
        let listing: Vec<String> = std::fs::read_dir(root.join("talks"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(listing, ["a.pptx"], "a refusal leaves no temp");
    };

    // An OLE object: its relationship and its payload.
    let ole_rel = rels_with(&format!(
        r#"<Relationship Id="rId9" Type="{REL}/oleObject" Target="../embeddings/oleObject1.bin"/>"#
    ));
    let why = refused(
        &state,
        &ws,
        "pkg_write",
        json!({
            "target": "talks/a.pptx",
            "expect": expect,
            "replace": {SLIDE1_RELS: ole_rel},
            "add": {"ppt/embeddings/oleObject1.bin": "payload"},
        }),
    )
    .await;
    assert!(
        why.contains("an embedded object or control (oleobject relationship in ppt/slides/_rels/slide1.xml.rels to ppt/embeddings/oleobject1.bin)"),
        "{why}"
    );
    unchanged(&why);

    // A run-program action on hover, spelled with a character reference.
    let hover = slide_with(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="99" name="x"><a:hlinkHover r:id="" action="&#112;paction://program"/></p:cNvPr></p:nvSpPr></p:sp>"#,
    );
    let why = refused(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "talks/a.pptx", "expect": expect, "replace": {SLIDE1: hover}}),
    )
    .await;
    assert!(why.contains("the action ppaction://program"), "{why}");
    unchanged(&why);

    // A mail link that names a file to attach (a plain one is written
    // below, with the web link).
    let mail = rels_with(&format!(
        r#"<Relationship Id="rId9" Type="{REL}/hyperlink" Target="mailto:someone@example.org?attach=/etc/passwd" TargetMode="External"/>"#
    ));
    let why = refused(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "talks/a.pptx", "expect": expect, "replace": {SLIDE1_RELS: mail}}),
    )
    .await;
    assert!(
        why.contains("a link to mailto:someone@example.org?attach=/etc/passwd")
            && why.contains("a mail link may hold plain addresses"),
        "{why}"
    );
    unchanged(&why);

    // A UTF-16 slide streamed from a workspace file.
    let macro_slide = slide_with(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="99" name="x"><a:hlinkClick r:id="" action="ppaction://macro?name=Run"/></p:cNvPr></p:nvSpPr></p:sp>"#,
    )
    .replace("UTF-8", "UTF-16");
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(macro_slide.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    std::fs::write(root.join("s16.xml"), utf16).unwrap();
    let why = refused(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "talks/a.pptx", "expect": expect, "add_file": {"ppt/slides/slide99.xml": "s16.xml"}}),
    )
    .await;
    assert!(
        why.contains("the action ppaction://macro?name=run"),
        "{why}"
    );
    unchanged(&why);

    // A web link, a mail link and a slide jump are written.
    let web = rels_with(&format!(
        r#"<Relationship Id="rId9" Type="{REL}/hyperlink" Target="https://example.org/" TargetMode="External"/><Relationship Id="rId8" Type="{REL}/slide" Target="slide2.xml"/><Relationship Id="rId7" Type="{REL}/hyperlink" Target="mailto:someone@example.org?subject=Slides%20from%20the%20talk" TargetMode="External"/>"#
    ));
    let linked = slide_with(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="99" name="x"><a:hlinkClick r:id="rId9"/><a:hlinkHover r:id="rId8" action="ppaction://hlinksldjump"/></p:cNvPr></p:nvSpPr></p:sp><p:sp><p:nvSpPr><p:cNvPr id="97" name="mail"><a:hlinkClick r:id="rId7"/></p:cNvPr></p:nvSpPr></p:sp>"#,
    );
    let written = ok(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "talks/a.pptx", "expect": expect, "replace": {SLIDE1_RELS: web, SLIDE1: linked}}),
    )
    .await;
    let after = std::fs::read(root.join("talks/a.pptx")).unwrap();
    assert_eq!(written, json!({"written": sha(&after)}));

    // That web link used by a later write as a picture's source, and an
    // action that opens a file: refused, the deck as it was.
    let had = String::from_utf8(part(&after, SLIDE1)).unwrap();
    for (shape, says) in [
        (
            r#"<p:pic><p:blipFill><a:blip r:link="rId9"/></p:blipFill></p:pic>"#,
            "a web address used as a picture, media or data source (https://example.org/",
        ),
        (
            r#"<p:pic><p:blipFill><a:blip r:link="rId7"/></p:blipFill></p:pic>"#,
            "a mail address used as a picture, media or data source (mailto:someone@example.org",
        ),
        (
            r#"<p:sp><p:nvSpPr><p:cNvPr id="98" name="y"><a:hlinkClick r:id="rId9" action="ppaction://hlinkfile"/></p:cNvPr></p:nvSpPr></p:sp>"#,
            "the action ppaction://hlinkfile",
        ),
    ] {
        let slide = had.replacen("</p:spTree>", &format!("{shape}</p:spTree>"), 1);
        let why = refused(
            &state,
            &ws,
            "pkg_write",
            json!({"target": "talks/a.pptx", "expect": sha(&after), "replace": {SLIDE1: slide}}),
        )
        .await;
        assert!(why.contains(says), "{why}");
        assert_eq!(std::fs::read(root.join("talks/a.pptx")).unwrap(), after);
    }

    // A deck that already holds an OLE object: edited elsewhere, written.
    let parts = ole_parts();
    let refs: Vec<(&str, &[u8])> = parts.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    let holding = deck_with(&refs);
    std::fs::write(root.join("talks/ole.pptx"), &holding).unwrap();
    let edited = String::from_utf8(part(&holding, SLIDE1)).unwrap().replacen(
        "<p:sld",
        "<!-- edited --><p:sld",
        1,
    );
    let written = ok(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "talks/ole.pptx", "expect": sha(&holding), "replace": {SLIDE1: edited}}),
    )
    .await;
    let holding_after = std::fs::read(root.join("talks/ole.pptx")).unwrap();
    assert_eq!(written, json!({"written": sha(&holding_after)}));

    // The same deck as a template: from the workspace it is its own
    // baseline; from the plugin's output folder everything in it is new.
    let made = ok(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "talks/made.pptx", "source": "talks/ole.pptx"}),
    )
    .await;
    let made_bytes = std::fs::read(root.join("talks/made.pptx")).unwrap();
    assert_eq!(made, json!({"written": sha(&made_bytes)}));
    let out = crate::plugins::output::folder(&state.plugin_platform.output_root, PID, &ws);
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("ole.potx"), &holding).unwrap();
    let why = refused(
        &state,
        &ws,
        "pkg_write",
        json!({"target": "talks/themed.pptx", "source": "output:ole.potx"}),
    )
    .await;
    assert!(why.contains("an embedded object or control"), "{why}");
    assert!(!root.join("talks/themed.pptx").exists());
}

/// A zip of `parts`, as a small workbook is.
fn zip_of(parts: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        out.start_file(
            *name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        out.write_all(bytes).unwrap();
    }
    out.finish().unwrap().into_inner()
}

/// A chart's data workbook, plain, with `extra` parts.
fn workbook(extra: &[(&str, &[u8])]) -> Vec<u8> {
    let types = br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#;
    let root = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
    );
    let mut parts: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", types),
        ("_rels/.rels", root.as_bytes()),
        (
            "xl/workbook.xml",
            br#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheets/></workbook>"#,
        ),
    ];
    parts.extend_from_slice(extra);
    zip_of(&parts)
}

/// API 0.6 through the real component: a chart may bring its own
/// macro-free data workbook (one with a macro project is refused), and a
/// slide holding an embedded object may be duplicated with its own copy of
/// the payload (a changed copy is refused).
#[tokio::test]
async fn a_chart_may_bring_its_workbook_and_a_slide_may_be_repeated() {
    let (state, ws, root) = package_workspace("pkg-chart").await;
    let before = deck();
    let types = String::from_utf8(part(&before, "[Content_Types].xml"))
        .unwrap()
        .replacen(
            "</Types>",
            r#"<Override PartName="/ppt/charts/chart9.xml" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+xml"/></Types>"#,
            1,
        );
    let chart = r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><c:chart/><c:externalData r:id="rId1"/></c:chartSpace>"#;
    let chart_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/package" Target="../embeddings/Microsoft_Excel_Worksheet9.xlsx"/></Relationships>"#
    );
    let edit = |book: &str| {
        json!({
            "target": "talks/a.pptx",
            "expect": sha(&before),
            "replace": {"[Content_Types].xml": types},
            "add": {"ppt/charts/chart9.xml": chart, "ppt/charts/_rels/chart9.xml.rels": chart_rels},
            "add_file": {"ppt/embeddings/Microsoft_Excel_Worksheet9.xlsx": book},
        })
    };
    std::fs::write(
        root.join("macro.xlsx"),
        workbook(&[("xl/vbaProject.bin", b"x")]),
    )
    .unwrap();
    let why = refused(&state, &ws, "pkg_write", edit("macro.xlsx")).await;
    assert!(
        why.contains("the workbook embedded for chart ppt/charts/chart9.xml holds a macro project"),
        "{why}"
    );
    assert_eq!(std::fs::read(root.join("talks/a.pptx")).unwrap(), before);
    std::fs::write(root.join("plain.xlsx"), workbook(&[])).unwrap();
    let written = ok(&state, &ws, "pkg_write", edit("plain.xlsx")).await;
    let after = std::fs::read(root.join("talks/a.pptx")).unwrap();
    assert_eq!(written, json!({"written": sha(&after)}));
    assert_eq!(
        part(&after, "ppt/embeddings/Microsoft_Excel_Worksheet9.xlsx"),
        workbook(&[])
    );

    // A slide with an embedded object, duplicated with its own payload.
    let parts = ole_parts();
    let refs: Vec<(&str, &[u8])> = parts.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    let holding = deck_with(&refs);
    std::fs::write(root.join("talks/ole.pptx"), &holding).unwrap();
    let slide = String::from_utf8(parts[0].1.clone()).unwrap();
    let rels = String::from_utf8(parts[1].1.clone())
        .unwrap()
        .replace("oleObject1.bin", "oleObject2.bin");
    let duplicate = |payload: &str| {
        json!({
            "target": "talks/ole.pptx",
            "expect": sha(&holding),
            "add": {"ppt/slides/slide10.xml": slide, "ppt/slides/_rels/slide10.xml.rels": rels},
            "add_file": {"ppt/embeddings/oleObject2.bin": payload},
        })
    };
    let mut changed = parts[2].1.clone();
    *changed.last_mut().unwrap() ^= 1;
    std::fs::write(root.join("changed.bin"), &changed).unwrap();
    let why = refused(&state, &ws, "pkg_write", duplicate("changed.bin")).await;
    assert!(
        why.contains("an embedded object or control (oleobject relationship in ppt/slides/_rels/slide10.xml.rels"),
        "{why}"
    );
    assert_eq!(std::fs::read(root.join("talks/ole.pptx")).unwrap(), holding);
    std::fs::write(root.join("copy.bin"), &parts[2].1).unwrap();
    let written = ok(&state, &ws, "pkg_write", duplicate("copy.bin")).await;
    let after = std::fs::read(root.join("talks/ole.pptx")).unwrap();
    assert_eq!(written, json!({"written": sha(&after)}));
}

/// A plugin built against API 0.4 keeps running beside 0.5, through the
/// frozen world's own bindings; `hold-ended` is 0.5's, so a 0.4 manifest
/// can't declare it.
#[tokio::test]
async fn a_0_4_component_runs_beside_0_5() {
    let m = crate::plugins::test_catalog::api04();
    assert_eq!(m.api, "0.4");
    let state = test_state();
    let ws = make_workspace(&state, "api-04").await;
    switch(&state, &ws, "test-api-04", true).await;
    let root = lock(&state.workspaces).get(&ws).unwrap().root;
    std::fs::write(root.join("a.txt"), "0123456789abcdef").unwrap();
    let answer = state
        .plugin_runtime
        .call_tool(
            &state,
            &m,
            &ws,
            "s-api-04",
            "echo04",
            &json!({"text": "hi ", "path": "a.txt", "offset": 10}),
        )
        .await;
    assert_eq!(text_of(&answer), "0.4 says hi abcdef (heard )", "{answer}");
    let (status, body) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/plugins/test-api-04/views/board"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains("last: hi "), "{body}");

    let manifest = |api: &str| {
        format!(
            "id = \"hold-04\"\nname = \"H\"\nversion = \"0.1.0\"\nsummary = \"s\"\napi = \"{api}\"\n\n[provides]\nevents = [\"hold-ended\"]\n"
        )
    };
    let err = crate::plugins::parse_manifest(&manifest("0.4")).unwrap_err();
    assert!(err.contains("needs api = \"0.5\""), "{err}");
    assert!(crate::plugins::parse_manifest(&manifest("0.5")).is_ok());
}
