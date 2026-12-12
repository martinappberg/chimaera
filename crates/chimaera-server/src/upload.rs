//! Session-scoped file uploads: the landing pad for OS-desktop drops and
//! pasted screenshots. The body STREAMS to disk chunk-by-chunk (the daemon
//! runs on shared login nodes — a whole file must never sit in RAM), capped
//! per file and per session, into `uploads_root/<session-id>/`. The route is
//! session-scoped so the daemon derives the destination itself and can prune
//! everything a session left behind when it ends.
//!
//! Two transports land files through the same caps, names and publication:
//! the one-request routes here (`upload`, `upload_to_dir`), and the chunked,
//! resumable one the web UI uses ([`chunked`]), which keeps a long transfer
//! from monopolising a remote window's tunnel and survives a dropped link.

pub(crate) mod chunked;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::StreamExt;
use serde::Deserialize;
use serde_json::json;
use tokio::io::AsyncWriteExt;

use crate::AppState;

/// A session upload lands under bounded daemon state, so one reference/drop
/// stays comfortably below the session-wide quota.
pub(crate) const MAX_SESSION_UPLOAD_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// A Finder/tree upload lands on the user's chosen filesystem and streams with
/// constant memory. Keep a finite request ceiling for abuse/accident safety,
/// but make it useful for large remote-host artifacts and datasets.
pub(crate) const MAX_DIR_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Hard cap on a session's whole uploads dir — the bounded-state rule: a
/// session cannot grow `~/.chimaera` without limit by receiving drops.
pub(crate) const MAX_SESSION_UPLOAD_BYTES: u64 = 256 * 1024 * 1024;
/// Hard cap on the file COUNT in a session's uploads dir. Bounds inode use and
/// keeps the per-upload `dir_usage` rescan cheap (it walks every entry), so a
/// flood of tiny drops can't turn each new upload into an ever-slower scan.
pub(crate) const MAX_SESSION_UPLOAD_FILES: usize = 256;

#[derive(Deserialize)]
pub(crate) struct UploadQuery {
    /// Suggested filename; sanitized to a strict basename server-side.
    #[serde(default)]
    name: Option<String>,
}

/// A safe basename for the uploaded file: no separators (path traversal on a
/// shared login node), no control bytes (it gets typed into shells/prompts),
/// no dot-dirs, bounded length. `None` rejects the name outright.
pub(super) fn sanitize_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    if name.is_empty() || name.len() > 200 || name == "." || name == ".." {
        return None;
    }
    if name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return None;
    }
    Some(name.to_string())
}

/// Why this host's filesystem can't hold `name` as a folder entry under the
/// name the user gave it, or `None`. Only Windows adds rules: a `:` names an
/// alternate data stream (the bytes would land out of sight, or `C:x` would
/// leave the folder), and a device name or a trailing dot or space is created
/// literally through a canonical `\\?\` path, where Explorer can no longer
/// open or delete it. Landing-pad names need no check: `mention_safe_name`
/// already drops the characters and renames a device name.
pub(super) fn folder_name_error(name: &str) -> Option<String> {
    if cfg!(windows) {
        windows_name_error(name)
    } else {
        None
    }
}

/// Windows' naming rules for one entry, as `shared/fsNames.ts` writes them
/// for the create and rename inputs. Device names are reserved with any
/// extension (`nul.txt` is NUL), the superscript-digit ports included.
pub(super) fn windows_name_error(name: &str) -> Option<String> {
    if name.contains(['\\', ':', '*', '?', '"', '<', '>', '|']) {
        return Some(format!(
            "{name}: a file name on Windows cannot contain \\ : * ? \" < > |"
        ));
    }
    if name.ends_with(['.', ' ']) {
        return Some(format!(
            "{name}: a file name on Windows cannot end with a dot or space"
        ));
    }
    windows_device_stem(name).map(|stem| format!("{name}: “{stem}” is a reserved name on Windows"))
}

/// The device a name stands for on Windows (`CON` for `con.png`), or `None`.
/// Device names are reserved with any extension (`nul.txt` is NUL; Windows
/// 10 writes such a file's bytes to the device), the superscript-digit ports
/// included. Spaces between the name and the first dot do not save it
/// (`con .md` is CON), as `shared/fsNames.ts` also has it.
fn windows_device_stem(name: &str) -> Option<String> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|rest| {
            let mut chars = rest.chars();
            matches!(
                (chars.next(), chars.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
    };
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || numbered("COM")
        || numbered("LPT");
    device.then_some(stem)
}

/// Whether `c` ends or splits an `@mention` of a landed path on the way to
/// the agent. Whitespace ends claude's bare `@path`, a codex prose path and
/// the UI's token (JS `\s` also counts U+FEFF, which Rust's does not); claude
/// reads `#` as a line anchor and `:` as an MCP resource, and its trailing
/// `\b` drops closing punctuation; the UI parser (`shared/fileRef.ts`) splits
/// on `=`, `|` and its CJK separators, rejects quotes, globs and `$`, and
/// reads `…` as an abbreviation. Non-ASCII letters and marks stay (NFD names
/// too).
fn ends_mention(c: char) -> bool {
    c.is_whitespace()
        || (c.is_ascii() && !c.is_ascii_alphanumeric() && !matches!(c, '.' | '_' | '-'))
        || "\u{feff}…、，；。：「」『』【】〈〉《》".contains(c)
}

/// The landing-pad name for a sanitized upload name: one token the mention
/// parsers read whole, so the @mention typed after a drop resolves
/// (`Screenshot 2026-09-26 at 12.30.png` → `Screenshot-2026-09-26-at-12.30.png`).
/// Each run of mention-ending characters becomes one `-` (none beside an
/// existing `-`, `_` or `.`), a dot run becomes one dot (`...` is an
/// abbreviation too), a trailing `.`/`-` goes (claude's `\b` would cut it), and
/// so does a leading `-` (a shell reads it as a flag). A name whose stem was
/// all separators gets `upload` rather than becoming a dotfile (`???.png` →
/// `upload.png`). A name that still ends in a non-ASCII character is quoted
/// by the client's composer (`composeAgentPathReference`). The cases live in
/// `web-ui/src/lib/net/uploadNames.fixture.json`, shared with the UI's parser
/// test. Landing-pad names are machine-owned; `/fs/upload` keeps the user's
/// name verbatim.
pub(crate) fn mention_safe_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut gap = false;
    for c in name.chars() {
        if ends_mention(c) {
            gap = true;
            continue;
        }
        let joiner = matches!(c, '-' | '_' | '.');
        if gap && !joiner && !out.is_empty() && !out.ends_with(['-', '_', '.']) {
            out.push('-');
        }
        gap = false;
        if !(c == '.' && out.ends_with('.')) {
            out.push(c);
        }
    }
    let out = out.trim_end_matches(['.', '-']).trim_start_matches('-');
    if out.is_empty() {
        "upload".to_string()
    } else if out.starts_with('.') && !name.starts_with('.') {
        format!("upload{out}")
    } else if windows_device_stem(out).is_some() {
        // `con.png`, `nul.txt`, `com1.log` name a device on Windows: the
        // bytes would go there while the agent is handed a path to nothing.
        // Renamed on every host, so one name list holds for both halves.
        format!("upload-{out}")
    } else {
        out.to_string()
    }
}

/// Current (bytes, file-count) in a session's uploads dir (flat — uploads are
/// never nested). Missing dir reads as (0, 0). One scan feeds both caps; one
/// blocking-pool hop for the whole scan.
pub(super) async fn dir_usage(dir: &Path) -> (u64, usize) {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || dir_usage_blocking(&dir))
        .await
        .unwrap_or((0, 0))
}

/// POST /api/v1/sessions/{id}/upload?name= — stream the raw request body into
/// the session's uploads dir and answer `{path, name, size}` with the
/// absolute path on THIS host (for remote sessions the request already rode
/// the tunnel to the daemon that owns the session, so the path is valid where
/// the session runs). The file lands under a mention-safe form of `name`
/// (`mention_safe_name`), which `name` in the answer reports. 404 for unknown
/// sessions, 400 for bad names, 413 past the per-file or per-session cap.
/// Bearer-authed like every REST route.
pub(crate) async fn upload(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if !session_known(&state, &id) {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("unknown session {id}")})),
        )
            .into_response();
    }

    let Some(name) = sanitize_name(query.name.as_deref().unwrap_or("upload.bin")) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid file name"})),
        )
            .into_response();
    };
    let name = mention_safe_name(&name);

    let dir = state.uploads_root.join(&id);
    if let Err(err) = tokio::fs::create_dir_all(&dir).await {
        return internal(&dir, "failed to create uploads dir", &err.into());
    }
    let (existing, existing_count) = dir_usage(&dir).await;
    if let Some(refusal) =
        session_refusal(&name, declared_length(&headers), existing, existing_count)
    {
        return refusal;
    }

    // Stream to a hidden tmp sibling, then rename — a partial upload is never
    // visible under its final name (an agent could read it mid-write).
    let token = &chimaera_core::generate_token()[..8];
    let tmp = dir.join(format!(".{name}.{token}.tmp"));
    let mut file = match tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .await
    {
        Ok(file) => file,
        Err(err) => return internal(&tmp, "failed to open upload file", &err.into()),
    };
    let mut written: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(err) => {
                drop(file);
                let _ = tokio::fs::remove_file(&tmp).await;
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": format!("upload stream failed: {err}")})),
                )
                    .into_response();
            }
        };
        written += chunk.len() as u64;
        if written > MAX_SESSION_UPLOAD_FILE_BYTES || existing + written > MAX_SESSION_UPLOAD_BYTES
        {
            drop(file);
            let _ = tokio::fs::remove_file(&tmp).await;
            let limit = if written > MAX_SESSION_UPLOAD_FILE_BYTES {
                format!("file limit {MAX_SESSION_UPLOAD_FILE_BYTES} bytes")
            } else {
                format!("session upload limit {MAX_SESSION_UPLOAD_BYTES} bytes")
            };
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({"error": format!("upload too large ({limit})")})),
            )
                .into_response();
        }
        if let Err(err) = file.write_all(&chunk).await {
            drop(file);
            let _ = tokio::fs::remove_file(&tmp).await;
            return write_refusal(&tmp, &err);
        }
    }
    if let Err(err) = settle(&mut file).await {
        drop(file);
        let _ = tokio::fs::remove_file(&tmp).await;
        return write_refusal(&tmp, &err);
    }
    drop(file);

    // Re-check with every in-flight tmp included. Two concurrent uploads can
    // both pass the initial snapshot; at completion at least the later check
    // observes their combined bytes/count and rejects before publication.
    let (current, current_count) = dir_usage(&dir).await;
    if current > MAX_SESSION_UPLOAD_BYTES || current_count > MAX_SESSION_UPLOAD_FILES {
        let _ = tokio::fs::remove_file(&tmp).await;
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"error": "session upload quota reached during concurrent uploads"})),
        )
            .into_response();
    }

    let (target, final_name) = match publish_in_session(&dir, &tmp, &name).await {
        Ok(published) => published,
        Err(refusal) => return refusal,
    };

    Json(json!({
        "path": chimaera_core::paths::wire_path(&target),
        "name": final_name,
        "size": written,
    }))
    .into_response()
}

/// Whether `id` names a session an upload may land for. Doubles as
/// path-safety: only a registered id (a generated token, never
/// attacker-shaped) becomes a directory name.
pub(super) fn session_known(state: &AppState, id: &str) -> bool {
    state.sessions.get(id).is_some()
        || state.chat.get(id).is_some()
        || crate::lock(&state.agents).contains_key(id)
}

/// Give a finished session upload its final name: the (mention-safe) dropped
/// name when free, else that name behind a short random prefix, never a
/// clobber. The exists→rename window is racy only against the same user
/// re-dropping the same name in the same instant — an accepted,
/// self-inflicted overwrite. A refusal has already removed `tmp`.
#[allow(
    clippy::result_large_err,
    reason = "the Err is the HTTP response the handler returns as it is"
)]
pub(super) async fn publish_in_session(
    dir: &Path,
    tmp: &Path,
    name: &str,
) -> Result<(PathBuf, String), Response> {
    let mut target = dir.join(name);
    let mut final_name = name.to_string();
    if tokio::fs::try_exists(&target).await.unwrap_or(false) {
        let mut available = None;
        for _ in 0..16 {
            let prefix = &chimaera_core::generate_token()[..8];
            let candidate = format!("{prefix}-{name}");
            if !tokio::fs::try_exists(dir.join(&candidate))
                .await
                .unwrap_or(true)
            {
                available = Some(candidate);
                break;
            }
        }
        let Some(candidate) = available else {
            let _ = tokio::fs::remove_file(tmp).await;
            return Err((
                StatusCode::CONFLICT,
                Json(json!({"error": "could not choose a free upload name"})),
            )
                .into_response());
        };
        final_name = candidate;
        target = dir.join(&final_name);
    }
    if let Err(err) = tokio::fs::rename(tmp, &target).await {
        let _ = tokio::fs::remove_file(tmp).await;
        return Err(internal(&target, "failed to finalize upload", &err.into()));
    }
    Ok((target, final_name))
}

/// Give a finished folder upload its final name: the user's own name, or a
/// " copy" sibling when that is taken — never a clobber. A refusal has
/// already removed `tmp`.
#[allow(
    clippy::result_large_err,
    reason = "the Err is the HTTP response the handler returns as it is"
)]
pub(super) async fn publish_in_dir(
    dir: &Path,
    tmp: &Path,
    name: &str,
) -> Result<(PathBuf, String), Response> {
    let mut target = dir.join(name);
    let mut final_name = name.to_string();
    if tokio::fs::try_exists(&target).await.unwrap_or(false) {
        let (stem, ext) = match name.split_once('.') {
            Some((s, e)) => (s.to_string(), format!(".{e}")),
            None => (name.to_string(), String::new()),
        };
        let mut available = None;
        for n in 1..10_000 {
            let candidate = if n == 1 {
                format!("{stem} copy{ext}")
            } else {
                format!("{stem} copy {n}{ext}")
            };
            if !tokio::fs::try_exists(dir.join(&candidate))
                .await
                .unwrap_or(true)
            {
                available = Some(candidate);
                break;
            }
        }
        let Some(candidate) = available else {
            let _ = tokio::fs::remove_file(tmp).await;
            return Err((
                StatusCode::CONFLICT,
                Json(json!({"error": "no free copy name available"})),
            )
                .into_response());
        };
        final_name = candidate;
        target = dir.join(&final_name);
    }
    if let Err(err) = tokio::fs::rename(tmp, &target).await {
        let _ = tokio::fs::remove_file(tmp).await;
        return Err(internal(&target, "failed to finalize upload", &err.into()));
    }
    Ok((target, final_name))
}

/// The directory a folder upload names, canonical, or the 400 that says why
/// it cannot take a file.
#[allow(
    clippy::result_large_err,
    reason = "the Err is the HTTP response the handler returns as it is"
)]
pub(super) async fn resolve_upload_dir(raw: &str) -> Result<PathBuf, Response> {
    let refuse = |message: String| {
        (StatusCode::BAD_REQUEST, Json(json!({"error": message}))).into_response()
    };
    // Not `tokio::fs::canonicalize`: on Windows that answers a `\\?\` path,
    // under which a name Windows reserves is created literally.
    let path = PathBuf::from(raw);
    let dir = tokio::task::spawn_blocking(move || chimaera_core::paths::canonicalize(&path))
        .await
        .map_err(|err| refuse(format!("{raw}: {err}")))?
        .map_err(|err| refuse(format!("{raw}: {err}")))?;
    match tokio::fs::metadata(&dir).await {
        Ok(meta) if meta.is_dir() => Ok(dir),
        Ok(_) => Err(refuse(format!("{raw} is not a directory"))),
        Err(err) => Err(refuse(format!("{raw}: {err}"))),
    }
}

/// The request's declared body length, when it sent one.
fn declared_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(axum::http::header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

/// A byte count the way the UI and the docs write one (`64 MB`, `3.2 GB`;
/// binary multiples).
pub(super) fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 || (value - value.round()).abs() < 0.05 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Flush `file` to the filesystem and report what that surfaces. A network
/// filesystem accepts writes into its cache and reports a full disk or an
/// exceeded quota only here; without it the rename would publish a file
/// that is shorter than what was sent.
pub(super) async fn settle(file: &mut tokio::fs::File) -> std::io::Result<()> {
    file.flush().await?;
    file.sync_all().await
}

/// Why writing an upload failed, in words: the two causes a user can act on
/// are named, anything else keeps the system's own message.
pub(super) fn write_failure(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::StorageFull => "the destination is out of space".to_string(),
        std::io::ErrorKind::QuotaExceeded => "the destination is over its disk quota".to_string(),
        _ => format!("failed to write upload: {err}"),
    }
}

#[derive(Deserialize)]
pub(crate) struct DirUploadQuery {
    /// Absolute destination directory on the daemon's filesystem.
    dir: String,
    /// Suggested filename; sanitized to a strict basename server-side.
    #[serde(default)]
    name: Option<String>,
}

/// POST /api/v1/fs/upload?dir=<abs>&name= — stream the raw request body into a
/// user-chosen directory (an OS-desktop drop onto a Finder pane or the FILES
/// tree). Unlike the session route this lands the file on the user's own
/// filesystem — same trust model as PUT /fs/file (the daemon runs as the
/// user), so there are no per-dir byte/count caps, only the per-file cap that
/// bounds one gesture. Collisions get a " copy" sibling rather than clobbering.
/// Answers `{path, name, size}`. Bearer-authed; 400 for a bad name or a
/// non-directory `dir`, 413 past the per-file cap.
pub(crate) async fn upload_to_dir(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DirUploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let Some(name) = sanitize_name(query.name.as_deref().unwrap_or("upload.bin")) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid file name"})),
        )
            .into_response();
    };
    if let Some(why) = folder_name_error(&name) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": why}))).into_response();
    }
    // Refused before a byte is read: a file past the cap otherwise crosses the
    // whole link first, and the answer can be lost to the reset that follows.
    if declared_length(&headers).is_some_and(|len| len > MAX_DIR_UPLOAD_BYTES) {
        return too_large(format!(
            "{name} is larger than {}, the most one request can carry",
            human_bytes(MAX_DIR_UPLOAD_BYTES)
        ));
    }
    let dir = match resolve_upload_dir(&query.dir).await {
        Ok(dir) => dir,
        Err(refusal) => return refusal,
    };

    // Hidden tmp sibling then rename — a partial upload never appears under its
    // final name.
    let token = &chimaera_core::generate_token()[..8];
    let tmp = dir.join(format!(".{name}.{token}.tmp"));
    let mut file = match tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .await
    {
        Ok(file) => file,
        Err(err) => return internal(&tmp, "failed to open upload file", &err.into()),
    };
    let mut written: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(err) => {
                drop(file);
                let _ = tokio::fs::remove_file(&tmp).await;
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": format!("upload stream failed: {err}")})),
                )
                    .into_response();
            }
        };
        written += chunk.len() as u64;
        if written > MAX_DIR_UPLOAD_BYTES {
            drop(file);
            let _ = tokio::fs::remove_file(&tmp).await;
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({
                    "error": format!("upload too large (file limit {MAX_DIR_UPLOAD_BYTES} bytes)")
                })),
            )
                .into_response();
        }
        if let Err(err) = file.write_all(&chunk).await {
            drop(file);
            let _ = tokio::fs::remove_file(&tmp).await;
            return write_refusal(&tmp, &err);
        }
    }
    if let Err(err) = settle(&mut file).await {
        drop(file);
        let _ = tokio::fs::remove_file(&tmp).await;
        return write_refusal(&tmp, &err);
    }
    drop(file);

    let (target, final_name) = match publish_in_dir(&dir, &tmp, &name).await {
        Ok(published) => published,
        Err(refusal) => return refusal,
    };
    // Nudge the git watcher so the tree/panel refetch without polling (same
    // reason the fs mutations do).
    crate::git::mark_path_dirty(&state, &query.dir).await;

    Json(json!({
        "path": chimaera_core::paths::wire_path(&target),
        "name": final_name,
        "size": written,
    }))
    .into_response()
}

/// What a session upload of `size` bytes (when the request declared one) is
/// refused for before any of it is read: the file-count cap, the per-file
/// cap, or the room the session has left.
pub(super) fn session_refusal(
    name: &str,
    size: Option<u64>,
    existing: u64,
    existing_count: usize,
) -> Option<Response> {
    if existing_count >= MAX_SESSION_UPLOAD_FILES {
        return Some(too_large(format!(
            "session upload file limit ({MAX_SESSION_UPLOAD_FILES} files) reached"
        )));
    }
    let size = size?;
    if size > MAX_SESSION_UPLOAD_FILE_BYTES {
        return Some(too_large(format!(
            "{name} is {}; a file dropped on a session can be at most {}",
            human_bytes(size),
            human_bytes(MAX_SESSION_UPLOAD_FILE_BYTES)
        )));
    }
    if existing.saturating_add(size) > MAX_SESSION_UPLOAD_BYTES {
        return Some(too_large(format!(
            "{name} is {} and this session has {} of its {} left for dropped files",
            human_bytes(size),
            human_bytes(MAX_SESSION_UPLOAD_BYTES.saturating_sub(existing)),
            human_bytes(MAX_SESSION_UPLOAD_BYTES)
        )));
    }
    None
}

pub(super) fn too_large(message: String) -> Response {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        Json(json!({"error": message})),
    )
        .into_response()
}

/// The answer for a write, flush or sync that failed: 507 with the cause in
/// words when the filesystem is full or over quota, else a 500.
pub(super) fn write_refusal(path: &Path, err: &std::io::Error) -> Response {
    tracing::warn!(path = %path.display(), %err, "failed to write upload");
    let status = match err.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            StatusCode::INSUFFICIENT_STORAGE
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({"error": write_failure(err)}))).into_response()
}

pub(super) fn internal(path: &Path, what: &str, err: &anyhow::Error) -> Response {
    tracing::warn!(path = %path.display(), %err, "{what}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": format!("{what}: {err}")})),
    )
        .into_response()
}

/// How long a chat send waits for its images' saved copies (see
/// `save_send_images`). Local disks take milliseconds; this only bites a
/// stalled network filesystem.
const SAVE_BUDGET: std::time::Duration = std::time::Duration::from_secs(3);

/// The saved copy's extension for an image media type; `None` for a type the
/// daemon does not keep (the pixels still reach the agent).
fn image_extension(media_type: &str) -> Option<&'static str> {
    match media_type {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

/// Save a chat send's images beside the session's drops and stamp each
/// block's `path`, so the journaled `UserMessage` can show the pictures
/// after a reload, in another window, or on replay. A client never names
/// the copy: whatever `path` it sent is dropped first. The session's byte
/// and file caps apply as they do to drops; an image that does not fit (or
/// fails to decode or write) keeps `path: None` and still reaches the
/// agent — the copy is for display, never a reason to refuse a send.
///
/// Decode and writes run on the blocking pool (`~/.chimaera` sits on NFS on
/// the login nodes this daemon serves). The base64 is cloned into it: at
/// most `COMMAND_IMAGE_BASE64_TOTAL_MAX`, transient, and the command stays
/// intact whatever happens to the save. The send waits on the save, so the
/// save gets `SAVE_BUDGET`: a stalled filesystem costs the message its
/// pictures, never its delivery — the abandoned save stops before its next
/// image, and whatever it still finishes is taken back.
///
/// Answers the saved paths, so a send the chat manager then refuses can
/// take its copies back (`discard_saved_images`).
pub(crate) async fn save_send_images(
    state: &Arc<AppState>,
    session_id: &str,
    cmd: &mut chimaera_agent::model::AgentCommand,
) -> Vec<String> {
    use chimaera_agent::model::ContentBlock;
    let Some(blocks) = cmd.send_blocks_mut() else {
        return Vec::new();
    };
    let mut wanted: Vec<(usize, &'static str, String)> = Vec::new();
    for (index, block) in blocks.iter_mut().enumerate() {
        if let ContentBlock::Image {
            media_type,
            data,
            path,
        } = block
        {
            *path = None;
            if let Some(ext) = image_extension(media_type) {
                wanted.push((index, ext, data.clone()));
            }
        }
    }
    if wanted.is_empty() {
        return Vec::new();
    }
    let dir = state.uploads_root.join(session_id);
    let abandoned = Arc::new(AtomicBool::new(false));
    let flag = abandoned.clone();
    let mut save = tokio::task::spawn_blocking(move || save_images_blocking(&dir, wanted, &flag));
    let saved = match tokio::time::timeout(SAVE_BUDGET, &mut save).await {
        Ok(joined) => joined.unwrap_or_default(),
        Err(_) => {
            abandoned.store(true, Ordering::SeqCst);
            tracing::warn!(
                session_id,
                "saving chat images took too long; sent without copies"
            );
            // Whatever it still finishes is referenced by nothing.
            tokio::spawn(async move {
                if let Ok(late) = save.await {
                    discard_saved_images(late.into_iter().map(|(_, path)| path).collect());
                }
            });
            Vec::new()
        }
    };
    let mut paths = Vec::with_capacity(saved.len());
    for (index, saved_path) in saved {
        if let Some(ContentBlock::Image { path, .. }) = blocks.get_mut(index) {
            paths.push(saved_path.clone());
            *path = Some(saved_path);
        }
    }
    paths
}

/// Remove copies `save_send_images` made for a send that was then refused.
/// Detached and best-effort, like the prunes.
pub(crate) fn discard_saved_images(paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    tokio::task::spawn_blocking(move || {
        for path in paths {
            let _ = std::fs::remove_file(path);
        }
    });
}

/// `save_send_images`' blocking half: decode, then write each image through
/// a hidden tmp sibling (never visible half-written), checking the session
/// caps before every file. Answers `(block index, absolute path)` for each
/// image saved.
pub(crate) fn save_images_blocking(
    dir: &Path,
    images: Vec<(usize, &'static str, String)>,
    abandoned: &AtomicBool,
) -> Vec<(usize, String)> {
    use base64::Engine as _;
    if let Err(err) = std::fs::create_dir_all(dir) {
        tracing::warn!(dir = %dir.display(), %err, "failed to create uploads dir for chat images");
        return Vec::new();
    }
    let (mut bytes_used, mut files_used) = dir_usage_blocking(dir);
    let mut saved = Vec::new();
    for (index, ext, data) in images {
        if abandoned.load(Ordering::SeqCst) {
            break;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()) else {
            tracing::debug!("chat image is not valid base64; not saved");
            continue;
        };
        let size = bytes.len() as u64;
        if files_used >= MAX_SESSION_UPLOAD_FILES
            || bytes_used.saturating_add(size) > MAX_SESSION_UPLOAD_BYTES
        {
            tracing::debug!(dir = %dir.display(), "session upload quota reached; chat image not saved");
            continue;
        }
        let token = &chimaera_core::generate_token()[..8];
        let target = dir.join(format!("image-{token}.{ext}"));
        let tmp = dir.join(format!(".image-{token}.{ext}.tmp"));
        let written = std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, &target));
        if let Err(err) = written {
            let _ = std::fs::remove_file(&tmp);
            tracing::warn!(path = %target.display(), %err, "failed to save chat image");
            continue;
        }
        bytes_used += size;
        files_used += 1;
        saved.push((index, chimaera_core::paths::wire_path(&target)));
    }
    saved
}

/// `dir_usage`'s scan, for callers already on the blocking pool.
fn dir_usage_blocking(dir: &Path) -> (u64, usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut total = 0u64;
    let mut count = 0usize;
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total += meta.len();
                count += 1;
            }
        }
    }
    (total, count)
}

/// Remove everything a session uploaded. Best-effort and detached: deleting
/// a big dir on NFS can stall, and no caller (DELETE, retire, close-all)
/// should block on it.
pub(crate) fn prune_session_uploads(state: &Arc<AppState>, session_id: &str) {
    state.chunked_uploads.forget_session(session_id);
    prune_dir(state.uploads_root.join(session_id));
}

/// Remove EVERY session's uploads — the close-all / shutdown companion of
/// `prune_session_uploads` (kill_all never touches `recents::retire`, so
/// per-session hooks would miss plain shells).
pub(crate) fn prune_all_uploads(state: &Arc<AppState>) {
    state.chunked_uploads.forget_sessions();
    prune_dir(state.uploads_root.clone());
}

fn prune_dir(dir: PathBuf) {
    tokio::task::spawn_blocking(move || {
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(dir = %dir.display(), %err, "failed to prune uploads");
            }
        }
    });
}

/// Boot-time sweep: after ledger restore settles, remove upload dirs whose
/// session no longer exists in any registry — crash leftovers and sessions
/// that died while no daemon was watching. Detached so it never delays boot.
pub(crate) fn spawn_boot_prune(state: Arc<AppState>) {
    tokio::spawn(async move {
        state.wait_restored().await;
        let root = state.uploads_root.clone();
        let Ok(mut entries) = tokio::fs::read_dir(&root).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(id) = name.to_str() else { continue };
            let live = state.sessions.get(id).is_some()
                || state.chat.get(id).is_some()
                || crate::lock(&state.agents).contains_key(id);
            if !live {
                prune_dir(entry.path());
            }
        }
    });
}
