#[path = "src/command_manifest.rs"]
mod command_manifest;

/// Where capability files would live. The app has none: every grant is made
/// at runtime, per window (REFERENCE.md, "the command lockstep").
const CAPABILITIES_DIR: &str = "capabilities";

fn main() {
    // tauri-build's default watches `capabilities/` unconditionally, and cargo
    // treats a watched path that does not exist as changed on every build, so
    // this crate recompiled every time. Give the same glob explicitly, which
    // drops that watch, and watch the folder only while it exists.
    if std::path::Path::new(CAPABILITIES_DIR).exists() {
        println!("cargo:rerun-if-changed={CAPABILITIES_DIR}");
    }
    // Registering the commands here generates `allow-*` permissions that the
    // runtime daemon-window capability grants to daemon-served remote URLs.
    // The same manifest feeds the runtime daemon capability, eliminating one
    // hand-maintained edge of the command/permission contract.
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .capabilities_path_pattern("./capabilities/**/*")
            .app_manifest(
                tauri_build::AppManifest::new().commands(command_manifest::DAEMON_UI_COMMANDS),
            ),
    )
    .expect("failed to run tauri-build");
}
