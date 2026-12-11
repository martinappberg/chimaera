use crate::AppState;

/// The environment every chimaera-spawned session gets: the shim dir
/// prepended to PATH (theming + future adoption for typed agents; spawn env
/// only — user dotfiles are never touched), the session's own id, and the
/// client's color scheme. `CHIMAERA_SHIMS` lets the login-shell wrap
/// re-prepend the shim dir after profile init reorders PATH.
/// `prelude` (when a prelude applies — see `environment`) rides as
/// `CHIMAERA_PRELUDE`, sourced once by the shell-integration rc or the
/// agent login-wrapper; None sets nothing (zero delta without preludes).
pub(crate) fn session_env(
    state: &AppState,
    session_id: &str,
    theme: &str,
    prelude: Option<&std::path::Path>,
) -> Vec<(String, String)> {
    let shims = state.shims_dir.display().to_string();
    let inherited = std::env::var("PATH").unwrap_or_default();
    let mut env = vec![
        ("PATH".to_string(), spawn_path(&shims, &inherited)),
        ("CHIMAERA_SESSION".to_string(), session_id.to_string()),
        ("CHIMAERA_THEME".to_string(), theme.to_string()),
        ("CHIMAERA_SHIMS".to_string(), shims),
    ];
    // Windows has no shell that would source it: the spawn lays the
    // prelude's captured environment over this instead
    // (`environment::overlay_prelude`), and the variable is scrubbed.
    if let Some(path) = prelude.filter(|_| cfg!(unix)) {
        env.push(("CHIMAERA_PRELUDE".to_string(), path.display().to_string()));
    }
    env
}

/// The remove-list for a spawn whose add-list is `env`: the
/// launcher-context scrub plus the prelude pair, minus anything `env`
/// explicitly sets. The prelude vars must go — a daemon started from
/// inside a chimaera terminal (dev loops do this all the time) inherits
/// `CHIMAERA_PRELUDE_DONE`, which would silently suppress preludes in
/// every session it spawns (the same bug class as the launcher-context
/// leak). The env/env_remove sets are kept DISJOINT here because the two
/// spawn layers order them oppositely: chimaera-pty applies removes
/// before the overlay (adds win), the chat driver transport applies them
/// after (removal wins — found live: it deleted the CHIMAERA_PRELUDE the
/// spawn had just set). Disjoint sets behave identically under both.
pub(crate) fn spawn_env_remove(env: &[(String, String)]) -> Vec<String> {
    let mut names = launcher_context_env();
    names.push("CHIMAERA_PRELUDE".to_string());
    names.push("CHIMAERA_PRELUDE_DONE".to_string());
    // The login wrap unsets it before exec'ing an agent; scrubbed all the
    // same, so a stale one can never replace a session's PATH.
    names.push(crate::shell_env::SHELL_PATH_ENV.to_string());
    names.retain(|n| !env.iter().any(|(k, _)| k == n));
    names
}

/// Inherited env vars to REMOVE from every spawned session: markers that
/// describe the DAEMON's launcher, not the session
/// ([`claude_code_context`]), and the native app's askpass wiring.
///
/// The askpass wiring goes when a daemon inherited it from an older app: a
/// session's ssh would otherwise prompt through the app's modal (or hang
/// with none open), and any agent could raise a native prompt for a real
/// host. A user's own `SSH_ASKPASS` is kept.
pub(crate) fn launcher_context_env() -> Vec<String> {
    let vars: Vec<(String, String)> = std::env::vars().collect();
    // Fixed for the daemon's life; `runtime_dir()` creates the directory, so
    // not once per spawn.
    static APP_SHIM: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let app_shim = APP_SHIM.get_or_init(|| chimaera_core::runtime_dir().join("askpass.sh"));
    let mut names = claude_code_context(&vars);
    names.extend(app_askpass_env(&vars, app_shim));
    names
}

/// The names in the daemon's environment `vars` that a Claude Code session
/// around the daemon put there, on every OS. One rule:
///
/// - Always: `CLAUDECODE`, `CLAUDE_EFFORT`, `AI_AGENT` and every
///   `CLAUDE_CODE_*` / `CLAUDE_AGENT_*` name. Inherited, the session markers
///   make every claude spawned under the daemon believe it is a nested child
///   session, and a child-marked interactive claude persists NO transcript
///   (verified against claude 2.1.204; `CLAUDE_CODE_SESSION_ID` and
///   `CLAUDE_CODE_CHILD_SESSION` bisected live), so conversations lose
///   `--resume`.
/// - When the daemon itself was started from inside a Claude Code session
///   (`CLAUDECODE` or `CLAUDE_CODE_SESSION_ID` present; dev loops do this
///   all the time): every other `CLAUDE*` name but `CLAUDE_CONFIG_DIR`, and
///   every `ANTHROPIC_*` name. That session points `ANTHROPIC_BASE_URL` at
///   its own endpoint and sets its own process and preview variables; a
///   real claude started with them talks to that endpoint with the user's
///   stored sign-in, outside the session that endpoint serves.
///   `CLAUDE_CONFIG_DIR` names the user's config folder and stays.
/// - Never: `CLAUDE_CODE_GIT_BASH_PATH`. It names a program on this
///   machine, not a session, and on Windows it is the user's own setting
///   (the registry environment; nothing brings it back there as the shell
///   capture does on Unix). `git_bash` reads the same variable to decide
///   which shell Chimaera's hooks name, so a claude started without it
///   would look for Git Bash somewhere else than Chimaera did.
///
/// What the user set in their own profile comes back on Unix through the
/// login-shell capture (`shell_env`), which a spawn's environment carries
/// and this list then leaves alone (`spawn_env_remove`). A daemon not
/// started from Claude Code keeps a user's own `ANTHROPIC_*` and other
/// `CLAUDE*` variables.
fn claude_code_context(vars: &[(String, String)]) -> Vec<String> {
    let inside_claude_code = vars
        .iter()
        .any(|(name, _)| name == "CLAUDECODE" || name == "CLAUDE_CODE_SESSION_ID");
    vars.iter()
        .map(|(name, _)| name)
        .filter(|name| *name != "CLAUDE_CODE_GIT_BASH_PATH")
        .filter(|name| {
            let marker = *name == "CLAUDECODE"
                || *name == "CLAUDE_EFFORT"
                || *name == "AI_AGENT"
                || name.starts_with("CLAUDE_CODE_")
                || name.starts_with("CLAUDE_AGENT_");
            let session = inside_claude_code
                && ((name.starts_with("CLAUDE") && *name != "CLAUDE_CONFIG_DIR")
                    || name.starts_with("ANTHROPIC_"));
            marker || session
        })
        .cloned()
        .collect()
}

/// The app's askpass variables present in `vars`. Its own markers always;
/// `SSH_ASKPASS` (+ `_REQUIRE`) only when they are the app's — the shim it
/// writes, or set alongside its socket marker.
fn app_askpass_env(vars: &[(String, String)], app_shim: &std::path::Path) -> Vec<String> {
    let has = |name: &str| vars.iter().any(|(k, _)| k == name);
    let app_owned_askpass = has("CHIMAERA_ASKPASS_SOCK")
        || vars
            .iter()
            .any(|(k, v)| k == "SSH_ASKPASS" && std::path::Path::new(v) == app_shim);
    let mut names: Vec<String> = ["CHIMAERA_ASKPASS_SOCK", "CHIMAERA_ASKPASS_ALIAS"]
        .into_iter()
        .filter(|n| has(n))
        .map(str::to_string)
        .collect();
    if app_owned_askpass {
        for name in ["SSH_ASKPASS", "SSH_ASKPASS_REQUIRE"] {
            if has(name) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// The spawned session's PATH: shim dir first, then the daemon's inherited
/// PATH — or the fixed system default when that is empty. A bare
/// "{shims}:" tail is an empty final PATH member, which sh searches as
/// the cwd (measured: a repo-local ./curl ran inside an install session).
#[cfg(unix)]
pub(crate) fn spawn_path(shims: &str, inherited: &str) -> String {
    if inherited.is_empty() {
        format!("{shims}:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin")
    } else {
        format!("{shims}:{inherited}")
    }
}

/// Windows lists PATH with `;`, and its fixed default is the system
/// directories under the Windows folder (`chimaera_core::win::windows_dir`).
#[cfg(windows)]
pub(crate) fn spawn_path(shims: &str, inherited: &str) -> String {
    if inherited.is_empty() {
        let root = chimaera_core::win::windows_dir().display();
        format!(r"{shims};{root}\System32;{root};{root}\System32\WindowsPowerShell\v1.0")
    } else {
        format!("{shims};{inherited}")
    }
}

#[cfg(test)]
mod scrub_tests {
    fn vars(names: &[&str]) -> Vec<(String, String)> {
        names
            .iter()
            .map(|n| (n.to_string(), "x".to_string()))
            .collect()
    }

    fn sorted(mut names: Vec<String>) -> Vec<String> {
        names.sort();
        names
    }

    /// A daemon not started from Claude Code loses only the session
    /// markers: the user's own `ANTHROPIC_*` and other `CLAUDE*` variables,
    /// and everything else it inherited, stay.
    #[test]
    fn outside_claude_code_only_the_markers_go() {
        let scrub = super::claude_code_context(&vars(&[
            "CLAUDE_CODE_CHILD_SESSION",
            "CLAUDE_AGENT_SDK_VERSION",
            "CLAUDE_EFFORT",
            "AI_AGENT",
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_GIT_BASH_PATH",
            "CLAUDE_PID",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "CHIMAERA_SCRUB_TEST_INNOCENT",
            "PATH",
            "HOME",
        ]));
        assert_eq!(
            sorted(scrub),
            [
                "AI_AGENT",
                "CLAUDE_AGENT_SDK_VERSION",
                "CLAUDE_CODE_CHILD_SESSION",
                "CLAUDE_EFFORT"
            ]
        );
    }

    /// Started from inside a Claude Code session (either marker), the
    /// daemon hands none of that session on: every `CLAUDE*` name but
    /// `CLAUDE_CONFIG_DIR`, and every `ANTHROPIC_*` name. The Git Bash path
    /// names a program, not that session, and stays as well.
    #[test]
    fn inside_claude_code_its_whole_context_goes_but_the_config_dir() {
        for marker in ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID"] {
            let scrub = super::claude_code_context(&vars(&[
                marker,
                "CLAUDE_PID",
                "CLAUDE_PREVIEW_CLASSIFIER_FLOOR",
                "CLAUDE_CODE_SDK_HAS_HOST_AUTH_REFRESH",
                "CLAUDE_CODE_GIT_BASH_PATH",
                "CLAUDE_CONFIG_DIR",
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_API_KEY",
                "CHIMAERA_SCRUB_TEST_INNOCENT",
                "ANTHROPICX",
                "PATH",
            ]));
            let mut want = vec![
                marker,
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_BASE_URL",
                "CLAUDE_CODE_SDK_HAS_HOST_AUTH_REFRESH",
                "CLAUDE_PID",
                "CLAUDE_PREVIEW_CLASSIFIER_FLOOR",
            ];
            want.sort();
            assert_eq!(sorted(scrub), want, "{marker}");
        }
    }

    /// The live list reads the daemon's own environment.
    #[test]
    fn launcher_context_env_reads_the_process_environment() {
        // A unique name; set_var is process-global but nothing else in this
        // test binary reads it.
        std::env::set_var("CLAUDE_CODE_SCRUB_TEST_MARKER", "1");
        let scrub = super::launcher_context_env();
        std::env::remove_var("CLAUDE_CODE_SCRUB_TEST_MARKER");
        assert!(scrub.iter().any(|n| n == "CLAUDE_CODE_SCRUB_TEST_MARKER"));
        assert!(!scrub.iter().any(|n| n == "PATH" || n == "HOME"));
    }

    #[test]
    fn the_apps_askpass_wiring_is_scrubbed_and_a_users_own_askpass_kept() {
        let shim = std::path::Path::new("/home/u/.chimaera/run/askpass.sh");
        let env = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let mut app = super::app_askpass_env(
            &env(&[
                ("SSH_ASKPASS", "/home/u/.chimaera/run/askpass.sh"),
                ("SSH_ASKPASS_REQUIRE", "force"),
                (
                    "CHIMAERA_ASKPASS_SOCK",
                    "/home/u/.chimaera/run/askpass.sock",
                ),
                ("PATH", "/usr/bin"),
            ]),
            shim,
        );
        app.sort();
        assert_eq!(
            app,
            [
                "CHIMAERA_ASKPASS_SOCK",
                "SSH_ASKPASS",
                "SSH_ASKPASS_REQUIRE"
            ]
        );
        // The app's shim alone (a socket marker lost) is still the app's.
        assert_eq!(
            super::app_askpass_env(
                &env(&[("SSH_ASKPASS", "/home/u/.chimaera/run/askpass.sh")]),
                shim
            ),
            ["SSH_ASKPASS"]
        );
        // The user's own askpass program stays.
        assert!(super::app_askpass_env(
            &env(&[
                ("SSH_ASKPASS", "/usr/libexec/ssh-askpass"),
                ("SSH_ASKPASS_REQUIRE", "prefer"),
            ]),
            shim
        )
        .is_empty());
    }
}
