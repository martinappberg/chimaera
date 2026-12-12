//! Cursor CLI's Windows launcher, run as the program it launches.
//!
//! Cursor's CLI ships on Windows as a script chain around a bundled Node:
//! `cursor-agent.cmd` starts `powershell.exe -File cursor-agent.ps1`, which
//! starts the package's own `node.exe index.js` with the arguments (package
//! 2026.12.04-3564be9; there is no `cursor-agent.exe`). Started through the
//! `.cmd`, every argument passes cmd.exe (Rust refuses a newline in one,
//! cmd expands `%`) and then Windows PowerShell 5.1's re-quoting (an inner
//! `"` is dropped); each start also pays for a cmd and a PowerShell, about
//! two seconds, and a Ctrl+C in a terminal reaches cmd, which then asks
//! "Terminate batch job (Y/N)?". So a spawn of that launcher runs what the
//! `.ps1` would: the `node.exe` and `index.js` beside it, else those of the
//! newest release under `versions\`, with the environment the `.ps1` sets.
//!
//! [`install`] hands [`redirect`] to `chimaera_core::proc::redirect_launchers`
//! (the daemon calls it as its state is made, `chimaera-server`
//! `AppState::new`), so `proc::command` and the terminal engine's spawn
//! (`chimaera-pty`) apply it: every caller that names the launcher
//! (detection resolves `cursor-agent` to it) gets the direct start. Unix has
//! no such launcher: there [`redirect`] never answers.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use chimaera_core::proc::Redirect;

/// Make every spawn in this process start Cursor's launcher as its node
/// ([`redirect`]). Idempotent.
pub fn install() {
    let _ = chimaera_core::proc::redirect_launchers(redirect);
}

/// The launcher names that are redirected, lower-case. Only the names
/// detection resolves: the official installer's `agent.cmd` copy is never
/// spawned by name.
const CURSOR_LAUNCHERS: [&str; 2] = ["cursor-agent.cmd", "cursor-agent.ps1"];

/// The direct start of `program` when it is a Cursor CLI launcher whose
/// package is complete (blocking: a few stats, and only for those names).
/// `None` for every other program and on Unix.
pub fn redirect(program: &OsStr) -> Option<Redirect> {
    if !cfg!(windows) {
        return None;
    }
    let launcher = Path::new(program);
    let name = launcher.file_name()?.to_str()?.to_ascii_lowercase();
    if !CURSOR_LAUNCHERS.contains(&name.as_str()) {
        return None;
    }
    let (node, script) = cursor_entry(launcher)?;
    let mut env = vec![(
        // The CLI names itself in its messages from this (`cursor-agent`
        // rather than `agent`); the `.cmd` sets it to its own file name.
        OsString::from("CURSOR_INVOKED_AS"),
        OsString::from(name),
    )];
    // The `.ps1`'s default, kept so a start reuses the compile cache the
    // user's own runs fill; a value the daemon inherited is left alone.
    if std::env::var_os("NODE_COMPILE_CACHE").is_none() {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            env.push((
                OsString::from("NODE_COMPILE_CACHE"),
                PathBuf::from(local)
                    .join("cursor-compile-cache")
                    .into_os_string(),
            ));
        }
    }
    Some(Redirect {
        program: node,
        args: vec![script.into_os_string()],
        env,
    })
}

/// The `node.exe` and `index.js` the `.ps1` beside `launcher` would run, if
/// both are files: the launcher's own folder when it holds them (the `.ps1`
/// run from a release folder), else the newest release folder under its
/// `versions\` (the installed layout, the official installer's and the
/// managed one alike). Blocking.
pub fn cursor_entry(launcher: &Path) -> Option<(PathBuf, PathBuf)> {
    let dir = launcher.parent()?;
    let pair = |at: &Path| {
        let (node, script) = (at.join("node.exe"), at.join("index.js"));
        (node.is_file() && script.is_file()).then_some((node, script))
    };
    if let Some(found) = pair(dir) {
        return Some(found);
    }
    let versions = dir.join("versions");
    let newest = std::fs::read_dir(&versions)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            Some((release_day(&name)?, name))
        })
        .max()?;
    pair(&versions.join(newest.1))
}

/// The day of a Cursor release folder name, `YYYYMMDD`, the key the `.ps1`
/// sorts on, or `None` unless the name has its form
/// `^\d{4}\.\d{1,2}\.\d{1,2}(-\d{2}-\d{2}-\d{2})?-[a-f0-9]+$`. A staged
/// `<release>.new` or a kept `<release>.previous` is not a release.
fn release_day(name: &str) -> Option<u32> {
    let digits = |s: &str, min: usize, max: usize| {
        (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
    };
    let mut parts = name.split('-');
    let date = parts.next()?;
    let rest: Vec<&str> = parts.collect();
    let commit = match rest.as_slice() {
        [commit] => commit,
        [h, m, s, commit] if [h, m, s].iter().all(|p| digits(p, 2, 2)) => commit,
        _ => return None,
    };
    if commit.is_empty()
        || !commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut ymd = date.split('.');
    let (y, m, d) = (ymd.next()?, ymd.next()?, ymd.next()?);
    if ymd.next().is_some() || !digits(y, 4, 4) || !digits(m, 1, 2) || !digits(d, 1, 2) {
        return None;
    }
    let num = |s: &str| s.parse::<u32>().ok();
    Some(num(y)? * 10_000 + num(m)? * 100 + num(d)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_names_follow_the_launchers_own_pattern() {
        assert_eq!(release_day("2026.12.04-3564be9"), Some(20261204));
        assert_eq!(release_day("2026.1.4-abc"), Some(20260104));
        assert_eq!(release_day("2026.12.04-10-30-00-3564be9"), Some(20261204));
        for not in [
            "2026.12.04-3564be9.new",
            "2026.12.04-3564be9.previous",
            "2026.12.04",
            "2026.12.04-",
            "2026.12.04-ABC",
            "26.12.04-abc",
            "2026.123.04-abc",
            "2026.12.04.1-abc",
            "2026.12.04-1-30-00-abc",
            "pending-launchers",
        ] {
            assert_eq!(release_day(not), None, "{not}");
        }
    }

    fn release(root: &Path, name: &str) -> PathBuf {
        let dir = root.join("versions").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("node.exe"), b"").unwrap();
        std::fs::write(dir.join("index.js"), b"").unwrap();
        dir
    }

    #[test]
    fn the_newest_complete_release_runs() {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-agent-cursor-launch-{}",
            std::process::id()
        ));
        let launcher = root.join("cursor-agent.cmd");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&launcher, b"@echo off\n").unwrap();
        assert_eq!(cursor_entry(&launcher), None, "no release yet");

        release(&root, "2026.10.14-941492e");
        let newest = release(&root, "2026.12.04-3564be9");
        // A staged and a kept tree are never chosen, however they sort.
        release(&root, "2026.12.09-aaaaaaa.new");
        release(&root, "2026.12.09-aaaaaaa.previous");
        std::fs::create_dir_all(root.join("versions").join("pending-launchers")).unwrap();
        assert_eq!(
            cursor_entry(&launcher),
            Some((newest.join("node.exe"), newest.join("index.js")))
        );

        // Beside the launcher wins: the `.ps1` checks there first.
        std::fs::write(root.join("node.exe"), b"").unwrap();
        std::fs::write(root.join("index.js"), b"").unwrap();
        assert_eq!(
            cursor_entry(&launcher),
            Some((root.join("node.exe"), root.join("index.js")))
        );
    }

    #[test]
    fn a_release_without_its_node_is_not_run() {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-agent-cursor-partial-{}",
            std::process::id()
        ));
        let dir = root.join("versions").join("2026.12.04-3564be9");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.js"), b"").unwrap();
        assert_eq!(cursor_entry(&root.join("cursor-agent.cmd")), None);
    }

    #[test]
    fn only_the_cursor_launcher_is_redirected() {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-agent-cursor-redirect-{}",
            std::process::id()
        ));
        let rel = release(&root, "2026.12.04-3564be9");
        let other = root.join("codex.cmd");
        assert_eq!(redirect(other.as_os_str()), None);
        assert_eq!(redirect(OsStr::new("git")), None);
        let found = redirect(root.join("Cursor-Agent.CMD").as_os_str());
        if cfg!(windows) {
            let found = found.expect("redirected");
            assert_eq!(found.program, rel.join("node.exe"));
            assert_eq!(found.args, [rel.join("index.js").into_os_string()]);
            assert!(found
                .env
                .contains(&("CURSOR_INVOKED_AS".into(), "cursor-agent.cmd".into())));
        } else {
            assert_eq!(found, None, "Unix has no such launcher");
        }
    }

    /// Once installed, `proc::command` starts the launcher
    /// as its node: the path every chat, probe and sign-in spawn takes.
    #[cfg(windows)]
    #[test]
    fn a_spawn_of_the_launcher_starts_its_node() {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-agent-cursor-command-{}",
            std::process::id()
        ));
        let rel = release(&root, "2026.12.04-3564be9");
        install();
        let mut cmd = chimaera_core::proc::command(root.join("cursor-agent.cmd"));
        cmd.arg("--version");
        assert_eq!(cmd.get_program(), rel.join("node.exe").as_os_str());
        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(
            args,
            [rel.join("index.js").as_os_str(), OsStr::new("--version")]
        );
    }
}
