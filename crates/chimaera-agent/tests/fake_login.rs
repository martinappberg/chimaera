//! The `fake-login` stand-in keeps the promise its live checks rely on: like
//! the real CLIs, a login refuses a stdin that isn't a terminal, and status
//! commands answer from what a login landed.
#![allow(
    clippy::disallowed_methods,
    reason = "integration tests spawn under the test runner's console"
)]

use std::process::{Command, Stdio};

const FAKE: &str = env!("CARGO_BIN_EXE_fake-login");

fn fake(state: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(FAKE)
        .args(args)
        .env("FAKE_LOGIN_STATE", state)
        .stdin(Stdio::piped())
        .output()
        .expect("run fake-login")
}

#[test]
fn a_login_refuses_a_piped_stdin_and_status_reads_the_landed_state() {
    let state = chimaera_core::test_support::temp_path("chimaera-fake-login-state");
    for login in [
        &["auth", "login"][..],
        &["login", "--no-browser"],
        &["mcp", "login", "--no-browser", "--", "fakesrv"],
    ] {
        let out = fake(&state, login);
        assert_eq!(out.status.code(), Some(2), "{login:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("Raw mode is not supported"));
    }
    let status = fake(&state, &["auth", "status", "--json"]);
    assert_eq!(
        String::from_utf8_lossy(&status.stdout).trim(),
        "{\"loggedIn\": false}"
    );
    let list = fake(&state, &["mcp", "list"]);
    assert!(String::from_utf8_lossy(&list.stdout)
        .contains("fakesrv: https://mcp.fake.test/mcp (HTTP) - ! Needs authentication"));
    assert_eq!(fake(&state, &["models"]).status.code(), Some(1));
    let print = fake(&state, &["-p", "/skills"]);
    assert_eq!(print.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&print.stderr).contains("Run 'agy login'"));
    assert!(
        String::from_utf8_lossy(&fake(&state, &["mcp", "login", "--help"]).stdout)
            .contains("--no-browser")
    );

    std::fs::create_dir_all(&state).unwrap();
    for landed in ["claude-auth", "agy-auth", "claude-mcp-fakesrv"] {
        std::fs::write(state.join(landed), "signed in\n").unwrap();
    }
    let status = fake(&state, &["auth", "status", "--json"]);
    assert_eq!(
        String::from_utf8_lossy(&status.stdout).trim(),
        "{\"loggedIn\": true}"
    );
    assert!(String::from_utf8_lossy(&fake(&state, &["mcp", "list"]).stdout).contains("Connected"));
    let models = fake(&state, &["models"]);
    assert!(models.status.success());
    assert!(String::from_utf8_lossy(&models.stdout).contains('\t'));
}
