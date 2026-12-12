//! Path forms shared by the daemon, its clients and its executables lookup.
//!
//! The daemon↔UI wire carries one path form on every platform: forward
//! slashes, and on Windows a drive path without the `\\?\` verbatim prefix
//! (`C:/Users/me/proj`). Windows accepts forward slashes on the way back in,
//! so the UI never has to know about backslashes. Unix paths pass through
//! unchanged (a backslash is an ordinary filename byte there).

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

/// The wire form of `path` (see the module docs).
pub fn wire_path(path: &Path) -> String {
    #[cfg(windows)]
    {
        wire_path_windows(&path.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().into_owned()
    }
}

/// The Windows half of [`wire_path`] over a string, so its rules are testable
/// on any host: strips the verbatim prefix of a drive or UNC path
/// (`\\?\C:\x` → `C:/x`, `\\?\UNC\srv\share` → `//srv/share`), turns every
/// `\` into `/`, and upper-cases a drive letter.
///
/// Any other verbatim path (`\\?\Volume{…}\x`, `\\?\GLOBALROOT\…`) is
/// returned unchanged: it has no drive or share to stand on without the
/// prefix, and stripping it would leave a relative-looking `Volume{…}/x`.
pub fn wire_path_windows(raw: &str) -> String {
    let rest = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(local) = raw.strip_prefix(r"\\?\") {
        let b = local.as_bytes();
        let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
        if !drive {
            return raw.to_string();
        }
        local.to_string()
    } else {
        raw.to_string()
    };
    let mut out = rest.replace('\\', "/");
    // One spelling per drive: `c:/x` and `C:/x` are the same folder, and the
    // UI compares paths as strings.
    if out.as_bytes().get(1) == Some(&b':') && out.as_bytes()[0].is_ascii_lowercase() {
        out[..1].make_ascii_uppercase();
    }
    out
}

/// `std::fs::canonicalize` without the Windows verbatim prefix, so a
/// canonical path compares equal (`starts_with`) to one git, a shell or the
/// user wrote. Identical to `std::fs::canonicalize` on Unix.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    dunce::canonicalize(path)
}

/// The user's home directory. Unix: `$HOME` when set and non-empty (what
/// the user's shells and agents see), else the passwd entry. Windows: the
/// profile folder as the shell reports it (the `Profile` known folder, which
/// `%USERPROFILE%` normally names; setting that variable does not move it);
/// `HOME` is not a Windows convention and is usually unset.
#[allow(
    clippy::disallowed_methods,
    reason = "the one place dirs::home_dir is called; everything else goes through here"
)]
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::home_dir)
    }
    #[cfg(not(unix))]
    {
        dirs::home_dir()
    }
}

/// Whether `raw` names the home folder the way [`expand_tilde`] expands it:
/// `~`, or `~/…` (and on Windows `~\…`). Not `~user`.
pub fn is_tilde(raw: &str) -> bool {
    raw == "~" || raw.starts_with("~/") || (cfg!(windows) && raw.starts_with("~\\"))
}

/// Expand a leading `~` or `~/` (and on Windows `~\`) against `home`.
/// Anything else, including `~user`, is returned unchanged.
pub fn expand_tilde_with(raw: &str, home: Option<&Path>) -> PathBuf {
    match home {
        Some(home) if raw == "~" => home.to_path_buf(),
        Some(home) if is_tilde(raw) => home.join(&raw[2..]),
        _ => PathBuf::from(raw),
    }
}

/// [`expand_tilde_with`] against [`home_dir`].
pub fn expand_tilde(raw: &str) -> PathBuf {
    expand_tilde_with(raw, home_dir().as_deref())
}

/// Whether `path` is a file this platform would run as a program. Unix: a
/// regular file with an execute bit. Windows: a regular file whose extension
/// is in `PATHEXT` (`.exe`, `.cmd`, `.bat`, `.com` when unset).
pub fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
            executable_extensions()
                .iter()
                .any(|e| e.eq_ignore_ascii_case(ext))
        })
    }
}

/// The executable extensions, without dots, from `PATHEXT`. Empty on Unix,
/// where a program name is used as written.
pub fn executable_extensions() -> Vec<String> {
    if cfg!(unix) {
        return Vec::new();
    }
    let raw = std::env::var("PATHEXT").unwrap_or_default();
    parse_pathext(&raw)
}

/// Pure core of [`executable_extensions`]: `.EXE;.CMD` → `["EXE", "CMD"]`,
/// with Windows' own default when the variable is empty.
pub fn parse_pathext(raw: &str) -> Vec<String> {
    let list: Vec<String> = raw
        .split(';')
        .map(|e| e.trim().trim_start_matches('.').to_string())
        .filter(|e| !e.is_empty())
        .collect();
    if list.is_empty() {
        ["COM", "EXE", "BAT", "CMD"].map(String::from).to_vec()
    } else {
        list
    }
}

/// Find `name` on a `PATH`-style list (the process's own `PATH` when
/// `path_var` is `None`). A name with a directory part is checked as given.
/// On Windows a name is also tried with each `PATHEXT` extension unless it
/// already ends in one, the way `cmd.exe` resolves it: `python3.12` finds
/// `python3.12.exe`.
pub fn find_on_path(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return candidates(direct).into_iter().find(|p| is_executable(p));
    }
    let owned;
    let path_var = match path_var {
        Some(p) => p,
        None => {
            owned = std::env::var_os("PATH")?;
            owned.as_os_str()
        }
    };
    std::env::split_paths(path_var)
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| candidates(&dir.join(name)))
        .find(|p| is_executable(p))
}

fn candidates(path: &Path) -> Vec<PathBuf> {
    candidates_with(path, &executable_extensions())
}

/// Pure core of [`candidates`]: `path` itself, then `path` + each of `exts`
/// unless its extension is already one of them. A dot in a name is not an
/// extension that runs (`python3.12`, `node.v20`), so only a `PATHEXT`
/// extension stops the search.
fn candidates_with(path: &Path, exts: &[String]) -> Vec<PathBuf> {
    let mut out = vec![path.to_path_buf()];
    let runnable = path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| exts.iter().any(|e| e.eq_ignore_ascii_case(ext)));
    if !runnable {
        for ext in exts {
            let mut with = path.as_os_str().to_owned();
            with.push(".");
            // PATHEXT spells extensions upper-case; the file on disk (and
            // the path shown to the user) is almost always lower-case.
            with.push(ext.to_ascii_lowercase());
            out.push(PathBuf::from(with));
        }
    }
    out
}

/// UNC servers a path may name without a base standing on them: this
/// machine (loopback SMB). Not WSL's `wsl$` / `wsl.localhost`: a lookup there
/// can boot a stopped distro, a VM, so it needs a base on that server too.
#[cfg(windows)]
const LOCAL_UNC_SERVERS: [&str; 2] = ["localhost", "127.0.0.1"];

/// Share names that are no folder on any server: `\\srv\pipe\x` opens a
/// named pipe and `\\srv\mailslot\x` a mailslot (on this machine too, through
/// the loopback), and `IPC$` is the pipe share's own name. Compared without
/// case.
#[cfg(windows)]
const DEVICE_SHARES: [&str; 3] = ["pipe", "mailslot", "ipc$"];

/// WSL's file server's two names, lower-case; both reach the same distros.
#[cfg(windows)]
const WSL_SERVERS: [&str; 2] = ["wsl$", "wsl.localhost"];

/// A Windows path's root, as far as [`may_touch`] cares.
#[cfg(windows)]
#[derive(PartialEq)]
enum WindowsRoot {
    /// A drive (`C:\`, `\\?\C:\`), or no prefix at all (relative, `\x`).
    Local,
    /// A UNC share's server, lower-cased (`\\srv\share`, `\\?\UNC\srv\share`).
    /// WSL's server is one under both its names and each distro (its share)
    /// a server of its own, `wsl$\ubuntu`: a lookup in one distro can boot
    /// it, so a base in another does not let it.
    Unc(String),
    /// A device namespace (`\\.\pipe\x`), another verbatim path
    /// (`\\?\GLOBALROOT\…`, `\\?\Volume{…}\`), or an NT path (`\??\UNC\…`).
    Device,
}

#[cfg(windows)]
fn windows_root(path: &Path) -> WindowsRoot {
    use std::path::{Component, Prefix};
    // `\??\…` has no prefix to std, yet Windows (and std's own long-path
    // handling) hands it to the kernel as an NT path: `\??\UNC\srv\s` is a
    // share. No file or folder name holds a `?`, so nothing real is lost.
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.len() >= 4
        && matches!(bytes[0], b'\\' | b'/')
        && &bytes[1..3] == b"??"
        && matches!(bytes[3], b'\\' | b'/')
    {
        return WindowsRoot::Device;
    }
    match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => WindowsRoot::Local,
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                let server = server.to_string_lossy().to_ascii_lowercase();
                // Win32 drops trailing dots and spaces from a path's last
                // part, so `\\srv\pipe.` is the pipe share.
                let share = share.to_string_lossy().to_ascii_lowercase();
                let share = share.trim_end_matches(['.', ' ']);
                // `//./x` and `//?/x` written with forward slashes parse as
                // UNC, yet Windows reads them as device paths.
                if server == "." || server == "?" || DEVICE_SHARES.contains(&share) {
                    WindowsRoot::Device
                } else if WSL_SERVERS.contains(&server.as_str()) {
                    WindowsRoot::Unc(format!(r"wsl$\{share}"))
                } else {
                    WindowsRoot::Unc(server)
                }
            }
            Prefix::DeviceNS(_) | Prefix::Verbatim(_) => WindowsRoot::Device,
        },
        // Two leading separators that std does not read as a share
        // (`\\\srv\s`) are still a UNC path to Windows: never local.
        _ if bytes.len() >= 2 && bytes[..2].iter().all(|b| matches!(b, b'\\' | b'/')) => {
            WindowsRoot::Device
        }
        _ => WindowsRoot::Local,
    }
}

/// Whether `path`, as written, names somewhere a lookup (a stat, a
/// canonicalize, an open) may go: this machine, or a server the caller
/// already stands on. On Windows a lookup is not always a local look: a UNC
/// path makes Windows connect and sign in to the server it names (SMB with
/// the user's NTLM credentials, or WebDAV for `\\host@80\…`), a path on
/// WSL's server (`\\wsl$`, `\\wsl.localhost`) can start a distro, and a
/// device path or a `pipe` / `mailslot` / `IPC$` share opens a pipe or a
/// device. So a path taken from text a document, a terminal or an agent
/// wrote may be looked up only when it is a drive path (or relative), a
/// folder share on this machine (`localhost`, `127.0.0.1`, this computer's
/// name), or a UNC path on a server one of `bases` stands on (the folders the
/// request is about: a workspace that really lives on `\\fs\proj` or
/// `\\wsl.localhost\Ubuntu\…` keeps working). Never a device path.
///
/// A check on the text alone: it reads no link. A local path whose folder
/// is a symbolic link or junction to a share (`docs -> \\srv\s` in a cloned
/// repository) passes, and a lookup that follows the link signs in to that
/// server. A caller that walks a tree it does not trust, rather than one
/// path a user or agent named, has to look at the links on the way itself
/// (open with `FILE_FLAG_OPEN_REPARSE_POINT`, or `symlink_metadata` each
/// part) before it follows one.
#[cfg(windows)]
pub fn may_touch(path: &Path, bases: &[PathBuf]) -> bool {
    match windows_root(path) {
        WindowsRoot::Local => true,
        WindowsRoot::Device => false,
        WindowsRoot::Unc(server) => {
            LOCAL_UNC_SERVERS.contains(&server.as_str())
                || std::env::var("COMPUTERNAME").is_ok_and(|me| me.eq_ignore_ascii_case(&server))
                || bases
                    .iter()
                    .any(|base| windows_root(base) == WindowsRoot::Unc(server.clone()))
        }
    }
}

/// Always true off Windows: a path names nothing remote by itself there (an
/// NFS or SMB mount is already this machine's to look at).
#[cfg(not(windows))]
pub fn may_touch(_path: &Path, _bases: &[PathBuf]) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn may(path: &str, bases: &[&str]) -> bool {
        let bases: Vec<PathBuf> = bases.iter().map(PathBuf::from).collect();
        may_touch(Path::new(path), &bases)
    }

    /// Another machine's share, in every spelling Windows signs in to, is
    /// touched only when a base stands on that very server.
    #[cfg(windows)]
    #[test]
    fn another_machines_share_is_touched_only_from_a_base_on_it() {
        for path in [
            r"\\evil.example\s\x",
            "//evil.example/s/x",
            r"/\evil.example\s\x",
            r"\\evil.example@80\s\x",
            r"\\evil.example@SSL@443\DavWWWRoot\x",
            r"\\?\UNC\evil.example\s\x",
            r"\??\UNC\evil.example\s\x",
            "/??/UNC/evil.example/s/x",
            r"\\.\UNC\evil.example\s\x",
            r"\\\evil.example\s\x",
        ] {
            assert!(!may(path, &["C:/w", "//fs.example/proj"]), "{path}");
        }
        assert!(may(r"\\FS.example\other\x", &["//fs.example/proj"]));
        assert!(may(r"\\?\UNC\fs.example\proj\x", &[r"\\fs.example\proj"]));
        assert!(!may(r"\\fs.example@80\proj\x", &["//fs.example/proj"]));
        assert!(may("C:/w/x", &[]));
        assert!(may("x/y", &[]));
        assert!(may(r"\\localhost\C$\x", &[]));
    }

    /// WSL's file server needs a base on it: a lookup can boot a stopped
    /// distro. A workspace inside WSL still reaches its own files.
    #[cfg(windows)]
    #[test]
    fn a_wsl_share_is_touched_only_from_a_base_on_it() {
        for path in [
            r"\\wsl.localhost\Ubuntu\home\me\x",
            r"\\wsl$\Ubuntu\home\me\x",
            "//WSL.localhost/Ubuntu/x",
            r"\\?\UNC\wsl$\Ubuntu\x",
        ] {
            assert!(!may(path, &["C:/w"]), "{path}");
        }
        assert!(may(
            r"\\wsl.localhost\Ubuntu\home\me\x",
            &["//wsl.localhost/Ubuntu/home/me"]
        ));
        // Either name of the server reaches the base's distro, in any case.
        assert!(may(
            r"\\wsl$\Ubuntu\home\me\x",
            &["//wsl.localhost/Ubuntu/home/me"]
        ));
        assert!(may(r"\\WSL.LOCALHOST\ubuntu\x", &[r"\\wsl$\Ubuntu\w"]));
        assert!(may(
            r"\\?\UNC\wsl$\Ubuntu\x",
            &[r"\\wsl.localhost\Ubuntu\w"]
        ));
        // Another distro is not the base's: looking in it could boot it.
        assert!(!may(r"\\wsl$\Debian\x", &[r"\\wsl$\Ubuntu\w"]));
        assert!(!may(r"\\wsl.localhost\Debian\x", &[r"\\wsl$\Ubuntu\w"]));
    }

    /// A pipe, mailslot or IPC share is a device on any server, this
    /// machine's own and a base's included.
    #[cfg(windows)]
    #[test]
    fn a_pipe_share_is_never_touched() {
        let me = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".into());
        for path in [
            r"\\localhost\pipe\chimaera".to_string(),
            r"\\127.0.0.1\PIPE\x".to_string(),
            format!(r"\\{me}\pipe\x"),
            "//localhost/pipe/x".to_string(),
            r"\\?\UNC\localhost\pipe\x".to_string(),
            r"\\localhost\pipe.".to_string(),
            r"\\localhost\mailslot\x".to_string(),
            r"\\localhost\IPC$\x".to_string(),
            r"\\fs.example\pipe\x".to_string(),
        ] {
            assert!(!may(&path, &["//fs.example/proj"]), "{path}");
        }
        // A folder share whose name only starts like one is a folder.
        assert!(may(r"\\localhost\pipeline\x", &[]));
    }

    /// A device or NT path is never looked up, whatever the bases; a drive
    /// path stays a drive path behind its verbatim prefix.
    #[cfg(windows)]
    #[test]
    fn a_device_path_is_never_touched() {
        for path in [
            r"\\.\pipe\chimaera",
            "//./pipe/chimaera",
            r"\\.\PhysicalDrive0",
            r"\\?\GLOBALROOT\Device\HarddiskVolume3\x",
            r"\\?\Volume{0b1c2d3e-0000-0000-0000-100000000000}\x",
            "//?/C:/x",
        ] {
            assert!(!may(path, &["C:/w"]), "{path}");
        }
        assert!(!may(r"\\.\pipe\x\y", &[r"\\.\pipe\x"]));
        assert!(may(r"C:\Users\me\x.rs", &[]));
        assert!(may(r"\\?\C:\Users\me\x.rs", &[]));
    }

    #[cfg(not(windows))]
    #[test]
    fn off_windows_every_path_may_be_touched() {
        assert!(may("//evil.example/s/x", &[]));
        assert!(may(r"\\evil.example\s\x", &[]));
    }

    #[test]
    fn windows_wire_form() {
        assert_eq!(wire_path_windows(r"C:\Users\me\proj"), "C:/Users/me/proj");
        assert_eq!(wire_path_windows(r"\\?\C:\Users\me"), "C:/Users/me");
        assert_eq!(wire_path_windows(r"\\?\UNC\srv\share\x"), "//srv/share/x");
        assert_eq!(wire_path_windows(r"\\srv\share"), "//srv/share");
        assert_eq!(wire_path_windows("C:/already/fine"), "C:/already/fine");
        assert_eq!(wire_path_windows(r"c:\lower"), "C:/lower");
        assert_eq!(wire_path_windows(r"\\?\c:\lower"), "C:/lower");
    }

    #[test]
    fn other_verbatim_paths_keep_their_prefix() {
        for raw in [
            r"\\?\Volume{0b1c2d3e-0000-0000-0000-100000000000}\x\y",
            r"\\?\GLOBALROOT\Device\HarddiskVolume3\x",
            r"\\?\pipe\name",
            r"\\?\C",
            r"\\?\C:",
            r"\\?\CC:\x",
        ] {
            assert_eq!(wire_path_windows(raw), raw);
        }
    }

    #[test]
    fn pathext_is_tried_after_a_dot_that_is_not_one() {
        let exts = parse_pathext(".COM;.EXE;.BAT;.CMD");
        let names = |p: &str| -> Vec<String> {
            candidates_with(Path::new(p), &exts)
                .into_iter()
                .map(|c| c.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            names("python3.12"),
            [
                "python3.12",
                "python3.12.com",
                "python3.12.exe",
                "python3.12.bat",
                "python3.12.cmd"
            ]
        );
        assert_eq!(names("tool")[2], "tool.exe");
        // Already a program name: used as written, never `x.exe.exe`.
        assert_eq!(names("node.EXE"), ["node.EXE"]);
        assert_eq!(names("run.cmd"), ["run.cmd"]);
        // Unix: no PATHEXT, the name as written.
        assert_eq!(
            candidates_with(Path::new("python3.12"), &[]),
            [PathBuf::from("python3.12")]
        );
    }

    #[cfg(windows)]
    #[test]
    fn finds_a_dotted_name_with_its_pathext_extension() {
        let dir =
            crate::test_support::temp_path(format!("chimaera-core-pathext-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("python3.12.exe"), b"").expect("file");
        let found = find_on_path("python3.12", Some(dir.as_os_str())).expect("python3.12.exe");
        assert_eq!(found, dir.join("python3.12.exe"));
    }

    #[test]
    fn tilde_expansion() {
        let home = Path::new("/h");
        assert_eq!(expand_tilde_with("~", Some(home)), PathBuf::from("/h"));
        assert_eq!(
            expand_tilde_with("~/a/b", Some(home)),
            PathBuf::from("/h/a/b")
        );
        assert_eq!(
            expand_tilde_with("~bob/a", Some(home)),
            PathBuf::from("~bob/a")
        );
        assert_eq!(expand_tilde_with("/abs", Some(home)), PathBuf::from("/abs"));
        assert_eq!(expand_tilde_with("~/x", None), PathBuf::from("~/x"));
        assert!(is_tilde("~") && is_tilde("~/a"));
        assert!(!is_tilde("~bob/a") && !is_tilde("a/~") && !is_tilde(""));
        assert_eq!(is_tilde(r"~\a"), cfg!(windows));
        assert_eq!(
            expand_tilde_with(r"~\a", Some(home)) == home.join("a"),
            cfg!(windows)
        );
    }

    #[test]
    fn pathext_parsing() {
        assert_eq!(parse_pathext(".EXE;.CMD;"), vec!["EXE", "CMD"]);
        assert_eq!(parse_pathext(""), vec!["COM", "EXE", "BAT", "CMD"]);
    }

    #[cfg(unix)]
    #[test]
    fn finds_sh_on_path() {
        let found = find_on_path("sh", Some(OsStr::new("/nonexistent:/bin"))).expect("sh");
        assert_eq!(found, PathBuf::from("/bin/sh"));
        assert!(find_on_path("definitely-not-a-program", Some(OsStr::new("/bin"))).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn finds_cmd_on_path() {
        let found = find_on_path("cmd", None).expect("cmd.exe on PATH");
        assert!(found
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with("cmd.exe"));
    }
}
