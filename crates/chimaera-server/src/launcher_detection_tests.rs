use super::*;
use std::os::unix::fs::PermissionsExt;

/// Generous on purpose: probes that should finish return as soon as the
/// fixture shell exits, but a loaded host can take seconds to exec each
/// freshly written fixture (macOS assesses a new executable before its first
/// run). Only the timeout test needs a tight budget.
const PROBE_BUDGET: Duration = Duration::from_secs(60);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-resolution-{}-{}",
            std::process::id(),
            chimaera_core::generate_token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn executable(&self, name: &str, script: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn installs(&self) -> (PathBuf, PathBuf) {
        (
            self.executable(
                ".nvm/versions/node/v23.8.0/bin/codex",
                "echo codex-cli 0.162.1",
            ),
            self.executable("homebrew/bin/codex", "echo codex-cli 0.158.0"),
        )
    }

    fn search(&self, path: &[&Path], known: &[&Path]) -> BinarySearch {
        BinarySearch {
            shell: "/fixture/login-shell".into(),
            path: Some(std::env::join_paths(path).unwrap()),
            well_known: known.iter().map(|p| p.to_path_buf()).collect(),
        }
    }

    fn state(&self) -> AppState {
        AppState::new(
            "test-token".into(),
            "testhost".into(),
            4242,
            0,
            self.0.join("data"),
            self.0.join("config"),
        )
    }

    async fn resolve(
        &self,
        search: &BinarySearch,
        shell_result: Result<Option<PathBuf>, ShellProbeError>,
    ) -> Result<PathBuf, Unresolved> {
        resolve_with_search(
            AgentKind::Codex,
            &self.0.join("managed"),
            None,
            search,
            std::future::ready(shell_result),
        )
        .await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn explicit_and_login_shell_choices_outrank_newer_installations() {
    let f = Fixture::new();
    let (nvm, brew) = f.installs();
    let search = f.search(&[nvm.parent().unwrap()], &[&nvm]);
    let selected = resolve_with_search(
        AgentKind::Codex,
        &f.0.join("managed"),
        Some(brew.to_str().unwrap().into()),
        &search,
        async { panic!("a valid explicit path must not run the shell") },
    )
    .await;
    assert_eq!(selected.unwrap(), brew);
    assert_eq!(
        f.resolve(&search, Ok(Some(brew.clone()))).await.unwrap(),
        brew
    );

    // Retain the documented behavior for a stale explicit path.
    assert_eq!(
        resolve_with_search(
            AgentKind::Codex,
            &f.0.join("managed"),
            Some(f.0.join("gone").to_str().unwrap().into()),
            &search,
            std::future::ready(Ok(Some(nvm.clone()))),
        )
        .await
        .unwrap(),
        nvm
    );
}

#[tokio::test]
async fn inherited_path_order_beats_fixed_prefixes_without_ranking_versions() {
    let f = Fixture::new();
    let (nvm, brew) = f.installs();
    for (first, second) in [(&nvm, &brew), (&brew, &nvm)] {
        let search = f.search(
            &[first.parent().unwrap(), second.parent().unwrap()],
            &[second],
        );
        assert_eq!(f.resolve(&search, Ok(None)).await.unwrap(), *first);
    }
    // Symlinks and paths with spaces retain the user-facing path.
    let link = f.0.join("a space/codex");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&nvm, &link).unwrap();
    let nonexec = f.executable("nonexec/codex", "exit 1");
    std::fs::set_permissions(&nonexec, std::fs::Permissions::from_mode(0o644)).unwrap();
    let search = f.search(
        &[
            Path::new(""),
            Path::new("."),
            Path::new("relative"),
            nonexec.parent().unwrap(),
            link.parent().unwrap(),
        ],
        &[&brew],
    );
    assert_eq!(f.resolve(&search, Ok(None)).await.unwrap(), link);
}

#[tokio::test]
async fn installer_prefix_order_and_managed_last_resort_are_preserved() {
    let f = Fixture::new();
    let (_, brew) = f.installs();
    let local = f.executable(".local/bin/codex", "echo local");
    let managed = f.executable("managed/codex", "echo managed");
    let search = f.search(&[], &[&local, &brew]);
    assert_eq!(f.resolve(&search, Ok(None)).await.unwrap(), local);
    std::fs::remove_file(local).unwrap();
    assert_eq!(f.resolve(&search, Ok(None)).await.unwrap(), brew);
    std::fs::remove_file(brew).unwrap();
    assert_eq!(f.resolve(&search, Ok(None)).await.unwrap(), managed);
    std::fs::remove_file(managed).unwrap();
    let miss = f.resolve(&search, Ok(None)).await.unwrap_err();
    assert!(miss.reason.contains("not found"));
    // A completed look that found nothing is a plain miss: Install is right.
    assert_eq!(miss.unchecked, None);
}

#[tokio::test]
async fn failed_shell_never_authorizes_a_different_installation() {
    let f = Fixture::new();
    let (nvm, brew) = f.installs();
    f.executable("managed/codex", "echo managed");
    let search = f.search(&[nvm.parent().unwrap()], &[&brew]);
    for failure in ["timed out", "could not start", "exited with status 1"] {
        let error = f.resolve(&search, Err(failure.into())).await.unwrap_err();
        assert!(error.reason.contains(failure));
        assert!(error.reason.contains("Retry") && error.reason.contains("agents.codex.path"));
        // Not "not installed": the shell couldn't answer, in its own words.
        assert_eq!(error.unchecked.as_deref(), Some(failure));
    }
    // A vanished shell-selected binary is also an error, not a fallback.
    assert!(f
        .resolve(&search, Ok(Some(f.0.join("gone"))))
        .await
        .is_err());
}

#[tokio::test]
async fn shell_probe_distinguishes_miss_banners_and_startup_failure() {
    let f = Fixture::new();
    let (nvm, _) = f.installs();
    let shell = f.executable(
        "shell",
        &format!(
            "test \"$1\" = -ilc || exit 2\nprintf '/startup/banner\\n'\nPATH='{}' /bin/sh -ec \"$2\"\nprintf '/logout/banner\\n'",
            nvm.parent().unwrap().display()
        ),
    );
    let probe = |bin| probe_login_shell(shell.to_str().unwrap(), bin, PROBE_BUDGET);
    assert_eq!(probe("codex").await.unwrap(), Some(nvm));
    assert_eq!(probe("missing_agent").await.unwrap(), None);

    for script in ["exit 1", "echo /misleading/path; exit 0"] {
        let shell = f.executable("failed-shell", script);
        assert!(
            probe_login_shell(shell.to_str().unwrap(), "codex", PROBE_BUDGET)
                .await
                .is_err()
        );
    }
    let error = probe_login_shell(
        f.0.join("no-shell").to_str().unwrap(),
        "codex",
        PROBE_BUDGET,
    )
    .await
    .unwrap_err();
    assert!(error.reason.contains("could not start"));
    assert!(error.plain.starts_with("Your login shell") && error.plain.contains("couldn't start"));
}

#[tokio::test]
async fn one_shell_answers_every_agent_and_keeps_each_answer_its_own() {
    let f = Fixture::new();
    let codex = f.executable("bin/codex", "echo codex");
    let cursor = f.executable("bin/cursor-agent", "echo cursor");
    // `grok` is a shell function here: an answer that isn't a path is that
    // agent's error alone, never a shift of the answers after it.
    let shell = f.executable(
        "shell",
        &format!(
            "test \"$1\" = -ilc || exit 2\nprintf '/startup/banner\\n'\nPATH='{}' /bin/sh -ec \"grok() {{ :; }}; $2\"",
            codex.parent().unwrap().display()
        ),
    );
    let bins = AgentKind::ALL.map(AgentKind::path_bin);
    assert_eq!(bins, ["claude", "codex", "agy", "grok", "cursor-agent"]);
    let answers = probe_login_shell_all(shell.to_str().unwrap(), &bins, PROBE_BUDGET)
        .await
        .unwrap();
    assert!(matches!(answers[0], Ok(None)));
    assert_eq!(
        answers[1].as_ref().unwrap().as_deref(),
        Some(codex.as_path())
    );
    assert!(matches!(answers[2], Ok(None)));
    let grok = answers[3].as_ref().unwrap_err();
    assert!(grok.reason.contains("unsupported executable for grok"));
    assert!(grok.plain.contains("`grok`"));
    assert_eq!(
        answers[4].as_ref().unwrap().as_deref(),
        Some(cursor.as_path())
    );
}

#[tokio::test]
async fn concurrent_detections_share_one_login_shell() {
    let f = Fixture::new();
    let runs_file = f.0.join("runs");
    let codex = f.executable("bin/codex", "echo codex");
    let shell = f.executable(
        "counting-shell",
        &format!(
            "echo run >> '{}'\nsleep 0.3\nPATH='{}' /bin/sh -ec \"$2\"",
            runs_file.display(),
            codex.parent().unwrap().display()
        ),
    );
    let shell = shell.to_str().unwrap();
    let runs = || std::fs::read_to_string(&runs_file).unwrap().lines().count();
    let probes = ShellProbes::default();

    // Every agent's detection at once (a cold catalog read): one shell.
    let answers = futures::future::join_all(
        AgentKind::ALL.map(|kind| probes.answer(shell, kind, PROBE_BUDGET)),
    )
    .await;
    assert_eq!(runs(), 1);
    assert_eq!(
        answers[1].as_ref().unwrap().as_deref(),
        Some(codex.as_path())
    );
    for (i, answer) in answers.iter().enumerate() {
        assert!(i == 1 || matches!(answer, Ok(None)), "{i}: {answer:?}");
    }

    // A finished flight is never reused: the next look asks again.
    probes
        .answer(shell, AgentKind::Codex, PROBE_BUDGET)
        .await
        .unwrap();
    assert_eq!(runs(), 2);

    // A spawn never waits out a patient check: each budget is its own flight.
    let (quick, patient) = tokio::join!(
        probes.answer(
            shell,
            AgentKind::Codex,
            PROBE_BUDGET - Duration::from_secs(1)
        ),
        probes.answer(shell, AgentKind::Codex, PROBE_BUDGET),
    );
    assert_eq!(quick.unwrap(), patient.unwrap());
    assert_eq!(runs(), 4);
}

#[tokio::test]
async fn shell_probe_timeout_kills_startup_children_and_does_not_become_a_miss() {
    let f = Fixture::new();
    let leaked = f.0.join("leaked-child");
    let shell = f.executable(
        "slow-shell",
        &format!(
            "(/bin/sleep 0.4; echo leaked > '{}') &\nwait",
            leaked.display()
        ),
    );
    let error = probe_login_shell(shell.to_str().unwrap(), "codex", Duration::from_millis(100))
        .await
        .unwrap_err();
    assert!(error.reason.contains("timed out"));
    assert!(error
        .plain
        .contains("took longer than 0.1 seconds to start"));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !leaked.exists(),
        "a startup child survived the probe timeout"
    );
}

/// The pyenv case: an rc tool holds a lock file and removes it in an exit
/// trap. A shell that ran out of time must be ended so that trap still runs;
/// an outright SIGKILL left the lock behind and stalled every later shell
/// start for the tool's own lock timeout. What ignores the hang-up is killed
/// once the grace is over.
#[tokio::test]
async fn shell_probe_timeout_lets_an_rc_tool_release_its_lock() {
    let f = Fixture::new();
    let lock = f.0.join("tool.lock");
    let took = f.0.join("tool.took-the-lock");
    let tool = f.executable(
        "rehash",
        &format!(
            // HUP named beside EXIT: dash (Linux's /bin/sh) runs an EXIT trap
            // only on a normal exit, bash (pyenv's shell) also when hung up on.
            "trap 'rm -f \"{lock}\"; exit 0' HUP EXIT\n: > \"{lock}\"\n: > \"{took}\"\nwhile :; do /bin/sleep 0.05; done",
            lock = lock.display(),
            took = took.display(),
        ),
    );
    let deaf = f.executable(
        "deaf-daemon",
        "trap '' HUP\nwhile :; do /bin/sleep 0.05; done",
    );
    let shell = f.executable(
        "slow-shell",
        &format!("'{}' &\n'{}'", deaf.display(), tool.display()),
    );
    let error = probe_login_shell(
        shell.to_str().unwrap(),
        "codex",
        Duration::from_millis(1500),
    )
    .await
    .unwrap_err();
    assert!(error.reason.contains("timed out"));
    assert!(
        took.exists(),
        "the tool never took its lock: nothing was tested"
    );
    let running = |script: &Path| {
        !std::process::Command::new("/usr/bin/pgrep")
            .args(["-f", script.to_str().unwrap()])
            .output()
            .unwrap()
            .stdout
            .is_empty()
    };
    // Released within the grace, while what ignores the hang-up still runs.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !lock.exists(),
        "the rc tool's lock outlived the timed-out shell"
    );
    assert!(running(&deaf), "the grace was cut short");
    // And nothing of the shell is left once the grace has passed.
    tokio::time::sleep(SHELL_END_GRACE + Duration::from_millis(400)).await;
    assert!(!running(&tool), "the rc tool survived the grace");
    assert!(
        !running(&deaf),
        "a child that ignores the hang-up was never killed"
    );
}

/// A daemon started detached ignores SIGHUP, and its children inherit that:
/// a login shell must start with the default again, or the hang-up that ends
/// a timed-out one does nothing (a script cannot even trap an inherited
/// ignore).
#[tokio::test]
async fn login_shells_start_with_default_signals_under_a_detached_daemon() {
    let run = |reset: bool| async move {
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("trap 'echo hung-up' HUP; kill -HUP $$; echo done")
            .stdin(std::process::Stdio::null());
        // What `serve --daemonize` and `nohup` leave every child with.
        unsafe {
            command.pre_exec(|| {
                use nix::sys::signal::{signal, SigHandler, Signal};
                let _ = signal(Signal::SIGHUP, SigHandler::SigIgn);
                Ok(())
            });
        }
        if reset {
            default_signals(&mut command);
        }
        String::from_utf8(command.output().await.unwrap().stdout).unwrap()
    };
    assert_eq!(
        run(false).await.trim(),
        "done",
        "the fixture inherits the ignore"
    );
    assert_eq!(run(true).await.trim(), "hung-up\ndone");
}

#[tokio::test]
async fn shell_probe_caps_noisy_startup_output() {
    let f = Fixture::new();
    let shell = f.executable("noisy-shell", "exec /usr/bin/yes noisy");
    assert!(
        probe_login_shell(shell.to_str().unwrap(), "codex", PROBE_BUDGET)
            .await
            .unwrap_err()
            .reason
            .contains("output limit")
    );
}

#[tokio::test]
async fn daemon_retries_failed_discovery_and_never_caches_an_alternative_from_it() {
    let f = Fixture::new();
    let (nvm, brew) = f.installs();
    let search = f.search(&[nvm.parent().unwrap()], &[&brew]);
    let state = f.state();
    let kind = AgentKind::Codex;
    let failure = || f.resolve(&search, Err("login shell timed out".into()));
    let miss = detect_with_resolver(&state, kind, false, false, |_, _| failure()).await;
    assert!(miss.path.is_err());
    assert_eq!(miss.unchecked.as_deref(), Some("login shell timed out"));
    assert!(!crate::lock(&state.agent_bins).contains_key(&kind));
    let catalog = detect_with_resolver(&state, kind, false, true, |_, _| async {
        panic!("catalog polling should serve the short-lived miss")
    })
    .await;
    assert_eq!(catalog.path, miss.path);
    // The served miss still says the shell couldn't answer.
    assert_eq!(catalog.unchecked, miss.unchecked);

    // A new/restored chat's detect(false) retries even during the miss TTL.
    let recovered = detect_with_resolver(&state, kind, false, false, |_, _| {
        f.resolve(&search, Ok(Some(nvm.clone())))
    })
    .await;
    assert_eq!(recovered.path.unwrap(), nvm);
    assert!(!crate::lock(&state.agent_misses).contains_key(&kind));
    let cached = detect_with_resolver(&state, kind, false, false, |_, _| async {
        panic!("a validated successful detection should be cached")
    })
    .await;
    assert_eq!(cached.path.unwrap(), nvm);

    // A refresh cannot replace nvm with Homebrew when the shell times out.
    let retained = detect_with_resolver(&state, kind, true, true, |_, _| failure()).await;
    assert_eq!(retained.path.unwrap(), nvm);
    assert!(!crate::lock(&state.agent_misses).contains_key(&kind));

    // An update in place under a shell that times out: the kept executable
    // reports the new build, not the one cached before the update.
    std::fs::write(&nvm, "#!/bin/sh\necho codex-cli 0.163.0\n").unwrap();
    let stamp = std::time::SystemTime::now() + Duration::from_secs(5);
    std::fs::File::options()
        .write(true)
        .open(&nvm)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let updated = detect_with_resolver(&state, kind, true, true, |_, _| failure()).await;
    assert_eq!(updated.mtime, Some(stamp));
    // Re-probed, never the cached old build. A loaded host can run the
    // rewritten fixture past `--version`'s 2 s budget: unknown is honest.
    assert!(
        matches!(updated.version.as_deref(), Some("codex-cli 0.163.0") | None),
        "{:?}",
        updated.version
    );

    // Once that executable vanishes, a failed refresh must not serve it.
    std::fs::remove_file(&nvm).unwrap();
    let gone = detect_with_resolver(&state, kind, false, false, |_, _| failure()).await;
    assert!(gone.path.is_err());
    assert!(!crate::lock(&state.agent_bins).contains_key(&kind));
    let recovered = detect_with_resolver(&state, kind, false, false, |_, _| {
        f.resolve(&search, Ok(None))
    })
    .await;
    assert_eq!(recovered.path.unwrap(), brew);
}

/// A refresh that resolves the same unchanged executable keeps the version
/// it read instead of starting the agent again; a changed one is asked.
#[tokio::test]
async fn a_refresh_of_an_unchanged_executable_keeps_its_version() {
    let f = Fixture::new();
    let state = f.state();
    let kind = AgentKind::Codex;
    let runs = f.0.join("runs");
    let script = |version: &str| format!("echo run >> '{}'\necho {version}", runs.display());
    let bin = f.executable("bin/codex", &script("codex-cli 0.162.1"));
    let detect = |bin: PathBuf| {
        detect_with_resolver(&state, kind, true, true, |_, _| async move { Ok(bin) })
    };
    let first = detect(bin.clone()).await;
    let again = detect(bin.clone()).await;
    let count = || std::fs::read_to_string(&runs).map_or(0, |s| s.lines().count());
    // A loaded host can run the fixture past the probe's 2 s budget; a
    // version it never read is asked again.
    if first.version.is_some() {
        assert_eq!(again.version, first.version);
        assert_eq!(count(), 1, "the unchanged executable was run again");
    }
    // An update in place is a new mtime: asked again.
    std::fs::write(
        &bin,
        format!("#!/bin/sh\n{}\n", script("codex-cli 0.163.0")),
    )
    .unwrap();
    let stamp = std::time::SystemTime::now() + Duration::from_secs(5);
    std::fs::File::options()
        .write(true)
        .open(&bin)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let before = count();
    let updated = detect(bin.clone()).await;
    assert_eq!(updated.mtime, Some(stamp));
    assert!(
        count() > before,
        "an updated executable is asked its version"
    );
}

#[test]
fn a_catalog_refresh_is_due_once_per_window() {
    let now = Instant::now();
    let ago = |d: Duration| now.checked_sub(d).expect("the clock is past a minute");
    assert!(refresh_due(None, now), "never resolved");
    assert!(!refresh_due(Some(now), now));
    assert!(!refresh_due(
        Some(ago(CATALOG_REFRESH_EVERY - Duration::from_secs(1))),
        now
    ));
    assert!(refresh_due(Some(ago(CATALOG_REFRESH_EVERY)), now));
    // A stamp later than `now` (taken on another thread meanwhile) is fresh.
    assert!(!refresh_due(Some(now + Duration::from_secs(1)), now));
    assert!(CATALOG_REFRESH_EVERY < MISS_TTL);
}

/// The launcher opening again (its `?refresh=true`) serves what the last
/// resolution found; a re-check someone asked for resolves at once.
#[tokio::test]
async fn a_catalog_refresh_inside_the_window_serves_the_cache_until_asked_again() {
    let f = Fixture::new();
    let state = f.state();
    let kind = AgentKind::Codex;
    assert!(catalog_refresh(&state, kind, true, false), "never resolved");
    assert!(!catalog_refresh(&state, kind, false, false), "not asked");
    let bin = f.executable("bin/codex", "echo codex-cli 0.162.1");
    let found = detect_with_resolver(&state, kind, true, true, |_, _| async move { Ok(bin) }).await;
    assert!(found.path.is_ok());
    assert!(!catalog_refresh(&state, kind, true, false), "just resolved");
    assert!(
        catalog_refresh(&state, AgentKind::Claude, true, false),
        "each agent has its own window"
    );
    assert!(catalog_refresh(&state, kind, true, true), "Settings' Check");
    // Served inside the window: the validated hit, no resolution.
    let served = detect_with_resolver(&state, kind, false, true, |_, _| async {
        panic!("a refresh inside the window serves the cache")
    })
    .await;
    assert_eq!(served.path, found.path);
    // Extensions' re-check and a changed path setting.
    forget_misses(&state);
    assert!(catalog_refresh(&state, kind, true, false), "asked again");
}

#[tokio::test]
async fn managed_detection_after_a_confirmed_miss_is_reported_in_the_catalog() {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let f = Fixture::new();
    let state = f.state();
    let fake = f.executable("data/agents/bin/codex", "echo codex-cli 0.162.1");
    let search = f.search(&[], &[]);
    let detected = detect_with_resolver(
        &state,
        AgentKind::Codex,
        true,
        false,
        |managed, explicit| async move {
            resolve_with_search(
                AgentKind::Codex,
                &managed,
                explicit,
                &search,
                std::future::ready(Ok(None)),
            )
            .await
        },
    )
    .await;
    assert_eq!(detected.path.as_deref().unwrap(), fake);
    assert!(detected.managed);

    // Keep unrelated catalog rows independent of the test host's installs.
    for kind in AgentKind::ALL {
        if kind != AgentKind::Codex {
            crate::lock(&state.agent_misses).insert(kind, ("fixture miss".into(), Instant::now()));
        }
    }
    // A shell that couldn't answer reads as such, never as "not installed".
    let slow = Unresolved {
        reason: "login shell timed out".into(),
        unchecked: Some("Your login shell (/bin/zsh) took longer than 6 seconds to start.".into()),
    };
    crate::lock(&state.agent_misses).insert(AgentKind::Claude, (slow, Instant::now()));
    let response = crate::app(Arc::new(state))
        .oneshot(
            Request::get("/api/v1/agents")
                .header("authorization", "Bearer test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let rows: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "codex")
        .unwrap();
    assert_eq!(row["installed"], true);
    assert_eq!(row["managed"], true);
    assert_eq!(row["path"], fake.to_str().unwrap());
    assert!(row.get("unchecked").is_none());
    let row = |id: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap()
    };
    assert_eq!(row("claude")["installed"], false);
    assert_eq!(
        row("claude")["unchecked"],
        "Your login shell (/bin/zsh) took longer than 6 seconds to start."
    );
    assert!(row("grok").get("unchecked").is_none());
}
