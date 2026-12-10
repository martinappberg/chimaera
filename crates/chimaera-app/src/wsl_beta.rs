//! The landing for someone who updates from the WSL2 beta of the Windows app.
//!
//! Up to v0.80.1 the Windows app ran the Linux daemon inside a WSL2 distro:
//! workspaces, history and agent sign-ins live in that distro's
//! `~/.chimaera` and `~/.claude`/`~/.codex`, out of the native daemon's
//! reach. The beta left one Windows-side record of where it ran:
//! `wsl.json` in the app's data dir (`%USERPROFILE%\.chimaera`), written on
//! every successful start with the distro and the pinned user. That file is
//! the trace; `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` says
//! whether the distro is still registered. Both are plain reads: nothing
//! here runs `wsl.exe` until the user clicks "Stop", because a bare
//! `wsl.exe` can boot the utility VM, and with WSL gone it can block on an
//! interactive install prompt.
//!
//! What carries over needs no code: `hosts.json` and the window registry
//! were always Windows-side, so remote machines stay listed. Nothing is
//! read out of the distro (that would need the VM running, and its records
//! name Linux paths and agent sessions a Windows agent cannot resume).
//!
//! The notice shows until dismissed; the dismissal is `wsl-beta.json` next
//! to the trace, which itself is never modified (a downgrade to the beta
//! still finds its distro).
//!
//! **Removal.** This is a one-time landing, not a feature. Delete it (this
//! module, the three `wsl_beta_*` commands in `shell/commands.rs`,
//! `command_manifest.rs` and `permissions/`, the `native.ts` wrappers and
//! the Home notice) in the release after the one that retires the WSL2
//! client. An update from the beta after that lands on the native app with
//! no notice, which loses nothing: the distro is untouched.

use std::path::Path;
use std::sync::Mutex;
#[cfg(windows)]
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// What the Home notice needs to know. Absent (`None` from [`status`])
/// means there is nothing to say: no trace, or already dismissed.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct WslBetaStatus {
    /// The distro the beta's daemon lived in, when `wsl.json` named one.
    distro: Option<String>,
    /// That distro is still registered with WSL: the stop action is offered
    /// and the copy says where the old data is.
    registered: bool,
}

/// How a stop ended when it did not fail.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum StopOutcome {
    Stopped,
    NotRunning,
}

/// The beta's own record (`wsl.json`), read tolerantly: an unknown shape
/// still counts as a trace.
#[derive(Deserialize, Default)]
struct BetaRecord {
    #[serde(default)]
    distro: Option<String>,
    #[serde(default)]
    user: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Dismissal {
    dismissed_at: u64,
}

const TRACE_FILE: &str = "wsl.json";
const DISMISS_FILE: &str = "wsl-beta.json";
/// `wsl.json` is a few dozen bytes; anything larger is not the beta's.
const MAX_RECORD_BYTES: u64 = 16 * 1024;

/// Detected once per process: the answer cannot change under a running
/// app except through [`dismiss`].
static STATUS: Mutex<Option<Option<WslBetaStatus>>> = Mutex::new(None);

fn lock_status() -> std::sync::MutexGuard<'static, Option<Option<WslBetaStatus>>> {
    STATUS.lock().unwrap_or_else(|p| p.into_inner())
}

/// The notice's facts, or `None` when there is nothing to say. Blocking
/// (two small file reads and a registry read): call off the reactor.
pub fn status() -> Option<WslBetaStatus> {
    lock_status()
        .get_or_insert_with(|| {
            if !cfg!(windows) {
                return None;
            }
            detect_in(&chimaera_core::data_dir(), registry::distro_registered)
        })
        .clone()
}

/// Remember that the notice was read. Blocking; call off the reactor.
pub fn dismiss() -> Result<(), String> {
    let record = Dismissal {
        dismissed_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    };
    let bytes = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
    chimaera_core::atomic_write_private(&chimaera_core::data_dir().join(DISMISS_FILE), &bytes)
        .map_err(|e| format!("could not save that the notice was read: {e}"))?;
    *lock_status() = Some(None);
    Ok(())
}

/// The trace in `dir`, unless dismissed. `registered` answers whether a
/// distro of that name is registered with WSL.
fn detect_in(dir: &Path, registered: impl Fn(&str) -> bool) -> Option<WslBetaStatus> {
    if dir.join(DISMISS_FILE).exists() {
        return None;
    }
    let record = read_record(dir)?;
    let distro = record.distro.filter(|d| !d.trim().is_empty());
    let registered = distro.as_deref().is_some_and(registered);
    Some(WslBetaStatus { distro, registered })
}

/// `wsl.json`, if present: its fields when they parse, defaults when not.
fn read_record(dir: &Path) -> Option<BetaRecord> {
    let path = dir.join(TRACE_FILE);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_RECORD_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    Some(serde_json::from_str(&text).unwrap_or_default())
}

/// wsl.exe speaks UTF-16LE unless `WSL_UTF8=1`, which older WSL ignores:
/// sniff for NULs so parsing never sees interleaved zero bytes.
#[cfg_attr(not(windows), allow(dead_code))]
fn decode_wsl_output(bytes: &[u8]) -> String {
    if bytes.iter().take(64).any(|&b| b == 0) {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// Whether `wsl --list --running --quiet` output names `distro`. Distro
/// names are case-insensitive in WSL; a BOM or `\r` is not part of a name.
#[cfg_attr(not(windows), allow(dead_code))]
fn lists_distro(output: &str, distro: &str) -> bool {
    output
        .lines()
        .map(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
        .any(|l| l.eq_ignore_ascii_case(distro))
}

/// Runs inside the distro as POSIX sh: TERM the beta's daemon (the pid in
/// its manifest, only while that pid is still a `chimaera`), then wait up to
/// ~15 s in one invocation, never KILL. Exit 0 = stopped, 3 = still alive,
/// 4 = nothing of ours was running.
#[cfg_attr(not(windows), allow(dead_code))]
const STOP_SCRIPT: &str = r#"m="$HOME/.chimaera/manifest.json"
[ -r "$m" ] || exit 4
pid=$(sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$m" | head -n 1)
[ -n "$pid" ] || exit 4
kill -0 "$pid" 2>/dev/null || exit 4
case "$(cat "/proc/$pid/comm" 2>/dev/null)" in chimaera*) ;; *) exit 4 ;; esac
kill -TERM "$pid" 2>/dev/null || exit 4
i=0
while kill -0 "$pid" 2>/dev/null; do
  i=$((i+1)); [ "$i" -ge 150 ] && exit 3; sleep 0.1
done
exit 0"#;

/// The stop script's exit code as the user's answer.
#[cfg_attr(not(windows), allow(dead_code))]
fn stop_result(code: Option<i32>, distro: &str, stderr: &str) -> Result<StopOutcome, String> {
    match code {
        Some(0) => Ok(StopOutcome::Stopped),
        Some(4) => Ok(StopOutcome::NotRunning),
        Some(3) => Err(format!(
            "The old chimaera in {distro} is still running 15 seconds after it was asked to \
             stop. Try again in a moment, or end it with: wsl --terminate {distro}"
        )),
        _ => {
            let why = stderr.trim();
            Err(if why.is_empty() {
                format!("Could not stop the old chimaera in {distro}.")
            } else {
                format!("Could not stop the old chimaera in {distro}: {why}")
            })
        }
    }
}

/// One stop at a time: a second click while WSL is answering waits for
/// nothing and must not start a second wsl.exe.
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Stop the beta's daemon, only on the user's click. Asks WSL which distros
/// are running first (no VM boot), and goes into the distro only when it
/// already runs. Every wsl.exe call has a hard deadline.
pub async fn stop_old_daemon() -> Result<StopOutcome, String> {
    use std::sync::atomic::Ordering;
    if STOPPING.swap(true, Ordering::AcqRel) {
        return Err("Already stopping it.".to_string());
    }
    let result = stop_inner().await;
    STOPPING.store(false, Ordering::Release);
    result
}

#[cfg(not(windows))]
async fn stop_inner() -> Result<StopOutcome, String> {
    Err("The WSL version only ran on Windows.".to_string())
}

#[cfg(windows)]
async fn stop_inner() -> Result<StopOutcome, String> {
    const LIST_TIMEOUT: Duration = Duration::from_secs(10);
    /// The in-distro wait is ~15 s; the rest is wsl.exe's own start.
    const STOP_TIMEOUT: Duration = Duration::from_secs(25);

    let dir = chimaera_core::data_dir();
    let record = tokio::task::spawn_blocking(move || read_record(&dir))
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let Some(distro) = record.distro.filter(|d| !d.trim().is_empty()) else {
        return Err("The WSL version didn't record which distro it ran in.".to_string());
    };
    let exe = {
        let distro = distro.clone();
        tokio::task::spawn_blocking(move || {
            if !registry::distro_registered(&distro) {
                return Err(format!(
                    "{distro} is no longer registered with WSL, so the old chimaera isn't \
                     running."
                ));
            }
            registry::wsl_exe().ok_or_else(|| {
                "WSL isn't installed on this PC anymore, so the old chimaera isn't running."
                    .to_string()
            })
        })
        .await
        .map_err(|e| format!("Could not check WSL: {e}"))??
    };

    let list = run_wsl(&exe, &["--list", "--running", "--quiet"], LIST_TIMEOUT).await?;
    if !lists_distro(&decode_wsl_output(&list.stdout), &distro) {
        tracing::info!("wsl beta: {distro} is not running; nothing to stop");
        return Ok(StopOutcome::NotRunning);
    }

    let mut args = vec!["-d", distro.as_str()];
    if let Some(user) = record.user.as_deref().filter(|u| !u.is_empty()) {
        args.extend(["-u", user]);
    }
    args.extend(["--exec", "/bin/sh", "-c", STOP_SCRIPT]);
    tracing::info!("wsl beta: stopping the old daemon in {distro}");
    let out = run_wsl(&exe, &args, STOP_TIMEOUT).await?;
    let result = stop_result(out.status.code(), &distro, &decode_wsl_output(&out.stderr));
    tracing::info!("wsl beta: stop in {distro} ended with {result:?}");
    result
}

/// `wsl.exe <args>` with no console, no stdin, and a deadline over the
/// whole exchange; the child is killed when the deadline drops it.
#[cfg(windows)]
async fn run_wsl(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    use std::process::Stdio;
    let mut cmd = tokio::process::Command::from(chimaera_core::proc::command(exe));
    cmd.args(args)
        .env("WSL_UTF8", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Could not run WSL ({}): {e}", exe.display()))?;
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(format!("WSL failed: {e}")),
        Err(_) => Err(format!(
            "WSL didn't answer within {} seconds; nothing was stopped.",
            timeout.as_secs()
        )),
    }
}

/// Registry reads (no wsl.exe). A debug build reads a test key instead when
/// `CHIMAERA_DEV_WSL_REGISTRY` names one under HKCU: distros as its
/// subkeys, the WSL package's `InstallLocation` under its `Msi` subkey —
/// the live check of this landing on a machine without WSL.
#[cfg(windows)]
mod registry {
    use std::path::PathBuf;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ,
    };

    const LXSS: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    /// More registered distros than anyone has; bounds the walk.
    const MAX_DISTROS: u32 = 256;

    fn dev_root() -> Option<String> {
        if !cfg!(debug_assertions) {
            return None;
        }
        std::env::var("CHIMAERA_DEV_WSL_REGISTRY")
            .ok()
            .filter(|s| !s.is_empty())
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A `REG_SZ` value of `root\sub`, if it exists and fits.
    fn string_value(root: HKEY, sub: &str, value: &str) -> Option<String> {
        let (sub, value) = (wide(sub), wide(value));
        let mut buf = [0u16; 1024];
        let mut bytes = std::mem::size_of_val(&buf) as u32;
        // SAFETY: the strings are NUL-terminated and outlive the call; `buf`
        // and `bytes` describe one writable buffer of that many bytes.
        let rc = unsafe {
            RegGetValueW(
                root,
                sub.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let units = &buf[..(bytes as usize / 2).min(buf.len())];
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..end]))
    }

    /// The subkey names of `root\sub`, at most [`MAX_DISTROS`].
    fn subkeys(root: HKEY, sub: &str) -> Vec<String> {
        let sub = wide(sub);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `sub` is NUL-terminated; `key` receives an open handle on
        // success, closed below.
        if unsafe { RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut key) } != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut names = Vec::new();
        for index in 0..MAX_DISTROS {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            // SAFETY: `name`/`len` describe one writable buffer in u16
            // units; the optional out-parameters are null.
            let rc = unsafe {
                RegEnumKeyExW(
                    key,
                    index,
                    name.as_mut_ptr(),
                    &mut len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if rc != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        // SAFETY: `key` was opened above and is closed exactly once.
        unsafe { RegCloseKey(key) };
        names
    }

    /// A distro of this name is registered for the current user.
    pub fn distro_registered(distro: &str) -> bool {
        let root = dev_root().unwrap_or_else(|| LXSS.to_string());
        subkeys(HKEY_CURRENT_USER, &root).iter().any(|guid| {
            string_value(
                HKEY_CURRENT_USER,
                &format!(r"{root}\{guid}"),
                "DistributionName",
            )
            .is_some_and(|name| name.eq_ignore_ascii_case(distro))
        })
    }

    /// The installed WSL package's own `wsl.exe` — never the System32
    /// launcher, which with WSL absent can sit on an install prompt. The
    /// beta required WSL 2.1.1+, which is always this package.
    pub fn wsl_exe() -> Option<PathBuf> {
        let location = match dev_root() {
            Some(root) => string_value(
                HKEY_CURRENT_USER,
                &format!(r"{root}\Msi"),
                "InstallLocation",
            ),
            None => string_value(
                HKEY_LOCAL_MACHINE,
                &format!(r"{LXSS}\Msi"),
                "InstallLocation",
            ),
        }?;
        let exe = PathBuf::from(location.trim()).join("wsl.exe");
        exe.is_file().then_some(exe)
    }
}

#[cfg(not(windows))]
mod registry {
    pub fn distro_registered(_distro: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = chimaera_core::test_support::temp_path(format!("chimaera-wsl-beta-{name}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn no_trace_means_nothing_to_say() {
        let d = dir("none");
        assert_eq!(detect_in(&d, |_| true), None);
    }

    #[test]
    fn the_beta_record_names_the_distro_and_the_registry_says_if_it_is_still_there() {
        let d = dir("record");
        std::fs::write(
            d.join(TRACE_FILE),
            r#"{"distro":"Ubuntu","user":"me","pending_first_setup":null}"#,
        )
        .unwrap();
        assert_eq!(
            detect_in(&d, |n| n == "Ubuntu"),
            Some(WslBetaStatus {
                distro: Some("Ubuntu".into()),
                registered: true
            })
        );
        assert_eq!(
            detect_in(&d, |_| false),
            Some(WslBetaStatus {
                distro: Some("Ubuntu".into()),
                registered: false
            })
        );
    }

    #[test]
    fn an_unreadable_record_is_still_a_trace_without_a_distro() {
        let d = dir("garbled");
        std::fs::write(d.join(TRACE_FILE), "not json").unwrap();
        assert_eq!(
            detect_in(&d, |_| true),
            Some(WslBetaStatus {
                distro: None,
                registered: false
            })
        );
        // Oversized is not the beta's.
        std::fs::write(d.join(TRACE_FILE), vec![b' '; 20_000]).unwrap();
        assert_eq!(detect_in(&d, |_| true), None);
    }

    #[test]
    fn a_dismissal_silences_the_notice_and_leaves_the_trace_alone() {
        let d = dir("dismissed");
        std::fs::write(d.join(TRACE_FILE), r#"{"distro":"Ubuntu"}"#).unwrap();
        std::fs::write(d.join(DISMISS_FILE), r#"{"dismissed_at":1}"#).unwrap();
        assert_eq!(detect_in(&d, |_| true), None);
        assert!(d.join(TRACE_FILE).exists());
    }

    #[test]
    fn wsl_output_decodes_both_encodings_and_matches_names_exactly() {
        let utf16: Vec<u8> = "\u{feff}Ubuntu\r\ndocker-desktop\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let text = decode_wsl_output(&utf16);
        assert!(lists_distro(&text, "Ubuntu"));
        assert!(
            lists_distro(&text, "ubuntu"),
            "WSL names are case-insensitive"
        );
        assert!(!lists_distro(&text, "Ubuntu-22.04"));
        let utf8 = decode_wsl_output(b"Debian\n");
        assert!(lists_distro(&utf8, "Debian"));
        assert!(!lists_distro(
            &decode_wsl_output(b"There are no running distributions.\n"),
            "Ubuntu"
        ));
    }

    #[test]
    fn stop_exit_codes_read_as_the_user_would_say_them() {
        assert_eq!(stop_result(Some(0), "Ubuntu", ""), Ok(StopOutcome::Stopped));
        assert_eq!(
            stop_result(Some(4), "Ubuntu", ""),
            Ok(StopOutcome::NotRunning)
        );
        let still = stop_result(Some(3), "Ubuntu", "").unwrap_err();
        assert!(still.contains("wsl --terminate Ubuntu"), "{still}");
        let other = stop_result(Some(1), "Ubuntu", "sh: oops\n").unwrap_err();
        assert!(other.ends_with("sh: oops"), "{other}");
        assert!(stop_result(None, "Ubuntu", "").is_err());
    }

    #[test]
    fn the_stop_script_never_kills_hard_and_checks_the_pid_is_ours() {
        assert!(!STOP_SCRIPT.contains("-KILL") && !STOP_SCRIPT.contains("kill -9"));
        assert!(STOP_SCRIPT.contains("/proc/$pid/comm"));
        assert!(STOP_SCRIPT.contains("kill -TERM"));
    }

    #[test]
    fn the_wire_names_are_snake_case_and_kebab_outcomes() {
        let s = WslBetaStatus {
            distro: Some("Ubuntu".into()),
            registered: true,
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"distro":"Ubuntu","registered":true}"#
        );
        assert_eq!(
            serde_json::to_string(&StopOutcome::NotRunning).unwrap(),
            r#""not-running""#
        );
    }
}
