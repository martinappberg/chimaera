#[path = "src/command_manifest.rs"]
mod command_manifest;

/// Where capability files would live. The app has none: every grant is made
/// at runtime, per window (REFERENCE.md, "the command lockstep").
const CAPABILITIES_DIR: &str = "capabilities";

/// The stack the main thread gets on Windows: 8 MiB, what macOS and Linux
/// give it. The linker's default is 1 MiB, and the main thread is where the
/// webview delivers every command: the IPC handler and the spawn of the
/// command's future run there, with frames that grow with the commands'
/// futures. Reserved address space only; pages are committed as used.
const WINDOWS_MAIN_STACK: u32 = 8 * 1024 * 1024;

fn main_thread_stack() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:{WINDOWS_MAIN_STACK}");
    } else {
        println!("cargo:rustc-link-arg-bins=-Wl,--stack,{WINDOWS_MAIN_STACK}");
    }
}

fn main() {
    // tauri-build's default watches `capabilities/` unconditionally, and cargo
    // treats a watched path that does not exist as changed on every build, so
    // this crate recompiled every time. Give the same glob explicitly, which
    // drops that watch, and watch the folder only while it exists.
    if std::path::Path::new(CAPABILITIES_DIR).exists() {
        println!("cargo:rerun-if-changed={CAPABILITIES_DIR}");
    }
    println!("cargo:rerun-if-changed=windows-app-manifest.xml");
    main_thread_stack();
    // Registering the commands here generates `allow-*` permissions that the
    // runtime daemon-window capability grants to daemon-served remote URLs.
    // The same manifest feeds the runtime daemon capability, eliminating one
    // hand-maintained edge of the command/permission contract.
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .capabilities_path_pattern("./capabilities/**/*")
            .app_manifest(
                tauri_build::AppManifest::new().commands(command_manifest::DAEMON_UI_COMMANDS),
            )
            // Tauri's default Windows manifest plus the OS compatibility
            // entries: a layered child window (the title bar's caption
            // buttons, shell/title_bar.rs) exists only for an app that
            // declares Windows 8 or later.
            .windows_attributes(
                tauri_build::WindowsAttributes::new()
                    .app_manifest(include_str!("windows-app-manifest.xml")),
            ),
    )
    .expect("failed to run tauri-build");
}
