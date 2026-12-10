//! Builds the Windows agent shim (`shim/agent_shim.rs`) that the daemon
//! embeds and copies under each agent's name into its shim dir
//! (`runtimes::windows_shims`), plus the stand-in agent its tests run
//! (`shim/echo_args.rs`). Windows targets only; elsewhere this does nothing.
//!
//! Each is one std-only file, compiled with the rustc that builds this
//! crate, for the same target: no second cargo build, no crates. Small and
//! self-contained: optimized for size, `panic=abort`, and on MSVC the C
//! runtime linked in, so a machine without the Visual C++ runtime runs it.
#![allow(
    clippy::disallowed_methods,
    reason = "runs rustc at build time, under cargo's console: the daemon's no-window rule is for its own children"
)]

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shim/agent_shim.rs");
    println!("cargo:rerun-if-changed=shim/echo_args.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    compile("shim/agent_shim.rs", &out.join("agent-shim.exe"));
    compile("shim/echo_args.rs", &out.join("shim-echo.exe"));
    println!(
        "cargo:rustc-env=CHIMAERA_SHIM_ECHO={}",
        out.join("shim-echo.exe").display()
    );
}

fn compile(source: &str, output: &Path) {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let target = std::env::var("TARGET").expect("TARGET");
    let mut command = Command::new(rustc);
    command
        .arg(source)
        .args(["--edition", "2021", "--crate-type", "bin", "--target"])
        .arg(&target)
        .args([
            "-C",
            "opt-level=s",
            "-C",
            "panic=abort",
            "-C",
            "debuginfo=0",
        ])
        .args(["-C", "strip=symbols", "-C", "codegen-units=1"])
        .arg("-o")
        .arg(output);
    if target.ends_with("-msvc") {
        command.args(["-C", "target-feature=+crt-static"]);
    }
    // A linker named for this target (a cross build's mingw gcc): the one
    // cargo resolved, from the environment or a `.cargo/config.toml`
    // (`RUSTC_LINKER`), else the environment variable itself.
    let linker_var = format!(
        "CARGO_TARGET_{}_LINKER",
        target.to_uppercase().replace(['-', '.'], "_")
    );
    println!("cargo:rerun-if-env-changed={linker_var}");
    println!("cargo:rerun-if-env-changed=RUSTC_LINKER");
    let linker = std::env::var_os("RUSTC_LINKER")
        .filter(|l| !l.is_empty())
        .or_else(|| std::env::var_os(&linker_var));
    if let Some(linker) = linker {
        command.arg("-C").arg({
            let mut arg = std::ffi::OsString::from("linker=");
            arg.push(linker);
            arg
        });
    }
    // Lints are the shim's own business: a newer rustc's warning must never
    // fail this crate's build.
    command.args(["--cap-lints", "warn"]);
    let status = command
        .status()
        .unwrap_or_else(|e| panic!("could not run rustc for {source}: {e}"));
    assert!(status.success(), "rustc failed to build {source}");
}
