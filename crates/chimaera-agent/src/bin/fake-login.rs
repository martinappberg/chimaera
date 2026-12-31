//! A scripted stand-in for agent CLIs' sign-in surfaces, so the daemon's
//! sign-in flows can be tested and driven live without an account, a
//! network or a bill. Point an agent's custom executable at it.
//!
//! Like the real CLIs (`agy login` alone also reads a pipe; this one is
//! stricter), every login refuses to run unless its stdin is a
//! terminal (a pipe gets an error and exit 2): that is what the daemon's
//! pty and ConPTY transports exist for. A login prints its page, waits for
//! the pasted code (or callback URL) on one line, and exits 0 when it is
//! right, 1 when it is not.
//!
//! Claude (`claude …`): `--version`; `auth status --json` (`{"loggedIn"}`);
//! `auth login` (a claude.ai page, then the code); `mcp list` (one server,
//! `fakesrv`, needing authentication until its login lands); `mcp login
//! --help` (offers `--no-browser`); `mcp login --no-browser -- <name>`
//! (stdin AND stdout must be terminals, like Claude's callback prompt; a
//! page, then the callback URL carrying `code=`).
//! Antigravity (`agy …`): `models` (a tab-separated model once signed in,
//! else "Please sign in", exit 1); `login --no-browser` (an
//! accounts.google.com page, then the code); `-p …` (signed out, it refuses
//! and names `agy login`, like 1.6.6).
//!
//! The expected code is `FAKE_LOGIN_CODE` (default `fake-code`). What a
//! login lands is a file in `FAKE_LOGIN_STATE` (a folder; default the
//! folder this program is in), so later status calls see it.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

fn state_dir() -> PathBuf {
    std::env::var_os("FAKE_LOGIN_STATE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(PathBuf::from))
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

fn landed(name: &str) -> bool {
    state_dir().join(name).exists()
}

fn land(name: &str) {
    let dir = state_dir();
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join(name), b"signed in\n").expect("write the login state");
}

/// The real CLIs' refusal of a piped stdin (and, for a callback prompt,
/// stdout).
fn require_terminal(stdout_too: bool) {
    if !std::io::stdin().is_terminal() || (stdout_too && !std::io::stdout().is_terminal()) {
        eprintln!("Error: Raw mode is not supported on the current process.stdin");
        std::process::exit(2);
    }
}

/// A long page URL, so a console that wraps at its width would break it.
fn page(host_path: &str) -> String {
    let state: String = (0..48).map(|i| format!("{i:02x}")).collect();
    format!(
        "https://{host_path}?code=true&client_id=00000000-fake-4000-8000-000000000000\
         &response_type=code&redirect_uri=https%3A%2F%2Fconsole.fake.test%2Foauth%2Fcode%2Fcallback\
         &scope=org%3Acreate_api_key+user%3Aprofile+user%3Ainference+user%3Asessions\
         &code_challenge={state}{state}&code_challenge_method=S256&state={state}"
    )
}

fn read_line(prompt: &str) -> String {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim().to_string()
}

fn expected_code() -> String {
    std::env::var("FAKE_LOGIN_CODE").unwrap_or_else(|_| "fake-code".into())
}

fn code_login(url: &str, prompt: &str, state: &str) -> ! {
    require_terminal(false);
    println!("Browser didn't open? Use the url below to sign in:\n\n{url}\n");
    let code = read_line(prompt);
    if code == expected_code() {
        land(state);
        println!("Login successful.");
        std::process::exit(0);
    }
    println!("OAuth error: Invalid code");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--version"] => println!("2.1.999 (Claude Code)"),
        ["auth", "status", ..] => {
            println!("{{\"loggedIn\": {}}}", landed("claude-auth"));
        }
        ["auth", "login", ..] => code_login(
            &page("claude.ai/oauth/authorize"),
            "Paste code here if prompted > ",
            "claude-auth",
        ),
        ["mcp", "list", ..] => {
            let status = if landed("claude-mcp-fakesrv") {
                "\u{2714} Connected"
            } else {
                "! Needs authentication"
            };
            println!("Checking MCP server health\u{2026}\n");
            println!("fakesrv: https://mcp.fake.test/mcp (HTTP) - {status}");
        }
        ["mcp", "login", "--help"] => {
            println!("Usage: claude mcp login [options] <name>\n\nOptions:\n  --no-browser  Print the authorization URL instead of opening a browser");
        }
        ["mcp", "login", "--no-browser", "--", name] => {
            require_terminal(true);
            println!(
                "Visit this URL to authorize:\n {}\n",
                page("mcp.fake.test/oauth/authorize")
            );
            let callback = read_line("Paste the callback URL from your browser: ");
            if callback.starts_with("http") && callback.contains("code=") {
                land(&format!("claude-mcp-{name}"));
                println!("Authentication successful.");
                std::process::exit(0);
            }
            println!("Authentication failed: no authorization code in the callback.");
            std::process::exit(1);
        }
        ["models", ..] => {
            if landed("agy-auth") {
                println!("gemini-fake\tFake model");
            } else {
                eprintln!("Please sign in to continue.");
                std::process::exit(1);
            }
        }
        ["login", "--no-browser"] => code_login(
            &page("accounts.google.com/o/oauth2/v2/auth"),
            "Paste the authorization code (or full callback URL) and press Enter: ",
            "agy-auth",
        ),
        ["-p", ..] if !landed("agy-auth") => {
            eprintln!(
                "Error: authentication required. Run 'agy login' or 'agy' to log in, then retry."
            );
            std::process::exit(1);
        }
        other => {
            eprintln!("fake-login: unknown command {other:?}");
            std::process::exit(64);
        }
    }
}
