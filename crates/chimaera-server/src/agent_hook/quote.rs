//! How a path is written into the `agent-hook` command line so that every
//! shell an agent may run it through reads the same word: `sh` on Unix; Git
//! Bash, `cmd.exe` and PowerShell on Windows.

/// Whether `cmd.exe` could read part of a written Windows line as a
/// variable: it expands `%NAME%` even inside double quotes, but only a NAME
/// that is set, and a lone `%` stays as it is. So the line is refused when
/// two `%` enclose a stretch with no `/` in it (`C:/Users/50%off%/…`): an
/// environment variable is never named with a slash, while each written
/// path starts with a drive or `//` and so puts one between its own `%` and
/// any other word's.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn cmd_would_expand(line: &str) -> bool {
    // The stretches between consecutive `%`: not the text before the first
    // one nor after the last, which nothing encloses.
    let mut enclosed: Vec<&str> = line.split('%').skip(1).collect();
    enclosed.pop();
    enclosed.iter().any(|stretch| !stretch.contains('/'))
}

/// One word of the settings `command`, quoted for the shell the agent runs
/// it through. Unix: single-quoted for `sh` (the one escape single quotes
/// need is closing, backslash-quoting, reopening).
#[cfg(unix)]
pub(super) fn shell_word(s: &str) -> Option<String> {
    Some(format!("'{}'", s.replace('\'', "'\\''")))
}

/// Windows: the agent may run the command through Git Bash, `cmd.exe`
/// (Node's `shell: true`) or PowerShell, and one string must mean the same
/// in all three (each case below checked live, in all three, with a console
/// and a GUI-subsystem executable). Backslashes become forward slashes (bash
/// would eat them; Windows takes either), and every run of characters other
/// than ASCII letters, digits and `/ : . _ - ~` is double-quoted where it
/// stands — never the whole word, since PowerShell reads a line that starts
/// with a quote as a string expression, not a command.
///
/// - A UNC path is written `//server/share/…`: Git Bash's argument
///   conversion leaves a leading `//` alone when a `/` follows the server.
///   A verbatim path (`\\?\C:\…`, `\\?\UNC\server\share\…`) is written as
///   the plain path it names; a device or volume path (`\\.\…`,
///   `\\?\Volume{…}\…`) can't be written.
/// - `!` is literal in all three: bash runs the command non-interactively,
///   without history expansion, and `cmd.exe` expands `!NAME!` only with
///   delayed expansion, which is off unless the registry turns it on.
/// - `$` is written only as the last character of its quoted run (followed
///   by a bare character or ending the word): bash and PowerShell expand
///   `$` inside double quotes, except before the closing quote. A `$` that
///   another quoted character follows (`$(`, `${`, `$ `) can't be.
/// - `%` is literal to bash and PowerShell; `cmd.exe` is judged on the whole
///   line ([`cmd_would_expand`]).
/// - A backtick (PowerShell's escape, even inside double quotes), a double
///   quote (`"`, or U+201C–U+201E, which PowerShell reads as one) and
///   control characters can't be written.
///
/// What can't be written is `None`: the caller leaves that settings entry
/// out, logged.
#[cfg(windows)]
pub(super) fn shell_word(s: &str) -> Option<String> {
    windows_word(s)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn windows_word(s: &str) -> Option<String> {
    let s = plain_windows_path(s)?;
    if s.is_empty()
        || s.chars().any(|c| {
            matches!(c, '"' | '`' | '\u{201C}' | '\u{201D}' | '\u{201E}') || c.is_control()
        })
    {
        return None;
    }
    let chars: Vec<char> = s.chars().map(|c| if c == '\\' { '/' } else { c }).collect();
    let bare = |i: usize| {
        let c = chars[i];
        c.is_ascii_alphanumeric() || matches!(c, '/' | ':' | '.' | '_' | '-') || (c == '~' && i > 0)
    };
    let mut out = String::with_capacity(chars.len() + 8);
    let mut quoted = false;
    for i in 0..chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() && !bare(i + 1) {
            return None;
        }
        if bare(i) == quoted {
            out.push('"');
            quoted = !quoted;
        }
        out.push(chars[i]);
    }
    if quoted {
        out.push('"');
    }
    Some(out)
}

/// `s` without a verbatim prefix, as the plain path it names, and checked
/// to be one of the two forms [`windows_word`] can write: a drive path
/// (or a relative one), or a UNC path with a server and a share.
#[cfg_attr(not(windows), allow(dead_code))]
fn plain_windows_path(s: &str) -> Option<std::borrow::Cow<'_, str>> {
    use std::borrow::Cow;
    let is_sep = |c: char| c == '\\' || c == '/';
    let s = match s.strip_prefix(r"\\?\") {
        None => Cow::Borrowed(s),
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => Cow::Borrowed(rest),
        Some(rest) => match rest.get(..4) {
            Some(unc) if unc.eq_ignore_ascii_case(r"UNC\") => {
                Cow::Owned(format!(r"\\{}", &rest[4..]))
            }
            _ => return None,
        },
    };
    let mut chars = s.chars();
    if chars.next().is_some_and(is_sep) && chars.next().is_some_and(is_sep) {
        // `\\server\share\…`: never `\\.\` (a device), never without a share.
        let mut parts = s[2..].split(is_sep);
        let server = parts.next().unwrap_or_default();
        let share = parts.next().unwrap_or_default();
        if server.is_empty() || server == "." || server == "?" || share.is_empty() {
            return None;
        }
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::super::{command_for, Mode};
    use super::*;
    use std::path::Path;

    /// Windows: one string for Git Bash, `cmd.exe` and PowerShell. Only the
    /// characters that need it are quoted, in place; what some shell would
    /// still expand inside quotes is refused.
    #[test]
    fn windows_words_mean_the_same_in_every_shell() {
        assert_eq!(
            windows_word(r"C:\Program Files\chimaera\chimaera.exe").as_deref(),
            Some(r#"C:/Program" "Files/chimaera/chimaera.exe"#)
        );
        assert_eq!(
            windows_word(r"C:\Users\ADMINI~1\AppData\Local\chimaera\run\agents\s-1-statusline.hdr")
                .as_deref(),
            Some("C:/Users/ADMINI~1/AppData/Local/chimaera/run/agents/s-1-statusline.hdr")
        );
        assert_eq!(
            windows_word(r"C:\Users\o'brien (x)\a&b,c.exe").as_deref(),
            Some(r#"C:/Users/o"'"brien" ("x")"/a"&"b","c.exe"#)
        );
        assert_eq!(
            windows_word(r"\\?\C:\x y\c.exe").as_deref(),
            Some(r#"C:/x" "y/c.exe"#)
        );
        // Non-ASCII is quoted: PowerShell splits on Unicode spaces.
        assert_eq!(
            windows_word("C:\\Users\\José\\c.exe").as_deref(),
            Some("C:/Users/Jos\"é\"/c.exe")
        );
        // UNC, plain or verbatim: `//server/share/…`, which Git Bash leaves be.
        assert_eq!(
            windows_word(r"\\files\home\me\run\s-1.hdr").as_deref(),
            Some("//files/home/me/run/s-1.hdr")
        );
        assert_eq!(
            windows_word(r"\\?\UNC\files\home\a b\chimaera.exe").as_deref(),
            Some(r#"//files/home/a" "b/chimaera.exe"#)
        );
        // `!` and `%` are quoted like any other; `$` only as the last of its
        // quoted run.
        assert_eq!(
            windows_word(r"C:\Users\we!rd 50%\my$tuff\end$\c.exe").as_deref(),
            Some(r#"C:/Users/we"!"rd" "50"%"/my"$"tuff/end"$"/c.exe"#)
        );
        assert_eq!(windows_word(r"C:\a$").as_deref(), Some(r#"C:/a"$""#));
        // The pinned copy (`pin`): a build id's `.` and `-` stay bare.
        assert_eq!(
            windows_word(
                r"C:\Users\O'Brien Smith\.chimaera\builds\5f3c2a1-dirty.1783438290\chimaera.exe"
            )
            .as_deref(),
            Some(
                r#"C:/Users/O"'"Brien" "Smith/.chimaera/builds/5f3c2a1-dirty.1783438290/chimaera.exe"#
            )
        );
        for refused in [
            r"C:\a$(b)\c.exe",
            r"C:\a${b}\c.exe",
            r"C:\a$ b\c.exe",
            r"C:\a`b\c.exe",
            r#"C:\a"b\c.exe"#,
            "C:\\a\u{201C}b\\c.exe",
            "C:\\a\u{201D}b\\c.exe",
            "C:\\a\u{201E}b\\c.exe",
            "C:\\a\nb",
            r"\\.\pipe\chimaera",
            r"\\?\Volume{0b1c}\c.exe",
            r"\\?\GLOBALROOT\Device\x",
            r"\\server",
            r"\\server\",
            "",
        ] {
            assert_eq!(windows_word(refused), None, "{refused:?}");
        }
    }

    /// `cmd.exe` expands `%NAME%` even inside quotes: two `%` with no `/`
    /// between them refuse the whole Windows line; a lone `%`, or `%`s
    /// in different path components, are kept.
    #[test]
    fn a_percent_pair_cmd_would_expand_is_refused() {
        assert!(!cmd_would_expand(
            r#"C:/Users/50"%"/c.exe agent-hook statusline --header C:/Users/50"%"/s.hdr"#
        ));
        assert!(!cmd_would_expand("C:/a/c.exe --header C:/b/s.hdr"));
        assert!(cmd_would_expand(r#"C:/Users/50"%"off"%"/c.exe"#));
        assert!(cmd_would_expand(r#"C:/a/b"%%"/c.exe"#));
        let exe = Path::new(r"C:\Users\50%PATH%\chimaera.exe");
        let header = Path::new(r"C:\run\s-1-statusline.hdr");
        let line = command_for(exe, Mode::StatusLine, 1, "s-1", header, None);
        assert_eq!(line.is_none(), cfg!(windows), "{line:?}");
    }
}
