//! A probe's environment, read once and reused: the agent CLIs a probe asks
//! run directly, not each through its own login shell.
//!
//! Every CLI a probe runs used to start as `$SHELL -lc` + the Environment
//! prelude + the CLI. On HPC hosts the prelude (`module load …`) is what
//! puts the agent on PATH at all, and a profile plus a prelude can take
//! seconds per shell on a busy login node; one Extensions open ran up to a
//! dozen of them. So one login shell, started exactly as a probe's CLI
//! would be (the same wrap, prelude and cwd), prints its final environment
//! instead (`env -0` between nonce lines), and each CLI is then exec'd
//! with that environment: what the CLI sees is what it saw from the shell.
//!
//! The capture is reused while everything it depends on is unchanged: the
//! login shell, the workspace root (a prelude may `cd` or source a relative
//! path), the prelude's text (host ⊕ workspace ⊕ a job's startup commands)
//! and the interactive shell's captured exports (`shell_env`, which follows
//! the rc files). Any change is another key, so a prelude edit reaches the
//! next probe. Past [`ENV_MAX_AGE`], or after the user's explicit re-check
//! ([`invalidate`]), it is read again — a prelude can compute values. A
//! capture that failed falls back to the per-CLI login shell for
//! [`FAILED_RETRY`], so a hung profile costs its budget once, not per probe.
//!
//! **Values are the user's secrets**: held in memory only, never logged
//! (the key is a digest).

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::Digest;
#[cfg(unix)]
use tokio::io::AsyncReadExt;

use super::ProbePrelude;
use crate::AppState;

/// How long one capture serves.
const ENV_MAX_AGE: Duration = Duration::from_secs(30 * 60);
/// How long a failed capture sends probes back to the per-CLI login shell.
const FAILED_RETRY: Duration = Duration::from_secs(5 * 60);
/// Captures kept (one per workspace root and prelude in use).
const ENVS_MAX: usize = 16;
/// The capturing shell's budget: the profile and the prelude.
#[cfg(unix)]
const CAPTURE_BUDGET: Duration = Duration::from_secs(20);
/// Startup chatter plus the environment.
#[cfg(unix)]
const DUMP_CAP: usize = 512 * 1024;

type Env = Arc<Vec<(String, String)>>;
type Key = [u8; 32];

struct Kept {
    at: Instant,
    /// None: the capture failed (fall back until [`FAILED_RETRY`]).
    env: Option<Env>,
}

/// The daemon's kept captures (`ProbeState::envs`).
#[derive(Default)]
pub(crate) struct Envs {
    kept: Mutex<HashMap<Key, Kept>>,
    /// One capture at a time: probes racing for the same workspace share it.
    capturing: tokio::sync::Mutex<()>,
}

impl Envs {
    /// The user asked to look again (Extensions' re-check): the next probe
    /// reads the environment afresh.
    pub(crate) fn invalidate(&self) {
        crate::lock(&self.kept).clear();
    }

    /// A kept capture for `key` that still stands: Some(Some) reuse it,
    /// Some(None) a recent failure (fall back), None capture now.
    fn lookup(&self, key: &Key) -> Option<Option<Env>> {
        let kept = crate::lock(&self.kept);
        let kept = kept.get(key)?;
        let limit = if kept.env.is_some() {
            ENV_MAX_AGE
        } else {
            FAILED_RETRY
        };
        (kept.at.elapsed() < limit).then(|| kept.env.clone())
    }

    fn store(&self, key: Key, env: Option<Env>) {
        let mut kept = crate::lock(&self.kept);
        kept.retain(|_, k| k.at.elapsed() < ENV_MAX_AGE);
        while kept.len() >= ENVS_MAX && !kept.contains_key(&key) {
            let Some(oldest) = kept.iter().min_by_key(|(_, k)| k.at).map(|(k, _)| *k) else {
                break;
            };
            kept.remove(&oldest);
        }
        kept.insert(
            key,
            Kept {
                at: Instant::now(),
                env,
            },
        );
    }
}

/// What a capture depends on, as a digest (the overlay carries secrets).
fn env_key(shell: &str, cwd: &Path, prelude: &str, overlay: &[(String, String)]) -> Key {
    let mut hash = sha2::Sha256::new();
    for part in [
        shell.as_bytes(),
        cwd.as_os_str().as_encoded_bytes(),
        prelude.as_bytes(),
    ] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    for (name, value) in overlay {
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value.as_bytes());
    }
    hash.finalize().into()
}

/// `key` with what else the environment depends on folded in; `key` itself
/// when there is nothing (Unix).
fn with_inputs(key: Key, inputs: &[u8]) -> Key {
    if inputs.is_empty() {
        return key;
    }
    let mut hash = sha2::Sha256::new();
    hash.update(key);
    hash.update(inputs);
    hash.finalize().into()
}

/// Never carried from the capture into a CLI: the capturing shell's own
/// process state and the prelude's markers (its file is gone by then).
fn spawn_owned(name: &str) -> bool {
    matches!(name, "_" | "SHLVL" | "PWD" | "OLDPWD")
        || name.starts_with("CHIMAERA_PRELUDE")
        || name == crate::shell_env::SHELL_PATH_ENV
}

/// Run one login shell exactly as a probe's CLI would start (the wrap, the
/// prelude, `cwd`) and read the environment it would have handed the CLI.
/// The markers decide success. A shell out of time is hung up on, never
/// killed first (`launcher::end_shell_group`).
#[cfg(unix)]
async fn capture(shell: &str, prelude: Option<&Path>, cwd: &Path) -> Option<Env> {
    let nonce = chimaera_core::generate_token();
    let start = format!("chimaera-probe-env-{nonce}-start");
    let end = format!("chimaera-probe-env-{nonce}-end");
    let script = format!("printf '\\n{start}\\n'; command env -0; printf '\\n{end}\\n'");
    let argv = crate::launcher::wrap_login_shell(
        shell,
        vec!["/bin/sh".to_string(), "-c".to_string(), script],
    );
    let mut cmd = super::base_command(&argv, Some(cwd), prelude);
    cmd.stderr(Stdio::null()).process_group(0);
    crate::launcher::default_signals(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let mut group = crate::launcher::ShellProbeGroup(
        child.id().map(|pid| nix::unistd::Pid::from_raw(pid as i32)),
    );
    let mut stdout = child.stdout.take()?;
    let end_line = format!("\n{end}\n");
    let work = async {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let n = stdout.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            let scan_from = bytes.len().saturating_sub(end_line.len());
            bytes.extend_from_slice(&chunk[..n]);
            if bytes.len() > DUMP_CAP {
                return None;
            }
            if bytes[scan_from..]
                .windows(end_line.len())
                .any(|w| w == end_line.as_bytes())
            {
                break;
            }
        }
        if tokio::time::timeout(Duration::from_secs(1), child.wait())
            .await
            .is_ok()
        {
            group.0 = None;
        }
        crate::shell_env::parse_env_dump(&bytes, &start, &end)
    };
    let found = tokio::time::timeout(CAPTURE_BUDGET, work)
        .await
        .ok()
        .flatten();
    if group.0.is_some() {
        crate::launcher::end_shell_group(group, child);
    }
    let env: Vec<(String, String)> = found?
        .into_iter()
        .filter(|(name, _)| !spawn_owned(name))
        .collect();
    // An environment with no PATH would leave every CLI unfindable.
    env.iter()
        .any(|(name, value)| name == "PATH" && !value.is_empty())
        .then(|| Arc::new(env))
}

/// Windows has no login shell to read: the daemon's own environment follows
/// the registry (`environment::registry`), and the user's PowerShell profile
/// runs in the prelude capture, before the prelude (`environment::powershell`;
/// a prelude file is written for a user with a profile even when the text is
/// empty). So a probe's CLIs get the daemon's environment with what the
/// profile and prelude set laid over it (run when `prelude` was written,
/// `ProbePrelude::write`), and run directly. A prelude that did not apply is
/// a failed capture.
#[cfg(windows)]
async fn capture(_shell: &str, prelude: Option<&Path>, _cwd: &Path) -> Option<Env> {
    let mut env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .filter(|(name, _)| !spawn_owned(name))
        .collect();
    if let Some(prelude) = prelude {
        crate::environment::applied_prelude(prelude)?.apply_to(&mut env);
    }
    // Windows spells it `Path`.
    env.iter()
        .any(|(name, value)| name.eq_ignore_ascii_case("PATH") && !value.is_empty())
        .then(|| Arc::new(env))
}

/// How a probe starts its CLIs: directly with a reused environment, or —
/// when none could be read — each through the login shell and the prelude
/// as before.
pub(crate) struct Launch {
    env: Option<Env>,
    /// The prelude file, kept only for the fallback.
    prelude: ProbePrelude,
}

impl Launch {
    /// The launch for a probe in `cwd` under the workspace's (or, None, the
    /// host's) prelude.
    pub(crate) async fn prepare(
        state: &Arc<AppState>,
        workspace: Option<&str>,
        cwd: &Path,
    ) -> Self {
        let started = Instant::now();
        crate::shell_env::ready().await;
        let (text, inputs) = {
            let state = Arc::clone(state);
            let workspace = workspace.map(str::to_string);
            tokio::task::spawn_blocking(move || {
                (
                    crate::environment::probe_prelude_text(&state, workspace.as_deref()),
                    crate::environment::capture_inputs(),
                )
            })
            .await
            .unwrap_or_default()
        };
        let shell = crate::launcher::login_shell();
        let mut overlay = Vec::new();
        crate::shell_env::overlay_current(&mut overlay);
        // Windows: a profile edit or a registry change is another
        // environment too (`environment::capture_inputs`).
        let key = with_inputs(env_key(&shell, cwd, &text, &overlay), &inputs);
        let mut how = "reused";
        let envs = &state.probes.envs;
        let env = match envs.lookup(&key) {
            Some(env) => env,
            None => {
                let _one = envs.capturing.lock().await;
                match envs.lookup(&key) {
                    Some(env) => env,
                    None => {
                        how = "captured";
                        let prelude = ProbePrelude::write(state, workspace).await;
                        let env = capture(&shell, prelude.path(), cwd).await;
                        envs.store(key, env.clone());
                        env
                    }
                }
            }
        };
        let prelude = if env.is_some() {
            ProbePrelude::none()
        } else {
            how = "fallback";
            ProbePrelude::write(state, workspace).await
        };
        tracing::debug!(
            how,
            ms = started.elapsed().as_millis() as u64,
            "agent probe environment"
        );
        Launch { env, prelude }
    }

    /// Its commands run under the login shell (no environment could be
    /// captured): a batch that runs out of time is hung up on, not killed.
    #[cfg(unix)]
    pub(crate) fn via_login_shell(&self) -> bool {
        self.env.is_none()
    }

    /// `argv` (the program first) as a probe command: stdin closed, stdout
    /// and stderr piped, killed on drop.
    pub(crate) fn command(&self, argv: Vec<String>, cwd: Option<&Path>) -> tokio::process::Command {
        let Some(env) = &self.env else {
            let wrapped = crate::launcher::wrap_login_shell(&crate::launcher::login_shell(), argv);
            return super::base_command(&wrapped, cwd, self.prelude.path());
        };
        let mut cmd = tokio::process::Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .env_clear()
            .envs(env.iter().cloned())
            // A probe reads; it never updates an install (`base_command`).
            .envs([crate::runtimes::agy_no_self_update()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // No console window per probe (`base_command`).
        #[cfg(windows)]
        cmd.creation_flags(chimaera_core::CREATE_NO_WINDOW);
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        cmd
    }

    /// `bin args…` as a probe command.
    pub(crate) fn cli(
        &self,
        bin: &Path,
        args: &[&str],
        cwd: Option<&Path>,
    ) -> tokio::process::Command {
        let mut argv = vec![bin.to_string_lossy().into_owned()];
        argv.extend(args.iter().map(|a| a.to_string()));
        self.command(argv, cwd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chimaera-probe-env-{tag}-{}-{}",
            std::process::id(),
            chimaera_core::generate_token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Every input a capture depends on changes its key; the same inputs
    /// find it again.
    #[test]
    fn a_prelude_change_is_another_capture() {
        let cwd = Path::new("/w");
        let overlay = vec![("A".to_string(), "1".to_string())];
        let base = env_key("/bin/zsh", cwd, "module load x", &overlay);
        assert_eq!(base, env_key("/bin/zsh", cwd, "module load x", &overlay));
        assert_ne!(base, env_key("/bin/zsh", cwd, "module load y", &overlay));
        assert_ne!(base, env_key("/bin/bash", cwd, "module load x", &overlay));
        assert_ne!(
            base,
            env_key("/bin/zsh", Path::new("/v"), "module load x", &overlay)
        );
        let other = vec![("A".to_string(), "2".to_string())];
        assert_ne!(base, env_key("/bin/zsh", cwd, "module load x", &other));
        // Lengths are framed: moving a byte between fields is another key.
        assert_ne!(
            env_key("/bin/zsh", cwd, "ab", &[]),
            env_key("/bin/zsh", cwd, "a", &[("b".into(), String::new())])
        );
    }

    /// The capture is the prelude's environment, and the command built from
    /// it hands that to the CLI with no shell in between; a new prelude is
    /// read again, a failure is remembered as a failure.
    // A POSIX prelude read through `/bin/sh`: the login-shell capture, Unix-only.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_cli_sees_the_preludes_environment() {
        let dir = temp_dir("capture");
        let prelude = dir.join("prelude.sh");
        std::fs::write(
            &prelude,
            "export PROBE_ENV_TEST=first\nexport CHIMAERA_PRELUDE_EXTRA=x\n",
        )
        .unwrap();
        let env = capture("/bin/sh", Some(&prelude), &dir)
            .await
            .expect("captured");
        assert!(env
            .iter()
            .any(|(k, v)| k == "PROBE_ENV_TEST" && v == "first"));
        assert!(env.iter().all(|(k, _)| !k.starts_with("CHIMAERA_PRELUDE")));
        assert!(env.iter().all(|(k, _)| k != "PWD"));

        let launch = Launch {
            env: Some(env.clone()),
            prelude: ProbePrelude::none(),
        };
        let out = launch
            .command(
                vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    "printf %s \"$PROBE_ENV_TEST\"".into(),
                ],
                Some(&dir),
            )
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "first");

        let envs = Envs::default();
        let key_first = env_key("/bin/sh", &dir, "first", &[]);
        envs.store(key_first, Some(env));
        assert!(matches!(envs.lookup(&key_first), Some(Some(_))));
        std::fs::write(&prelude, "export PROBE_ENV_TEST=second\n").unwrap();
        let key_second = env_key("/bin/sh", &dir, "second", &[]);
        assert!(
            envs.lookup(&key_second).is_none(),
            "a changed prelude is read again"
        );
        let again = capture("/bin/sh", Some(&prelude), &dir).await.unwrap();
        assert!(again
            .iter()
            .any(|(k, v)| k == "PROBE_ENV_TEST" && v == "second"));

        let failed = env_key("/bin/sh", &dir, "failed", &[]);
        envs.store(failed, None);
        assert!(
            matches!(envs.lookup(&failed), Some(None)),
            "a failure falls back"
        );
        envs.invalidate();
        assert!(envs.lookup(&key_first).is_none(), "a re-check reads again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A shell that never prints the end marker is no capture, within the
    /// budget's bound — never a hang.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_shell_that_never_answers_is_no_capture() {
        let dir = temp_dir("silent");
        let prelude = dir.join("prelude.sh");
        std::fs::write(&prelude, "exit 3\n").unwrap();
        assert!(capture("/bin/sh", Some(&prelude), &dir).await.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
