//! Explicit user actions through the provider's native manager. Long-lived
//! interactive management belongs to the PTY layer, never the probe semaphore.
use super::*;
use axum::{
    extract::{Path as AxPath, State},
    response::{IntoResponse, Response},
    Json,
};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Action {
    pub(crate) agent: String,
    pub(crate) action: String,
    pub(crate) target: Option<String>,
}

#[cfg(unix)]
const SCRIPT: &str = r#"completion=$1
trust=$2
shift 2
finish() {
    result=$?
    trap - EXIT
    printf '\n'
    if [ "$result" -eq 0 ]; then
        printf '%s\n' 'Finished. Return to Extensions to check the result.' 'Start a new agent session to load changed extensions.'
    else
        printf 'The agent command failed (exit %s). Review its message above.\n' "$result"
    fi
    printf '1' > "$completion"
    if [ -t 0 ]; then printf '\nPress Enter to close.'; IFS= read -r acknowledgement; fi
    exit "$result"
}
trap finish EXIT
if [ "$trust" = grok-install ]; then
    printf '%s\n' 'Grok plugins can run hooks, tools, and connections on this machine.'
    printf 'Install and trust %s? [y/N] ' "${@: -1}"
    IFS= read -r answer
    case "$answer" in y|Y|yes|YES) set -- "$@" --trust ;; *) printf '%s\n' 'Installation cancelled.'; exit 0 ;; esac
fi
"$@"
"#;

/// [`SCRIPT`] for Windows PowerShell 5.1 and later. Fixed text: the
/// completion file, the trust mode, the program and its command lines
/// arrive in the environment, never as source.
///
/// The program is started through `ProcessStartInfo` with a command line
/// Rust quoted ([`windows_command_line`]), never `& $program @args`:
/// Windows PowerShell 5.1 hands a native program its arguments with legacy
/// quoting (a spaced argument wrapped in quotes, inner quotes left bare), so
/// a target like `owner/x" "--flag` would arrive as two arguments.
#[cfg(windows)]
const SCRIPT_PS: &str = r#"$line = $env:CHIMAERA_ACTION_LINE
$result = 0
$run = $true
if ($env:CHIMAERA_ACTION_TRUST -eq 'grok-install') {
    Write-Output 'Grok plugins can run hooks, tools, and connections on this machine.'
    $answer = Read-Host ('Install and trust ' + $env:CHIMAERA_ACTION_SUBJECT + '? [y/N]')
    if ($answer -cmatch '^(y|Y|yes|YES)$') { $line = $env:CHIMAERA_ACTION_LINE_TRUST } else { Write-Output 'Installation cancelled.'; $run = $false }
}
if ($run) {
    try {
        $start = New-Object System.Diagnostics.ProcessStartInfo
        $start.FileName = $env:CHIMAERA_ACTION_PROGRAM
        $start.Arguments = $line
        $start.UseShellExecute = $false
        $child = [System.Diagnostics.Process]::Start($start)
        while (-not $child.WaitForExit(200)) { }
        $result = $child.ExitCode
    } catch {
        Write-Output $_.Exception.Message
        $result = 1
    }
}
Write-Output ''
if ($result -eq 0) {
    Write-Output 'Finished. Return to Extensions to check the result.'
    Write-Output 'Start a new agent session to load changed extensions.'
} else {
    Write-Output ('The agent command failed (exit ' + $result + '). Review its message above.')
}
Set-Content -NoNewline -Path $env:CHIMAERA_ACTION_DONE -Value '1'
if (-not [Console]::IsInputRedirected) { Write-Output ''; [void](Read-Host 'Press Enter to close') }
exit $result
"#;

/// The PTY argv that runs an action, and the environment it reads.
type ActionCommand = (Vec<String>, Vec<(String, String)>);

/// The PTY command that runs `bin args` as the action, and the environment
/// it reads. Unix: [`SCRIPT`] in bash, through the login shell.
#[cfg(unix)]
fn action_command(
    completion: &Path,
    trust: &str,
    bin: &Path,
    args: Vec<String>,
) -> Result<ActionCommand, &'static str> {
    let mut argv = vec![
        "/bin/bash".into(),
        "-c".into(),
        SCRIPT.into(),
        "chimaera-extension-action".into(),
        completion.display().to_string(),
        trust.to_string(),
        bin.display().to_string(),
    ];
    argv.extend(args);
    Ok((
        crate::launcher::wrap_login_shell(&crate::launcher::login_shell(), argv),
        Vec::new(),
    ))
}

/// Windows: [`SCRIPT_PS`], passed encoded so no quoting rule touches it.
/// An npm `.cmd` shim is replaced by the program it starts
/// (`launcher::unwrap_npm_shim`); a batch file that stays one runs under
/// `cmd.exe`, which re-parses its command line, so it gets every argument
/// quoted and none carrying what `cmd.exe` acts on inside quotes.
#[cfg(windows)]
fn action_command(
    completion: &Path,
    trust: &str,
    bin: &Path,
    args: Vec<String>,
) -> Result<ActionCommand, &'static str> {
    let powershell = chimaera_core::win::windows_powershell();
    let refused = chimaera_core::win::powershell_policy_refuses(&powershell.to_string_lossy());
    action_command_under(completion, trust, bin, args, refused)
}

/// What the action is told when a Group Policy allows only signed scripts.
#[cfg(windows)]
const POLICY_REFUSES: &str = "This computer's PowerShell policy allows only signed scripts, so this can't run in a terminal here. Run the agent's own command in a terminal instead.";

/// [`action_command`] with the policy's answer given. `policy_refuses`: a
/// Group Policy allows Windows PowerShell only signed scripts. [`SCRIPT_PS`]
/// is unsigned script text, and an encoded command is not what the policy
/// checks, so running it would step around the administrator's rule: the
/// action is refused with the reason instead.
#[cfg(windows)]
fn action_command_under(
    completion: &Path,
    trust: &str,
    bin: &Path,
    args: Vec<String>,
    policy_refuses: bool,
) -> Result<ActionCommand, &'static str> {
    if policy_refuses {
        return Err(POLICY_REFUSES);
    }
    let subject = args.last().cloned().unwrap_or_default();
    let mut command = vec![bin.display().to_string()];
    command.extend(args);
    let mut command = crate::launcher::unwrap_npm_shim(command);
    let program = command.remove(0);
    let batch = is_batch(Path::new(&program));
    let line = windows_command_line(&command, batch)?;
    command.push("--trust".into());
    let line_trust = windows_command_line(&command, batch)?;
    // Windows PowerShell by its System32 path, as the script is written
    // for: never a `powershell.exe` an earlier PATH folder holds.
    let argv = vec![
        chimaera_core::win::windows_powershell()
            .to_string_lossy()
            .into_owned(),
        "-NoProfile".to_string(),
        "-ExecutionPolicy".to_string(),
        "Bypass".to_string(),
        "-EncodedCommand".to_string(),
        chimaera_core::win::encoded_command(SCRIPT_PS),
    ];
    let env = vec![
        (
            "CHIMAERA_ACTION_DONE".to_string(),
            completion.display().to_string(),
        ),
        ("CHIMAERA_ACTION_TRUST".to_string(), trust.to_string()),
        ("CHIMAERA_ACTION_SUBJECT".to_string(), subject),
        ("CHIMAERA_ACTION_PROGRAM".to_string(), program),
        ("CHIMAERA_ACTION_LINE".to_string(), line),
        ("CHIMAERA_ACTION_LINE_TRUST".to_string(), line_trust),
    ];
    Ok((argv, env))
}

#[cfg(windows)]
fn is_batch(program: &Path) -> bool {
    program
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

/// `args` as the tail of a Windows command line, quoted the way the MSVC
/// runtime (and Rust, Go and node) split one back into the same arguments
/// (`chimaera_core::win::push_arg`). For a batch file (`batch`) every
/// argument is quoted, so `&`, `|`, `<`, `>`, `^` and parentheses stay
/// literal under `cmd.exe`, and one carrying what `cmd.exe` still acts on
/// inside quotes is refused: `"` ends the quoting, `%` and `!` expand, and a
/// line break ends the command there (the rest would be dropped, or run as
/// another command).
#[cfg(windows)]
fn windows_command_line(args: &[String], batch: bool) -> Result<String, &'static str> {
    let mut line = String::new();
    for arg in args {
        if batch && arg.contains(['"', '%', '!', '\r', '\n']) {
            return Err("This agent's launcher can't take that name on Windows.");
        }
        chimaera_core::win::push_arg(&mut line, arg, batch);
    }
    Ok(line)
}

pub(crate) async fn run(
    State(state): State<Arc<AppState>>,
    AxPath(ws): AxPath<String>,
    Json(body): Json<Action>,
) -> Response {
    let Some(workspace) = crate::lock(&state.workspaces).get(&ws) else {
        return not_found();
    };
    let Some(kind) = crate::operation::kind(&body.agent) else {
        return crate::plugins::bad_request("Unknown agent.");
    };
    let args = match crate::launcher::extension_action(kind, &body.action, body.target.as_deref()) {
        Ok(args) => args,
        Err(message) => return crate::plugins::bad_request(message),
    };
    // A terminal sign-in names one of the servers the last report listed as
    // needing one — never an arbitrary id typed into argv.
    if body.action == "login_connection" {
        let listed = state
            .probes
            .get(&format!("connections:{}:{ws}", body.agent))
            .and_then(|report| {
                report["connections"].as_array().map(|rows| {
                    rows.iter().any(|r| {
                        r["name"].as_str() == body.target.as_deref() && r["login_terminal"] == true
                    })
                })
            })
            .unwrap_or(false);
        if !listed {
            return crate::plugins::bad_request(
                "Check connections again, then sign in to a server that asks for it.",
            );
        }
    }
    let (bin, _, usage) = match bin_of(&state, kind).await {
        Ok(found) => found,
        Err(_) => return crate::plugins::bad_request("Install this agent first."),
    };
    let sid = crate::agents::fresh_session_id();
    let trust = if kind == AgentKind::Grok && body.action == "install_plugin" {
        "grok-install"
    } else {
        "native"
    };
    let prepare_state = state.clone();
    let prepare_sid = sid.clone();
    let prepare_ws = ws.clone();
    // Off the reactor: the command reads an npm shim on Windows.
    let prepared = tokio::task::spawn_blocking(move || {
        let completion = prepare_state.runtime_dir().join(format!(
            "extension-action-{}",
            chimaera_core::generate_token()
        ));
        let command = match action_command(&completion, trust, &bin, args) {
            Ok(command) => command,
            Err(refusal) => return Ok(Err(refusal)),
        };
        std::fs::File::create_new(&completion)?;
        let startup = crate::environment::job_startup_blocking();
        let prelude = crate::environment::materialize_prelude(
            &prepare_state,
            &prepare_sid,
            &prepare_ws,
            None,
            startup.as_deref(),
        );
        Ok::<_, std::io::Error>(Ok((completion, prelude, command)))
    })
    .await;
    let (completion, prelude, (command, action_env)) = match prepared {
        Ok(Ok(Ok(prepared))) => prepared,
        Ok(Ok(Err(refusal))) => return crate::plugins::bad_request(refusal),
        _ => return crate::plugins::bad_request("Couldn't prepare extension management."),
    };
    let mut env = crate::api::session_env(&state, &sid, "dark", prelude.as_deref());
    env.extend(action_env);
    // `bin` is the leased package path; detection (cached) judged the
    // activation path. agy's updater would rewrite that link mid-action.
    let managed = crate::launcher::detect(&state, kind, false).await.managed;
    env.extend(crate::runtimes::managed_agent_env(kind, managed));
    crate::shell_env::overlay(&mut env).await;
    crate::environment::overlay_prelude(prelude.as_deref(), &workspace.root, &mut env).await;
    let env_remove = crate::api::spawn_env_remove(&env);
    let result = state.sessions.spawn(chimaera_pty::SpawnOpts {
        cwd: workspace.root,
        name: Some(format!("{} extensions", body.agent)),
        cols: 100,
        rows: 28,
        command: Some(command),
        id: Some(sid.clone()),
        env,
        env_remove,
        scrollback: crate::lock(&state.settings).scrollback_lines(),
    });
    match result {
        Ok(info) => {
            crate::runtime_retention::watch(state.clone(), info.id.clone(), usage);
            crate::lock(&state.session_workspaces).insert(sid.clone(), ws);
            let watch = state.clone();
            tokio::spawn(async move {
                while watch.sessions.get(&sid).is_some_and(|s| s.alive) {
                    if tokio::fs::metadata(&completion)
                        .await
                        .is_ok_and(|m| m.len() > 0)
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                let _ = tokio::fs::remove_file(&completion).await;
                if let Some(path) = prelude {
                    let _ = tokio::fs::remove_file(path).await;
                }
                watch.probes.changed();
                watch.changes.notify_waiters();
            });
            state.changes.notify_waiters();
            Json(json!({"session_id":info.id})).into_response()
        }
        Err(_) => {
            let _ = tokio::fs::remove_file(completion).await;
            if let Some(path) = prelude {
                let _ = tokio::fs::remove_file(path).await;
            }
            crate::plugins::bad_request("Couldn't open the agent's extension manager.")
        }
    }
}

#[cfg(all(test, windows))]
mod command_line_tests {
    use super::windows_command_line;

    fn line(args: &[&str], batch: bool) -> Result<String, &'static str> {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        windows_command_line(&args, batch)
    }

    #[test]
    fn arguments_are_quoted_the_way_the_msvc_runtime_splits_them() {
        assert_eq!(
            line(&["plugin", "install", "a/b"], false).unwrap(),
            "plugin install a/b"
        );
        assert_eq!(line(&["x y", ""], false).unwrap(), r#""x y" """#);
        assert_eq!(
            line(&[r#"owner/x" "--flag"#], false).unwrap(),
            r#""owner/x\" \"--flag""#
        );
        assert_eq!(
            line(&[r"C:\dir with space\"], false).unwrap(),
            r#""C:\dir with space\\""#
        );
        assert_eq!(line(&[r#"a\"b"#], false).unwrap(), r#""a\\\"b""#);
        // Curly quotes are ordinary characters to the MSVC runtime.
        assert_eq!(line(&["a\u{201c}b"], false).unwrap(), "a\u{201c}b");
    }

    #[test]
    fn a_batch_file_gets_every_argument_quoted_and_nothing_cmd_expands() {
        assert_eq!(
            line(&["plugin", "a&b|c"], true).unwrap(),
            r#""plugin" "a&b|c""#
        );
        for refused in [r#"a"b"#, "%PATH%", "a!b", "a\nb", "a\rb", "a\r\n& calc"] {
            assert!(line(&["plugin", refused], true).is_err(), "{refused}");
        }
    }

    /// The refusal is shown as is: one space between words.
    #[test]
    fn the_policy_refusal_has_single_spaces() {
        assert!(!super::POLICY_REFUSES.contains("  "));
    }
}

/// The PowerShell wrapper starts the program with the command line Rust
/// quoted. The program is this test binary: run with the dump variable set,
/// [`argv_dump_fixture`] writes the arguments it received.
#[cfg(all(test, windows))]
mod windows_tests {
    use std::process::{Command, Stdio};

    const DUMP: &str = "CHIMAERA_TEST_ACTION_ARGV_DUMP";
    const FIXTURE: &str = "agent_probe::actions::windows_tests::argv_dump_fixture";

    #[test]
    #[ignore = "a fixture the wrapper test starts"]
    fn argv_dump_fixture() {
        if let Some(path) = std::env::var_os(DUMP) {
            let args: Vec<String> = std::env::args().collect();
            std::fs::write(path, serde_json::to_string(&args).unwrap()).unwrap();
        }
    }

    fn run(trust: &str, answer: &str, target: &str) -> (Vec<String>, String) {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-extension-action-{}",
            chimaera_core::generate_token()
        ));
        std::fs::create_dir(&root).unwrap();
        let done = root.join("done");
        let dump = root.join("argv.json");
        let exe = std::env::current_exe().unwrap();
        let args: Vec<String> = ["--ignored", "--exact", FIXTURE, "--", "plugin", "install"]
            .into_iter()
            .map(String::from)
            .chain([target.to_string()])
            .collect();
        let (argv, env) = super::action_command(&done, trust, &exe, args).unwrap();
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .envs(env)
            .env(DUMP, &dump)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        use std::io::Write as _;
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(answer.as_bytes()).unwrap();
        drop(stdin);
        assert!(child.wait().unwrap().success());
        let received = std::fs::read_to_string(&dump)
            .map(|text| serde_json::from_str(&text).unwrap())
            .unwrap_or_default();
        let done = std::fs::read_to_string(&done).unwrap();
        (received, done)
    }

    #[test]
    fn a_quoted_target_arrives_as_one_argument() {
        for target in [
            r#"owner/x" "--flag"#,
            "owner/x \u{201c}--flag\u{201d}",
            r"C:\dir with space\",
            "a&b|c",
        ] {
            let (received, done) = run("native", "", target);
            assert_eq!(done, "1");
            assert_eq!(
                received.last().map(String::as_str),
                Some(target),
                "{received:?}"
            );
            assert_eq!(
                &received[received.len() - 3..received.len() - 1],
                ["plugin", "install"]
            );
        }
    }

    #[test]
    fn a_grok_install_trusts_only_on_yes() {
        let (received, _) = run("grok-install", "yes\n", "owner/x y");
        assert_eq!(&received[received.len() - 2..], ["owner/x y", "--trust"]);
        let (received, done) = run("grok-install", "\n", "owner/x y");
        assert!(received.is_empty());
        assert_eq!(done, "1");
    }
}

// unix-only: the trust prompt is the bash script's; `windows_tests` above
// covers the PowerShell script's.
#[cfg(all(test, unix))]
mod tests {
    use super::SCRIPT;
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[test]
    fn grok_install_trust_requires_an_explicit_answer() {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-extension-trust-{}",
            chimaera_core::generate_token()
        ));
        std::fs::create_dir(&root).unwrap();
        for (answer, approved) in [("\n", false), ("no\n", false), ("yes\n", true)] {
            let mut child = Command::new("/bin/bash")
                .args(["-c", SCRIPT, "test"])
                .arg(root.join("done"))
                .args([
                    "grok-install",
                    "/bin/bash",
                    "-c",
                    "printf '%s' \"$*\" > \"$1\"",
                    "fixture",
                ])
                .arg(root.join("called"))
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(answer.as_bytes())
                .unwrap();
            assert!(child.wait().unwrap().success());
            assert_eq!(root.join("called").exists(), approved);
            if approved {
                assert!(std::fs::read_to_string(root.join("called"))
                    .unwrap()
                    .ends_with(" --trust"));
            }
            assert_eq!(std::fs::read_to_string(root.join("done")).unwrap(), "1");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
