//! What the one ssh runs before it is a relay: a POSIX `sh` script that finds
//! a chimaera binary able to speak this client's relay protocol, takes one on
//! its stdin when the host has none, and `exec`s it.
//!
//! The script talks in single marked lines so the client can tell them from
//! whatever a login profile prints first:
//!
//! - `chimaera-relay-bootstrap ready`: the next byte is the relay's `HELLO`.
//! - `chimaera-relay-bootstrap need <uname -s> <uname -m> <bin|side>`: send a
//!   size line and that many bytes of a chimaera built for that machine. The
//!   last word says where it will be installed: as the binary itself, or
//!   beside the build already there.
//! - `chimaera-relay-bootstrap fail <why>`: it gave up.
//!
//! The client sends nothing until it has read `ready` (or `need`), so the
//! shell can never read bytes meant for the relay.

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt};

use super::frame::{PROTOCOL_MAX, PROTOCOL_MIN};

/// Starts every line the script means for the client.
pub const MARK: &str = "chimaera-relay-bootstrap";

/// The first word of `chimaera relay --probe`'s answer.
pub const PROBE_WORD: &str = "chimaera-relay";

/// The last word of a `need` line: where what is sent will be installed. At
/// the binary's own path (nothing was there), or beside the build that is
/// ([`side_path`]).
const AT_BIN: &str = "bin";
const AT_SIDE: &str = "side";

/// Where the script installs a relay copy when `bin` holds another build.
pub fn side_path(bin: &str) -> String {
    format!("{bin}-relay")
}

/// How much a login profile may print before the first marked line. Past it
/// the output is not a greeting but a stream of something else.
const MAX_NOISE: u64 = 1024 * 1024;

/// What `chimaera relay --probe` prints: the protocol range this binary
/// speaks, for the script's integer comparison.
pub fn probe_line() -> String {
    format!("{PROBE_WORD} {PROTOCOL_MIN} {PROTOCOL_MAX}")
}

/// The bootstrap script for the binary at `bin` (a `$HOME`-anchored path the
/// remote shell expands). One line, like every remote command here: it rides
/// inside `sh -c '…'` under whatever login shell the account has.
///
/// The binary is installed at `bin` when nothing is there, so the connect
/// that follows finds its daemon binary in place; beside it ([`side_path`])
/// when another build is there, because replacing the daemon's binary is the
/// connect flow's decision, not the relay's. The `need` line says which, so
/// the connect knows whether its binary is in place.
///
/// The copy arrives in `<target>.new.<node>.<pid>`: login nodes share a home,
/// and a pid alone can repeat across them. The node is `uname -n` with every
/// character but `[A-Za-z0-9_-]` made `_` (no dots, so the name splits at its
/// last one), at most 64 bytes.
pub fn script(bin: &str) -> String {
    script_for(bin, PROTOCOL_MIN, PROTOCOL_MAX)
}

fn script_for(bin: &str, min: u16, max: u16) -> String {
    format!(
        "M={MARK}; b={bin}; s=$b-relay; \
         ok() {{ v=$(\"$1\" relay --probe </dev/null 2>/dev/null) || return 1; set -- $v; \
         [ \"$1\" = {PROBE_WORD} ] && [ \"$3\" -ge {min} ] 2>/dev/null && [ \"$2\" -le {max} ] 2>/dev/null; }}; \
         say() {{ printf '\\n%s %s\\n' \"$M\" \"$1\"; }}; \
         one() {{ printf %s \"$1\" | tr '\\n' ' ' | head -c 200; }}; \
         if ok \"$b\"; then rm -f \"$s\"; say ready; exec \"$b\" relay; fi; \
         if ok \"$s\"; then say ready; exec \"$s\" relay; fi; \
         t=$b; w={AT_BIN}; if [ -e \"$b\" ]; then t=$s; w={AT_SIDE}; fi; \
         h=$(printf %s \"$(uname -n 2>/dev/null)\" | tr -c 'A-Za-z0-9_-' _ | head -c 64); \
         n=$t.new.${{h:-node}}.$$; \
         say \"need $(uname -sm) $w\"; \
         IFS= read -r z || exit 1; \
         case \"$z\" in ''|*[!0-9]*) say 'fail no chimaera was sent'; exit 1;; esac; \
         e=$( {{ mkdir -p \"${{t%/*}}\" && head -c \"$z\" > \"$n\"; }} 2>&1 ) \
         || {{ rm -f \"$n\"; e=$(one \"$e\"); say \"fail could not write $t${{e:+: $e}}\"; exit 1; }}; \
         g=$(wc -c < \"$n\" | tr -d ' '); \
         if [ \"$g\" != \"$z\" ]; then rm -f \"$n\"; say \"fail copied $g of $z bytes\"; exit 1; fi; \
         chmod +x \"$n\"; \
         if ok \"$n\"; then :; else e=$(one \"$(\"$n\" relay --probe </dev/null 2>&1)\"); rm -f \"$n\"; \
         say \"fail the chimaera copied to this host does not run on it${{e:+: $e}}\"; exit 1; fi; \
         mv -f \"$n\" \"$t\" || {{ rm -f \"$n\"; say \"fail could not install $t\"; exit 1; }}; \
         say ready; exec \"$t\" relay"
    )
}

/// Tests only: run `cmd` (the bootstrap, however it is wrapped) the way the
/// client drives it. `before` goes in at once (a size line and a binary, the
/// answer to `need`), `after_ready` only once the `ready` line is out, and
/// then stdin closes; returns everything it printed. Queuing the relay's
/// bytes behind the binary would lose them where `head -c` reads stdin
/// through stdio and buffers past its count (BSD's, on macOS).
#[cfg(all(test, unix))]
pub(crate) fn run_like_the_client(
    mut cmd: std::process::Command,
    before: &[u8],
    after_ready: &[u8],
) -> Vec<u8> {
    use std::io::{BufRead, Read, Write};
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the bootstrap");
    let mut input = child.stdin.take().unwrap();
    input.write_all(before).unwrap();
    let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
    let ready = format!("{MARK} ready");
    let mut out = Vec::new();
    loop {
        let start = out.len();
        if output.read_until(b'\n', &mut out).unwrap() == 0 {
            break;
        }
        if String::from_utf8_lossy(&out[start..]).trim() == ready {
            input.write_all(after_ready).unwrap();
            break;
        }
    }
    drop(input);
    output.read_to_end(&mut out).unwrap();
    child.wait().unwrap();
    out
}

/// One marked line from the script.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Ready,
    /// The host has no usable chimaera: `uname -s` and `uname -m`, lowercase,
    /// and whether what is sent will be installed beside another build
    /// ([`side_path`]) instead of as the binary itself.
    Need {
        os: String,
        arch: String,
        beside: bool,
    },
    Fail(String),
}

fn parse(line: &str) -> Option<Step> {
    let rest = line.trim().strip_prefix(MARK)?.trim();
    let (word, tail) = rest.split_once(' ').unwrap_or((rest, ""));
    match word {
        "ready" => Some(Step::Ready),
        "need" => {
            let tail = tail.to_lowercase();
            let mut parts = tail.split_whitespace();
            Some(Step::Need {
                os: parts.next()?.to_string(),
                arch: parts.next()?.to_string(),
                // Anything but "the binary's own place" reads as beside it:
                // the connect then installs its binary itself, which is
                // always right.
                beside: parts.next() != Some(AT_BIN),
            })
        }
        "fail" => Some(Step::Fail(tail.trim().to_string())),
        _ => None,
    }
}

/// Read up to the script's next marked line, skipping anything else (a login
/// banner, an echoing rc file). An error means the connection ended first or
/// printed too much to be a greeting; the caller reads ssh's stderr for why.
///
/// Reads through `reader`'s own buffer and never past the line's newline, so
/// the relay's first frame is still there for the caller.
pub async fn next_step<R>(reader: &mut R) -> Result<Step, String>
where
    R: AsyncBufRead + Unpin,
{
    let mut budget = MAX_NOISE;
    loop {
        let mut line = Vec::new();
        let read = (&mut *reader)
            .take(budget)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|e| format!("the connection failed before the relay started: {e}"))?;
        if read == 0 {
            return Err("the connection closed before the relay started".to_string());
        }
        budget -= read as u64;
        if line.last() != Some(&b'\n') {
            return Err(if budget == 0 {
                "the host printed too much before the relay started".to_string()
            } else {
                "the connection closed before the relay started".to_string()
            });
        }
        if let Some(step) = parse(&String::from_utf8_lossy(&line)) {
            return Ok(step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marked_lines_parse_and_noise_does_not() {
        assert_eq!(parse("chimaera-relay-bootstrap ready\n"), Some(Step::Ready));
        assert_eq!(
            parse("chimaera-relay-bootstrap need Linux x86_64\r\n"),
            Some(Step::Need {
                os: "linux".into(),
                arch: "x86_64".into(),
                beside: true
            })
        );
        // Where the copy goes rides the line; only "bin" is the binary's
        // own place.
        for (line, beside) in [
            ("chimaera-relay-bootstrap need Linux x86_64 bin", false),
            ("chimaera-relay-bootstrap need Linux x86_64 side", true),
            ("chimaera-relay-bootstrap need Linux x86_64 elsewhere", true),
        ] {
            assert!(
                matches!(parse(line), Some(Step::Need { beside: b, .. }) if b == beside),
                "{line}"
            );
        }
        assert_eq!(
            parse("chimaera-relay-bootstrap fail copied 3 of 9 bytes"),
            Some(Step::Fail("copied 3 of 9 bytes".into()))
        );
        assert_eq!(parse("Welcome to login.example.edu"), None);
        assert_eq!(parse("chimaera-relay-bootstrap"), None);
        assert_eq!(parse("chimaera-relay-bootstrap need Linux"), None);
    }

    #[tokio::test]
    async fn a_banner_before_the_marker_is_skipped_and_the_frame_after_it_is_left() {
        let bytes =
            b"Last login: yesterday\n\xff\xfe binary junk\n\nchimaera-relay-bootstrap ready\nFRAME";
        let mut reader = tokio::io::BufReader::new(&bytes[..]);
        assert_eq!(next_step(&mut reader).await, Ok(Step::Ready));
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, b"FRAME");
    }

    #[tokio::test]
    async fn an_end_or_a_flood_before_the_marker_is_an_error() {
        let mut reader = tokio::io::BufReader::new(&b"motd\nno newline"[..]);
        let err = next_step(&mut reader).await.unwrap_err();
        assert!(err.contains("closed before the relay started"), "{err}");

        let flood = vec![b'x'; MAX_NOISE as usize + 10];
        let mut reader = tokio::io::BufReader::new(&flood[..]);
        let err = next_step(&mut reader).await.unwrap_err();
        assert!(err.contains("too much"), "{err}");
    }

    /// A stand-in `chimaera`: answers `relay --probe` with `range`, and as a
    /// "relay" prints which file it is and echoes one line of stdin, which
    /// shows the bytes after the binary were left for it.
    #[cfg(unix)]
    fn fake_chimaera(range: &str) -> String {
        format!(
            "#!/bin/sh\nif [ \"$2\" = --probe ]; then echo '{PROBE_WORD} {range}'; exit 0; fi\n\
             echo \"relay:$0\"; IFS= read -r line; echo \"got:$line\"\n"
        )
    }

    #[cfg(unix)]
    fn write_exe(path: &std::path::Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Run the script under `sh` with `stdin`, returning its stdout.
    #[cfg(unix)]
    fn run(script: &str, stdin: &[u8]) -> String {
        use std::io::Write;
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin).unwrap();
        let out = child.wait_with_output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    // The script is POSIX sh run on the remote; these run it for real.
    #[cfg(unix)]
    #[test]
    fn an_installed_binary_that_speaks_our_range_is_execed_untouched() {
        let dir = chimaera_core::test_support::temp_path("chimaera-relay-boot-ok");
        let bin = dir.join("bin/chimaera");
        write_exe(&bin, &fake_chimaera("1 1"));
        // A leftover relay copy is removed once the main binary serves.
        write_exe(&dir.join("bin/chimaera-relay"), &fake_chimaera("1 1"));
        let out = run(&script_for(bin.to_str().unwrap(), 1, 1), b"hello\n");
        assert!(
            out.contains(&format!("{MARK} ready\nrelay:{}", bin.display())),
            "{out}"
        );
        assert!(out.contains("got:hello"), "{out}");
        assert!(!dir.join("bin/chimaera-relay").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_binary_is_taken_from_stdin_and_installed_as_the_daemon_binary() {
        let dir = chimaera_core::test_support::temp_path("chimaera-relay-boot-new");
        let bin = dir.join("bin/chimaera");
        let body = fake_chimaera("1 1");
        let mut stdin = format!("{}\n", body.len()).into_bytes();
        stdin.extend_from_slice(body.as_bytes());
        let mut sh = std::process::Command::new("sh");
        sh.arg("-c").arg(script_for(bin.to_str().unwrap(), 1, 1));
        let out = run_like_the_client(sh, &stdin, b"after\n");
        let out = String::from_utf8_lossy(&out);
        // It says the copy becomes the binary itself.
        let need = out.lines().find(|l| l.contains(" need ")).unwrap_or("");
        assert!(
            matches!(parse(need), Some(Step::Need { beside: false, .. })),
            "{out}"
        );
        assert!(
            out.contains(&format!("{MARK} ready\nrelay:{}", bin.display())),
            "{out}"
        );
        // Exactly the announced bytes were taken: what follows `ready` is
        // the relay's.
        assert!(out.contains("got:after"), "{out}");
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), body);
        assert!(std::fs::read_dir(dir.join("bin")).unwrap().count() == 1);
    }

    #[cfg(unix)]
    #[test]
    fn an_older_binary_gets_a_relay_copy_beside_it_and_keeps_its_own_file() {
        let dir = chimaera_core::test_support::temp_path("chimaera-relay-boot-old");
        let bin = dir.join("bin/chimaera");
        // Three shapes of "cannot relay for us": no `relay` at all, a range
        // below ours, a range above ours.
        for old in [
            "#!/bin/sh\necho 'error: unrecognized subcommand' >&2; exit 2\n".to_string(),
            fake_chimaera("1 1"),
            fake_chimaera("4 5"),
        ] {
            let _ = std::fs::remove_dir_all(&dir);
            write_exe(&bin, &old);
            let body = fake_chimaera("2 3");
            let mut stdin = format!("{}\n", body.len()).into_bytes();
            stdin.extend_from_slice(body.as_bytes());
            stdin.extend_from_slice(b"x\n");
            let out = run(&script_for(bin.to_str().unwrap(), 2, 3), &stdin);
            let side = std::path::PathBuf::from(side_path(bin.to_str().unwrap()));
            assert!(out.contains(&format!("relay:{}", side.display())), "{out}");
            // It says so: the connect must still install its own binary.
            let need = out.lines().find(|l| l.contains(" need ")).unwrap_or("");
            assert!(
                matches!(parse(need), Some(Step::Need { beside: true, .. })),
                "{out}"
            );
            assert_eq!(std::fs::read_to_string(&bin).unwrap(), old);
            // The next connect finds the copy and sends nothing.
            let out = run(&script_for(bin.to_str().unwrap(), 2, 3), b"y\n");
            assert!(!out.contains("need"), "{out}");
            assert!(out.contains("got:y"), "{out}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_short_or_broken_copy_is_removed_and_reported() {
        let dir = chimaera_core::test_support::temp_path("chimaera-relay-boot-bad");
        let bin = dir.join("bin/chimaera");
        // Fewer bytes than announced, then end of input.
        let out = run(&script_for(bin.to_str().unwrap(), 1, 1), b"100\nshort");
        assert!(
            out.contains(&format!("{MARK} fail copied 5 of 100 bytes")),
            "{out}"
        );
        // A file that is not a chimaera for this machine.
        let out = run(&script_for(bin.to_str().unwrap(), 1, 1), b"4\njunk");
        assert!(out.contains("does not run on it"), "{out}");
        // No size at all.
        let out = run(&script_for(bin.to_str().unwrap(), 1, 1), b"\n");
        assert!(out.contains("fail no chimaera was sent"), "{out}");
        assert!(!bin.exists());
        // Nowhere to write it: the reason the host gave rides the line.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("blocker"), "a file, not a folder").unwrap();
        let under = dir.join("blocker/bin/chimaera");
        let out = run(&script_for(under.to_str().unwrap(), 1, 1), b"4\njunk");
        let said = out
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{MARK} fail could not write ")))
            .unwrap_or_else(|| panic!("{out}"));
        let (path, why) = said.split_once(": ").unwrap_or_else(|| panic!("{said}"));
        assert_eq!(path, under.to_str().unwrap());
        assert!(!why.trim().is_empty(), "{said}");
        std::fs::remove_file(dir.join("blocker")).unwrap();
        let left: Vec<_> = std::fs::read_dir(dir.join("bin"))
            .map(|d| d.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");
    }
}
