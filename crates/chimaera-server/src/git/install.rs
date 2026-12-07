//! How to get git on the daemon's host: the advice the Git panel shows when
//! no usable git is found (`GitBinary::json`'s `install` block), and the
//! words the Claude Code row uses on Windows (`git_bash::catalog_notice`).
//!
//! Chimaera works without git (the panel says so and the rest of the
//! workbench runs), so this only says how to install one; it never installs.
//! A git the user already has always wins: this is consulted only when the
//! resolver found none that runs, or one that is too old.
//!
//! - Windows: winget's Git for Windows package, and git-scm.com.
//! - macOS: `/usr/bin/git` is a stub until Apple's Command Line Tools are
//!   installed, and running the stub can open Apple's install dialog on the
//!   user's screen. The resolver asks `xcode-select -p` first
//!   ([`developer_dir_has_git`]) and never runs the stub without them; the
//!   advice is `xcode-select --install`.
//! - Linux: the distribution's package manager, picked from
//!   `/etc/os-release` ([`linux_command`]); a host with environment modules
//!   (a cluster) leads with `module load git`.

use std::path::Path;

use serde_json::json;

/// winget's id for Git for Windows; `-e` makes it the exact package.
pub(crate) const WINDOWS_COMMAND: &str = "winget install --id Git.Git -e";
pub(crate) const WINDOWS_URL: &str = "https://git-scm.com/downloads/win";
const MACOS_COMMAND: &str = "xcode-select --install";
const MACOS_URL: &str = "https://git-scm.com/downloads/mac";
const LINUX_URL: &str = "https://git-scm.com/downloads/linux";

/// The macOS stub every Mac has; the real git appears behind it once the
/// Command Line Tools (or Xcode) are installed.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) const MACOS_STUB: &str = "/usr/bin/git";

/// The `install` block for the daemon's host. `clt_missing`: macOS's stub
/// was found without the Command Line Tools behind it. Blocking (a small
/// read of `/etc/os-release` on Linux).
pub(super) fn advice(clt_missing: bool) -> serde_json::Value {
    let host = host();
    let (command, url) = match host {
        "windows" => (Some(WINDOWS_COMMAND.to_string()), WINDOWS_URL),
        "macos" => (Some(MACOS_COMMAND.to_string()), MACOS_URL),
        _ => (
            std::fs::read_to_string("/etc/os-release")
                .ok()
                .and_then(|text| linux_command(&text))
                .map(str::to_string),
            LINUX_URL,
        ),
    };
    json!({
        "host": host,
        "command": command,
        "url": url,
        "clt_missing": clt_missing,
        // Lmod and Environment Modules both set one of these in the shells
        // they manage; the daemon inherits it from the shell that started it.
        "modules": std::env::var_os("MODULESHOME").is_some()
            || std::env::var_os("LMOD_CMD").is_some(),
    })
}

fn host() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// The install command for the distribution `/etc/os-release` describes,
/// matched on `ID`, then on each `ID_LIKE` word. `None` when none is known.
fn linux_command(os_release: &str) -> Option<&'static str> {
    let field = |key: &str| {
        os_release.lines().find_map(|line| {
            let value = line.strip_prefix(key)?.strip_prefix('=')?;
            Some(
                value
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_ascii_lowercase(),
            )
        })
    };
    let id = field("ID").unwrap_or_default();
    let like = field("ID_LIKE").unwrap_or_default();
    std::iter::once(id.as_str())
        .chain(like.split_whitespace())
        .find_map(|word| match word {
            "debian" | "ubuntu" | "linuxmint" | "pop" => Some("sudo apt install git"),
            "fedora" | "rhel" | "centos" | "rocky" | "almalinux" | "amzn" => {
                Some("sudo dnf install git")
            }
            "arch" | "manjaro" | "endeavouros" => Some("sudo pacman -S git"),
            "opensuse" | "suse" | "sles" | "opensuse-leap" | "opensuse-tumbleweed" => {
                Some("sudo zypper install git")
            }
            "alpine" => Some("sudo apk add git"),
            "nixos" => Some("nix-env -iA nixos.git"),
            _ => None,
        })
}

/// Whether `xcode-select -p`'s answer names a developer folder that holds a
/// real git (`<dir>/usr/bin/git`: the Command Line Tools' or Xcode's).
/// `answer` is its trimmed stdout when it succeeded, `None` when it failed
/// (no developer folder: the Command Line Tools are not installed).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn developer_dir_has_git(answer: Option<&str>, exists: impl Fn(&Path) -> bool) -> bool {
    answer
        .filter(|dir| dir.starts_with('/'))
        .is_some_and(|dir| exists(&Path::new(dir).join("usr/bin/git")))
}

/// What stands behind macOS's git stub.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StubTools {
    /// A developer folder with a git: the stub runs it.
    Present,
    /// `xcode-select -p` answered, and names no folder with a git.
    Missing,
    /// It gave no answer in time, and no usual folder has a git. Not
    /// "missing": a busy Mac is not one without the tools. The stub is still
    /// not run, since it might open Apple's dialog.
    Unknown,
}

/// Where the Command Line Tools and Xcode put their developer folder.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const USUAL_DEVELOPER_DIRS: [&str; 2] = [
    "/Library/Developer/CommandLineTools",
    "/Applications/Xcode.app/Contents/Developer",
];

/// [`StubTools`] from `xcode-select -p`'s answer: `Some(answer)` when it
/// ran in time ([`developer_dir_has_git`]'s `answer`), `None` when it timed
/// out or could not run, in which case the usual folders are looked in.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn stub_tools(
    answer: Option<Option<&str>>,
    exists: impl Fn(&Path) -> bool,
) -> StubTools {
    match answer {
        Some(answer) if developer_dir_has_git(answer, &exists) => StubTools::Present,
        Some(_) => StubTools::Missing,
        None if USUAL_DEVELOPER_DIRS
            .iter()
            .any(|dir| developer_dir_has_git(Some(dir), &exists)) =>
        {
            StubTools::Present
        }
        None => StubTools::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_xcode_select_is_unknown_never_missing() {
        let clt = "/Library/Developer/CommandLineTools";
        let has = |p: &Path| p == Path::new(clt).join("usr/bin/git");
        assert_eq!(stub_tools(Some(Some(clt)), has), StubTools::Present);
        assert_eq!(stub_tools(Some(None), has), StubTools::Missing);
        // No answer in time: the usual folder still shows the tools.
        assert_eq!(stub_tools(None, has), StubTools::Present);
        assert_eq!(stub_tools(None, |_| false), StubTools::Unknown);
    }

    #[test]
    fn each_distribution_gets_its_package_manager() {
        let cmd = |text: &str| linux_command(text);
        assert_eq!(
            cmd("ID=ubuntu\nID_LIKE=debian\n"),
            Some("sudo apt install git")
        );
        assert_eq!(
            cmd("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n"),
            Some("sudo dnf install git")
        );
        assert_eq!(cmd("ID=arch\n"), Some("sudo pacman -S git"));
        assert_eq!(
            cmd("ID=opensuse-tumbleweed\nID_LIKE=\"opensuse suse\"\n"),
            Some("sudo zypper install git")
        );
        assert_eq!(cmd("ID=alpine\n"), Some("sudo apk add git"));
        // An unknown ID falls back to its ID_LIKE family.
        assert_eq!(
            cmd("ID=mydistro\nID_LIKE=ubuntu debian\n"),
            Some("sudo apt install git")
        );
        // `VERSION_ID` must not be read as `ID`.
        assert_eq!(
            cmd("VERSION_ID=22.04\nID=ubuntu\n"),
            Some("sudo apt install git")
        );
        assert_eq!(cmd("ID=gentoo\n"), None);
        assert_eq!(cmd(""), None);
    }

    #[test]
    fn the_macos_stub_counts_only_with_a_developer_folder_behind_it() {
        let clt = "/Library/Developer/CommandLineTools";
        let has = |p: &Path| p == Path::new("/Library/Developer/CommandLineTools/usr/bin/git");
        assert!(developer_dir_has_git(Some(clt), has));
        // `xcode-select -p` failed: no Command Line Tools.
        assert!(!developer_dir_has_git(None, has));
        // A folder named but without git in it (a removed install).
        assert!(!developer_dir_has_git(Some(clt), |_| false));
        assert!(!developer_dir_has_git(Some("not a path"), has));
    }

    #[test]
    fn the_advice_names_this_host() {
        let advice = advice(false);
        assert_eq!(advice["host"], host());
        if cfg!(windows) {
            assert_eq!(advice["command"], WINDOWS_COMMAND);
            assert_eq!(advice["url"], WINDOWS_URL);
        }
        assert_eq!(advice["clt_missing"], false);
    }
}
