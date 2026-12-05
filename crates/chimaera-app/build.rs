#[path = "src/command_manifest.rs"]
mod command_manifest;

fn main() {
    println!("cargo:rerun-if-changed=windows-app-manifest.xml");
    // Registering the commands here generates `allow-*` permissions that the
    // runtime daemon-window capability grants to daemon-served remote URLs.
    // The same manifest feeds the runtime daemon capability, eliminating one
    // hand-maintained edge of the command/permission contract.
    tauri_build::try_build(
        tauri_build::Attributes::new()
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
