//! What a plugin can do, derived from its manifest: the one list the card
//! shows, the trust prompt asks about, and the host enforces. Design:
//! docs/design/plugin-platform-plan.md §1 ("Capabilities").
//!
//! - **Atoms.** Each capability is one atom, a short JSON array such as
//!   `["access","files","read"]` or `["agent-tool","knowledge_search"]`. A plugin's
//!   capabilities are the set of its atoms; "asks for more" is set
//!   difference, "covered" is subset.
//! - **The digest** is the SHA-256 of the sorted atoms under a version line.
//!   A kind of atom added later (screens, programs, downloads) changes no
//!   digest of a plugin that doesn't use it: absent means no atom.
//! - **`[access]`** names the three reads a 0.1 plugin could make without
//!   saying so. A 0.1 manifest without it is read as exactly what 0.1
//!   allowed (files, the Timeline with notes, sessions); from 0.2 on an
//!   absent key means none. `hostfns` enforces it on every call. From 0.5
//!   `writes` names the document packages it may change (`may_write`): one
//!   `write` atom per pattern, sandboxed.
//! - **The tier** follows the atoms, never the author's word: a plugin that
//!   runs or downloads a program, or downloads a data pack (0.6, one `data`
//!   atom per pack; see `PRIVILEGED_KINDS` for why), is privileged.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{json, Value};

use super::Manifest;

/// Bumped only if the atom grammar itself changes meaning (never for a new
/// kind of atom).
const DIGEST_VERSION: &str = "chimaera-caps/1";

/// `[access] files`.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FilesAccess {
    None,
    Read,
}

/// `[access] timeline`, ordered: `notes` includes `read`.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TimelineAccess {
    None,
    Read,
    Notes,
}

/// `[access] sessions`.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SessionsAccess {
    None,
    Read,
}

/// `[access]` as written; a key left out takes the API version's default.
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct AccessDecl {
    #[serde(default)]
    files: Option<FilesAccess>,
    #[serde(default)]
    timeline: Option<TimelineAccess>,
    #[serde(default)]
    sessions: Option<SessionsAccess>,
    /// `writes` (0.5): glob patterns of the documents it may change through
    /// `package-write`. Sorted when the manifest is parsed (`normalise`), so
    /// two manifests that list the same patterns compare equal in
    /// `same_behaviour`: the order means nothing (`may_write` asks whether
    /// any pattern matches).
    #[serde(default)]
    writes: Vec<String>,
}

/// What a plugin may read through the host, resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Access {
    pub(crate) files: FilesAccess,
    pub(crate) timeline: TimelineAccess,
    pub(crate) sessions: SessionsAccess,
}

impl Access {
    /// Nothing: an instance made before its manifest was known never reads.
    pub(crate) const NONE: Access = Access {
        files: FilesAccess::None,
        timeline: TimelineAccess::None,
        sessions: SessionsAccess::None,
    };

    /// What a manifest that says nothing may do: a 0.1 plugin keeps exactly
    /// what 0.1 let it do without saying (now shown on its card); a later
    /// API gets nothing it didn't declare.
    fn implied(api: &str) -> Access {
        if api == "0.1" {
            Access {
                files: FilesAccess::Read,
                timeline: TimelineAccess::Notes,
                sessions: SessionsAccess::Read,
            }
        } else {
            Access::NONE
        }
    }

    pub(crate) fn of(m: &Manifest) -> Access {
        let base = Access::implied(&m.api);
        Access {
            files: m.access.files.unwrap_or(base.files),
            timeline: m.access.timeline.unwrap_or(base.timeline),
            sessions: m.access.sessions.unwrap_or(base.sessions),
        }
    }
}

/// The document kinds a `writes` pattern may name: macro-free Office Open
/// XML packages, lowercase, without the dot. Closed on purpose: a `.jar`,
/// `.whl` or `.xpi` is a zip too, and a write must never make a file
/// something runs. A macro-enabled kind (`pptm`, `docm`, `xlsm`) is left
/// out for the same reason.
///
/// Only PowerPoint's kinds, deliberately and reversibly: a write must never
/// land on a file a person has open, and the host knows a file is open
/// (`holds`) only for the app whose owner file was measured, PowerPoint
/// (`~$` + the full name). Word shortens the owner file's name for longer
/// names and Excel's was never measured, so an open `.docx` or `.xlsx`
/// would read as not held. A kind joins this list only once its app's
/// owner file is measured and `holds::owner_file` detects it.
pub(crate) const WRITE_EXTENSIONS: &[&str] = &["pptx", "ppsx", "potx"];

/// Macro-free Office kinds left out of `WRITE_EXTENSIONS` until their holds
/// are detected: refused with that reason rather than as an unknown kind.
const UNHELD_KINDS: &[&str] = &["docx", "dotx", "xlsx", "xltx"];

/// At most this many `writes` patterns, each at most `WRITE_PATTERN_MAX`
/// bytes: every one is an atom, a Can line's words and a match per write.
const WRITES_MAX: usize = 16;
const WRITE_PATTERN_MAX: usize = 128;

/// The first API whose world has a function that writes (`package-write`).
const WRITES_API: (u64, u64) = (0, 5);

/// The declared `writes` patterns, sorted (for messages).
pub(crate) fn writes(m: &Manifest) -> &[String] {
    &m.access.writes
}

/// Whether `m` may change the workspace-relative `rel` ('/'-separated, as
/// written): a `writes` pattern matches it (`platform::matches`,
/// case-sensitive like file kinds), and its extension, in any case, is a
/// document kind. The second test is not redundant with validation: it
/// holds even if a pattern ever could match something else.
pub(crate) fn may_write(m: &Manifest, rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let document = name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| WRITE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()));
    document && writes(m).iter().any(|p| super::platform::matches(p, rel))
}

/// `[access] writes`, checked when the manifest is parsed. Each refusal says
/// what to change.
pub(crate) fn validate(m: &Manifest) -> Result<(), String> {
    let writes = &m.access.writes;
    if writes.is_empty() {
        return Ok(());
    }
    // Compared as numbers, so every later API keeps it.
    if super::api_parts(&m.api).is_none_or(|v| v < WRITES_API) {
        return Err(format!(
            "[access] writes needs api = \"0.5\" or later (api {:?} has no function that writes)",
            m.api
        ));
    }
    if writes.len() > WRITES_MAX {
        return Err(format!(
            "[access] writes names at most {WRITES_MAX} patterns (this one names {})",
            writes.len()
        ));
    }
    let mut seen = BTreeSet::new();
    for p in writes {
        let bad = |why: &str| Err(format!("[access] writes pattern {p:?} {why}"));
        if p.is_empty() || p.len() > WRITE_PATTERN_MAX {
            return bad(&format!("must be 1–{WRITE_PATTERN_MAX} bytes"));
        }
        // The pattern is read on the card's Can line: a direction override
        // would make it read as another pattern.
        if !p.chars().all(|c| super::surfaces::plain_char(c, false)) {
            return bad("has a control or direction character");
        }
        if p.contains('\\') {
            return bad("has a backslash: separate folders with /");
        }
        if p.starts_with('/') {
            return bad("must be relative to the workspace (no leading /)");
        }
        let parts: Vec<&str> = p.split('/').collect();
        if parts.iter().any(|c| c.is_empty()) {
            return bad("has an empty folder name (// or a trailing /)");
        }
        // A plugin's paths are matched as written (contract decision 2), so
        // a `.` folder could never match and a `..` one must never.
        if parts.iter().any(|c| *c == ".." || *c == ".") {
            return bad("must stay in the workspace, without . or .. folders");
        }
        let last = parts.last().copied().unwrap_or("");
        if last
            .rsplit_once('.')
            .is_some_and(|(_, ext)| UNHELD_KINDS.contains(&ext))
        {
            return bad(
                "names a Word or Excel file: those can't be written yet, because chimaera \
                 can't tell when one is open (PowerPoint's .pptx, .ppsx and .potx can be)",
            );
        }
        if !last
            .rsplit_once('.')
            .is_some_and(|(_, ext)| WRITE_EXTENSIONS.contains(&ext))
        {
            return bad(&format!(
                "must end in a literal document extension, one of .{} (like *.pptx; \
                 no * or ? after the last dot)",
                WRITE_EXTENSIONS.join(", .")
            ));
        }
        if !seen.insert(p.as_str()) {
            return bad("is listed twice");
        }
    }
    Ok(())
}

/// Put `[access] writes` in one order (see `AccessDecl::writes`). Called
/// once, after `validate`, by `parse_manifest`.
pub(crate) fn normalise(m: &mut Manifest) {
    m.access.writes.sort();
}

/// Sandboxed plugins cannot leave the WebAssembly sandbox except through
/// bounded host calls; privileged ones run or download programs, which no
/// sandbox bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tier {
    Sandboxed,
    Privileged,
}

impl Tier {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Tier::Sandboxed => "sandboxed",
            Tier::Privileged => "privileged",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Tier> {
        match s {
            "sandboxed" => Some(Tier::Sandboxed),
            "privileged" => Some(Tier::Privileged),
            _ => None,
        }
    }
}

/// The atom kinds that make a plugin privileged.
///
/// `data` (a data pack, 0.6) is here although nothing in a pack runs. It
/// could be sandboxed instead only if every one of these held, and kept
/// holding:
/// 1. Nothing in a pack is executed, put on a PATH, or given a `bin` or a
///    setup step (`platform::validate` refuses them on a data tool;
///    `jobs::resolve` and `browser` find tools by their programs, and a data
///    tool has none).
/// 2. The plugin reaches pack bytes only through `tool-read`
///    (`packs::read`: bounded, rate-limited, descriptor-confined, no link
///    followed), and no route or ticket serves a pack's folder.
/// 3. The URL, size and sha256 are fixed in the manifest, and the fetch
///    happens only on the person's click, never at the plugin's request.
/// 4. The unpacker refuses every link and anything but plain files and
///    folders, strips execute bits, and caps bytes, entries and file size
///    (`toolchain::unpack_data`).
/// 5. The sha256 is in the atom, so a changed pack asks for trust again.
///
/// Even with all five, what would remain is the person's bandwidth and disk
/// on their click, and the pack's bytes parsed by the plugin inside its
/// sandbox. Until that case is made and reviewed, a download of any kind
/// keeps a plugin privileged.
const PRIVILEGED_KINDS: &[&str] = &[
    "program",
    "program-also",
    "program-asks",
    "program-keeps",
    "network",
    "download",
    "data",
];

/// A plugin's capabilities: a set of atoms.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Caps {
    atoms: BTreeSet<String>,
}

fn atom(parts: &[&str]) -> String {
    json!(parts).to_string()
}

/// One line of the card's **Can** list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) text: String,
    /// A line only a privileged plugin has (programs, downloads).
    pub(crate) privileged: bool,
}

impl Caps {
    /// The capabilities `m` declares (and, for a 0.1 manifest, implies).
    pub(crate) fn of(m: &Manifest) -> Caps {
        let mut atoms = BTreeSet::new();
        let access = Access::of(m);
        if access.files == FilesAccess::Read {
            atoms.insert(atom(&["access", "files", "read"]));
        }
        if access.timeline >= TimelineAccess::Read {
            atoms.insert(atom(&["access", "timeline", "read"]));
        }
        if access.timeline >= TimelineAccess::Notes {
            atoms.insert(atom(&["access", "timeline", "notes"]));
        }
        if access.sessions == SessionsAccess::Read {
            atoms.insert(atom(&["access", "sessions", "read"]));
        }
        // Changing documents (0.5): sandboxed, not in PRIVILEGED_KINDS. The
        // tier answers "can this code leave the sandbox or run native code",
        // and a write through the host can't: it stays in the workspace, only
        // makes macro-free document packages (never an executable archive,
        // which is why WRITE_EXTENSIONS is closed), and is hash-checked,
        // capped and logged. What it can do, change the user's documents, is
        // asked about here instead: one atom per pattern, so a release that
        // adds or widens one changes the digest, asks for trust, and loses a
        // first-party build its verified standing until the lock records it.
        for pattern in writes(m) {
            atoms.insert(atom(&["write", pattern]));
        }
        for tool in &m.provides.mcp_tools {
            atoms.insert(atom(&["agent-tool", tool]));
        }
        if m.provides.hears(super::EventKind::Hook) {
            atoms.insert(atom(&["hook-line"]));
        }
        if m.provides.knowledge.is_some() {
            atoms.insert(atom(&["knowledge"]));
        }
        if let Some(program) = &m.provides.browser {
            atoms.insert(atom(&["browser", program]));
        }
        if m.setup.is_some() {
            atoms.insert(atom(&["setup-prompt"]));
        }
        // Running programs and downloading them: what makes it privileged.
        for program in &m.programs {
            atoms.insert(atom(&["program", &program.name]));
            for dir in &program.also {
                atoms.insert(atom(&["program-also", &program.name, dir]));
            }
            if let Some(net) = &program.network {
                atoms.insert(atom(&["network", &program.name, net.trim()]));
            }
            // Asking the user and outliving its job: each its own atom, so
            // a release that adds one asks for trust again.
            if program.asks {
                atoms.insert(atom(&["program-asks", &program.name]));
            }
            if let Some(keeps) = &program.keeps {
                atoms.insert(atom(&["program-keeps", &program.name, keeps.trim()]));
            }
        }
        for tool in &m.tools {
            // Every platform's download: a release that points one at
            // another host, or another version, asks again.
            for a in &tool.artifacts {
                let host = super::platform::https_host(&a.url).unwrap_or("");
                atoms.insert(atom(&[
                    "download",
                    &tool.id,
                    &tool.name,
                    &tool.version,
                    &a.platform,
                    host,
                    &a.sha256,
                ]));
            }
            // A data tool's packs (0.6), one atom each: the tool and pack ids
            // say which, the size is in it because the Can line names it
            // (lines are built from atoms only), the sha256 changes with
            // every pack update, which then asks again, and `unpack` is in it
            // because one file valid as two kinds of archive can unpack to
            // different contents under the same sha256.
            for p in &tool.packs {
                let host = super::platform::https_host(&p.url).unwrap_or("");
                atoms.insert(atom(&[
                    "data",
                    &tool.id,
                    &p.id,
                    &p.name,
                    &p.version,
                    host,
                    &p.sha256,
                    &p.size.to_string(),
                    &p.unpack,
                ]));
            }
        }
        // Its own web pages (0.3): drawn in a sandbox, so not privileged;
        // each host they may reach, and each library lent to agents' pages,
        // is its own atom, so a release that adds one asks again.
        if let Some(web) = &m.web {
            if !web.pages.is_empty() || !web.libraries.is_empty() {
                atoms.insert(atom(&["web"]));
            }
            for name in &web.libraries {
                atoms.insert(atom(&["web-library", name]));
            }
            for host in &web.network {
                atoms.insert(atom(&["web-host", host]));
            }
        }
        // Claiming a kind of file changes how the user's files open.
        for kind in &m.files {
            for pattern in &kind.patterns {
                atoms.insert(atom(&["file-kind", pattern]));
            }
        }
        for (agent, req) in m
            .requires
            .agent_plugins
            .iter()
            .chain(m.recommends.agent_plugins.iter())
        {
            atoms.insert(atom(&["agent-plugin", agent, &req.id, &req.marketplace]));
        }
        Caps { atoms }
    }

    /// The capability digest: what the lock records the maintainers
    /// approved, what a trust record says the user approved, and how an
    /// update is compared.
    pub(crate) fn digest(&self) -> String {
        let mut text = String::from(DIGEST_VERSION);
        for a in &self.atoms {
            text.push('\n');
            text.push_str(a);
        }
        crate::fs::sha256_hex(text.as_bytes())
    }

    pub(crate) fn tier(&self) -> Tier {
        let privileged = self
            .atoms
            .iter()
            .any(|a| PRIVILEGED_KINDS.iter().any(|k| kind(a) == *k));
        if privileged {
            Tier::Privileged
        } else {
            Tier::Sandboxed
        }
    }

    /// Everything `other` can do, this can too.
    pub(crate) fn covers(&self, other: &Caps) -> bool {
        other.atoms.is_subset(&self.atoms)
    }

    /// What this asks for that `base` doesn't.
    pub(crate) fn beyond(&self, base: &Caps) -> Caps {
        Caps {
            atoms: self.atoms.difference(&base.atoms).cloned().collect(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.atoms.is_empty()
    }

    /// The atoms themselves (the trust prompt's wire carries them, so a
    /// client can tell two lists apart without re-deriving them).
    pub(crate) fn atoms(&self) -> impl Iterator<Item = &str> {
        self.atoms.iter().map(String::as_str)
    }

    /// The card's **Can** list, in words: the same text the trust prompt,
    /// the growth callout and `chimaera plugin add` show.
    pub(crate) fn lines(&self) -> Vec<Line> {
        let parsed: Vec<Vec<String>> = self
            .atoms
            .iter()
            .filter_map(|a| serde_json::from_str::<Vec<String>>(a).ok())
            .collect();
        let has = |parts: &[&str]| {
            parsed
                .iter()
                .any(|p| p.iter().map(String::as_str).eq(parts.iter().copied()))
        };
        let of_kind = |k: &'static str| of_kind(&parsed, k);
        let mut lines = Vec::new();
        let mut plain = |text: String| {
            lines.push(Line {
                text,
                privileged: false,
            })
        };
        if has(&["access", "files", "read"]) {
            plain("Reads files in this workspace".into());
        }
        // One line for every pattern, in the atoms' (sorted) order.
        let writes: Vec<&str> = of_kind("write")
            .filter_map(|p| p.get(1).map(String::as_str))
            .collect();
        if let Some((last, rest)) = writes.split_last() {
            let named = if rest.is_empty() {
                last.to_string()
            } else {
                format!("{} and {last}", rest.join(", "))
            };
            plain(format!(
                "Changes {named} files in this workspace, never over a newer version on disk; \
                 it can't add macros, embedded objects, run-program actions or links other \
                 than web and mail links"
            ));
        }
        match (
            has(&["access", "timeline", "read"]),
            has(&["access", "timeline", "notes"]),
        ) {
            (_, true) => plain("Reads the Timeline and posts notes to it".into()),
            (true, false) => plain("Reads the Timeline".into()),
            _ => {}
        }
        if has(&["access", "sessions", "read"]) {
            plain("Sees this workspace's sessions (their names and kinds)".into());
        }
        let tools: Vec<&str> = of_kind("agent-tool")
            .filter_map(|p| p.get(1).map(String::as_str))
            .collect();
        if !tools.is_empty() {
            let n = tools.len();
            plain(format!(
                "Gives agents {n} tool{}: {}",
                if n == 1 { "" } else { "s" },
                tools.join(" · ")
            ));
        }
        if has(&["hook-line"]) {
            plain(
                "Adds a short line to what claude sees when a session starts or you send a prompt"
                    .into(),
            );
        }
        if has(&["knowledge"]) {
            plain("Fills the Knowledge view".into());
        }
        for p in of_kind("agent-plugin") {
            if let [_, agent, id, marketplace] = p.as_slice() {
                plain(format!(
                    "Offers an agent-side plugin for {agent}: {id} from {marketplace} \
                     (installed only on your click; it then runs inside {agent})"
                ));
            }
        }
        if has(&["setup-prompt"]) {
            plain("Has a setup prompt it sends to an agent you choose, shown in full first".into());
        }
        // A browser program runs as the agent browser's headless browser, not
        // as a job: its own line, without the jobs' limits.
        let browsers: Vec<&str> = of_kind("browser")
            .filter_map(|p| p.get(1).map(String::as_str))
            .collect();
        for program in &browsers {
            lines.push(Line {
                text: format!(
                    "Runs {program} on this host as the browser agents' browser tools drive, \
                     where it is switched on and when this host has no Chrome or Chromium of \
                     its own"
                ),
                privileged: true,
            });
        }
        let programs: Vec<&str> = of_kind("program")
            .filter_map(|p| p.get(1).map(String::as_str))
            .filter(|p| !browsers.contains(p))
            .collect();
        let shells: Vec<&str> = programs
            .iter()
            .copied()
            .filter(|p| super::platform::SHELLS.contains(p))
            .collect();
        for shell in &shells {
            lines.push(Line {
                text: format!("Runs {shell}: this plugin can run any command on this host"),
                privileged: true,
            });
        }
        let others: Vec<&str> = programs
            .iter()
            .copied()
            .filter(|p| !shells.contains(p))
            .collect();
        if !others.is_empty() {
            lines.push(Line {
                text: format!(
                    "Runs programs on this host: {} (with your permissions, under chimaera's \
                     time and memory limits)",
                    others.join(", ")
                ),
                privileged: true,
            });
        }
        let mut also: Vec<(&str, Vec<&str>)> = Vec::new();
        for p in of_kind("program-also") {
            if let [_, program, dir] = p.as_slice() {
                match also.iter_mut().find(|(name, _)| name == program) {
                    Some((_, dirs)) => dirs.push(dir),
                    None => also.push((program, vec![dir])),
                }
            }
        }
        for (program, dirs) in also {
            lines.push(Line {
                text: format!("Looks for {program} in {} too", dirs.join(", ")),
                privileged: true,
            });
        }
        for p in of_kind("network") {
            if let [_, program, what] = p.as_slice() {
                lines.push(Line {
                    text: format!("{program} uses the network: {what}"),
                    privileged: true,
                });
            }
        }
        for p in of_kind("program-asks") {
            if let [_, program] = p.as_slice() {
                lines.push(Line {
                    text: format!(
                        "{program}, run with options this plugin chooses, may ask you to sign in \
                         (a password, a code or a host key) in this plugin's view; a plugin that \
                         runs {program} can run any command, so it can see what you answer"
                    ),
                    privileged: true,
                });
            }
        }
        for p in of_kind("program-keeps") {
            if let [_, program, what] = p.as_slice() {
                lines.push(Line {
                    text: format!(
                        "{program} may leave {what}, outside chimaera's time and CPU limits; \
                         it stays when the plugin is switched off or chimaera stops"
                    ),
                    privileged: true,
                });
            }
        }
        // One line per tool (its platforms' atoms name the same download).
        let mut tools_seen: Vec<&str> = Vec::new();
        for p in of_kind("download") {
            if let [_, id, name, version, _, host, _] = p.as_slice() {
                if tools_seen.contains(&id.as_str()) {
                    continue;
                }
                tools_seen.push(id);
                lines.push(Line {
                    text: format!(
                        "Downloads {name} {version} from {host} when you ask, into its own \
                         folder (nothing else on the system changes)"
                    ),
                    privileged: true,
                });
            }
        }
        for p in of_kind("data") {
            if let [_, _tool, _pack, name, version, host, _sha, size, _unpack] = p.as_slice() {
                let mb = size.parse::<u64>().unwrap_or(0).div_ceil(1_000_000).max(1);
                lines.push(Line {
                    text: format!(
                        "Downloads the {name} data pack {version} (about {mb} MB from {host}) \
                         when you ask, into its own folder; it is only read, never run"
                    ),
                    privileged: true,
                });
            }
        }
        let mut plain = |text: String| {
            lines.push(Line {
                text,
                privileged: false,
            })
        };
        let kinds: Vec<&str> = of_kind("file-kind")
            .filter_map(|p| p.get(1).map(String::as_str))
            .collect();
        if !kinds.is_empty() {
            plain(format!(
                "Opens {} files in its own view (Text is always one click away)",
                kinds.join(", ")
            ));
        }
        if has(&["web"]) {
            plain("Draws its own views (web pages in a sandbox)".into());
        }
        for p in of_kind("web-library") {
            if let [_, name] = p.as_slice() {
                plain(format!(
                    "Lends its {name} library to agents' pages where it is switched on"
                ));
            }
        }
        for p in of_kind("web-host") {
            if let [_, host] = p.as_slice() {
                plain(format!("Its pages reach {host}"));
            }
        }
        // Atoms this daemon has no words for (a newer kind): said plainly
        // rather than left off the list.
        let known = [
            "access",
            "write",
            "agent-tool",
            "hook-line",
            "knowledge",
            "browser",
            "agent-plugin",
            "setup-prompt",
            "file-kind",
            "program",
            "program-also",
            "program-asks",
            "program-keeps",
            "network",
            "download",
            "data",
            "web",
            "web-library",
            "web-host",
        ];
        for p in &parsed {
            let k = p.first().map(String::as_str).unwrap_or("");
            if !known.contains(&k) {
                lines.push(Line {
                    text: format!(
                        "Something this chimaera can't describe yet: {}",
                        p.join(" ")
                    ),
                    privileged: PRIVILEGED_KINDS.contains(&k),
                });
            }
        }
        lines
    }

    /// The Can list on the wire: `[{text, privileged}]`.
    pub(crate) fn lines_json(&self) -> Value {
        json!(self
            .lines()
            .into_iter()
            .map(|l| json!({"text": l.text, "privileged": l.privileged}))
            .collect::<Vec<_>>())
    }
}

/// The parsed atoms of one kind.
fn of_kind<'a>(parsed: &'a [Vec<String>], k: &'a str) -> impl Iterator<Item = &'a Vec<String>> {
    parsed
        .iter()
        .filter(move |p| p.first().is_some_and(|x| x == k))
}

/// An atom's kind: its first element.
fn kind(atom: &str) -> &str {
    atom.strip_prefix("[\"")
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("")
}

/// What `chimaera plugin caps <plugin.toml>` prints: a manifest's tier,
/// capability digest and Can list, as the lock and the card record them.
pub fn describe_manifest(text: &str) -> Result<Value, String> {
    let m = super::parse_manifest(text)?;
    Ok(json!({
        "id": m.id,
        "version": m.version,
        "tier": m.caps.tier().as_str(),
        "caps": m.caps.digest(),
        "can": m.caps.lines_json(),
        "atoms": m.caps.atoms().collect::<Vec<_>>(),
    }))
}

/// What `chimaera plugin caps <release.toml> --against <pinned.toml>`
/// prints: everything the plugin-lock workflow decides a bump with, read by
/// this daemon's own code, never a second reader. Per manifest its lock
/// fields, tier, digest, Can lines and tool downloads; the Can lines the
/// release adds and drops; and whether the two are the same but for their
/// words (`same_behaviour`). The release must parse (an `Err` refuses the
/// bump). A pinned manifest this daemon refuses (a parse or validation
/// error) is `null` with `pinned_error`, and then nothing is the same; a
/// pinned file the CLI can't read at all (missing, not UTF-8) makes it exit 1
/// before this runs. Both fail closed.
pub fn describe_bump(release: &str, pinned: &str) -> Result<Value, String> {
    let next = super::parse_manifest(release)?;
    let (prev, pinned_error) = match super::parse_manifest(pinned) {
        Ok(m) => (Some(m), None),
        Err(e) => (None, Some(e)),
    };
    let side = |m: &Manifest| {
        let downloads: Vec<Value> = m
            .tools
            .iter()
            .flat_map(|t| {
                let artifacts = t.artifacts.iter().map(move |a| {
                    json!({
                        "tool": t.id,
                        "pack": null,
                        "platform": a.platform,
                        "url": a.url,
                        "sha256": a.sha256,
                        "size": a.size,
                    })
                });
                let packs = t.packs.iter().map(move |p| {
                    json!({
                        "tool": t.id,
                        "pack": p.id,
                        "platform": p.platform,
                        "url": p.url,
                        "sha256": p.sha256,
                        "size": p.size,
                    })
                });
                artifacts.chain(packs)
            })
            .collect();
        json!({
            "id": m.id,
            "version": m.version,
            "name": m.name,
            "summary": m.summary,
            "github": m.release.as_ref().map(|r| r.github.clone()),
            "tier": m.caps.tier().as_str(),
            "caps": m.caps.digest(),
            "can": m.caps.lines_json(),
            "downloads": downloads,
        })
    };
    Ok(json!({
        "release": side(&next),
        "pinned": prev.as_ref().map(side),
        "pinned_error": pinned_error,
        "added": prev.as_ref().map(|p| next.caps.beyond(&p.caps).lines_json()),
        "dropped": prev.as_ref().map(|p| p.caps.beyond(&next.caps).lines_json()),
        "same_behaviour": prev.as_ref().is_some_and(|p| super::same_behaviour(p, &next)),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(extra: &str) -> Manifest {
        super::super::parse_manifest(&format!(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n{extra}"
        ))
        .unwrap()
    }

    #[test]
    fn a_0_1_manifest_without_access_keeps_what_0_1_allowed() {
        let m = manifest("api = \"0.1\"\n");
        assert_eq!(
            Access::of(&m),
            Access {
                files: FilesAccess::Read,
                timeline: TimelineAccess::Notes,
                sessions: SessionsAccess::Read,
            }
        );
        let text: Vec<String> = m.caps.lines().into_iter().map(|l| l.text).collect();
        assert_eq!(
            text,
            [
                "Reads files in this workspace",
                "Reads the Timeline and posts notes to it",
                "Sees this workspace's sessions (their names and kinds)",
            ]
        );
        // A later API gets nothing it didn't declare.
        let later = manifest("api = \"0.2\"\n");
        assert_eq!(Access::of(&later), Access::NONE);
        assert!(later.caps.is_empty());
    }

    #[test]
    fn claiming_a_file_kind_is_on_the_can_list() {
        let m = manifest(
            "api = \"0.2\"\n[[views]]\nid = \"doc\"\ntitle = \"Doc\"\nslot = \"file\"\n\
             [[files]]\nmatch = [\"*.tex\", \"*.ltx\"]\nview = \"doc\"\nlabel = \"LaTeX\"\n",
        );
        let text: Vec<String> = m.caps.lines().into_iter().map(|l| l.text).collect();
        assert_eq!(
            text,
            ["Opens *.ltx, *.tex files in its own view (Text is always one click away)"]
        );
        // Claiming another kind asks again (the digest grows).
        let more = manifest(
            "api = \"0.2\"\n[[views]]\nid = \"doc\"\ntitle = \"Doc\"\nslot = \"file\"\n\
             [[files]]\nmatch = [\"*.tex\", \"*.ltx\", \"*.bib\"]\nview = \"doc\"\nlabel = \"LaTeX\"\n",
        );
        assert!(!m.caps.covers(&more.caps));
    }

    #[test]
    fn access_narrows_key_by_key() {
        let m = manifest("api = \"0.1\"\n[access]\ntimeline = \"none\"\n");
        let a = Access::of(&m);
        assert_eq!(a.timeline, TimelineAccess::None);
        assert_eq!(
            a.files,
            FilesAccess::Read,
            "a key left out keeps 0.1's default"
        );
        let m = manifest("api = \"0.1\"\n[access]\ntimeline = \"read\"\n");
        assert!(m
            .caps
            .covers(&manifest("api = \"0.1\"\n[access]\ntimeline = \"none\"\n").caps));
        assert!(
            !m.caps.covers(&manifest("api = \"0.1\"\n").caps),
            "notes is more than read"
        );
        assert!(super::super::parse_manifest(
            "id = \"d\"\nname = \"D\"\nversion = \"0.1.0\"\nsummary = \"x\"\napi = \"0.1\"\n\
             [access]\nnetwork = \"yes\"\n"
        )
        .is_err());
    }

    #[test]
    fn the_digest_is_stable_order_free_and_sees_every_change() {
        let a = manifest(
            "api = \"0.1\"\n[provides]\nmcp_tools = [\"b_tool\", \"a_tool\"]\nevents = [\"hook\"]\n",
        );
        let b = manifest(
            "api = \"0.1\"\n[provides]\nevents = [\"hook\"]\nmcp_tools = [\"a_tool\", \"b_tool\"]\n",
        );
        assert_eq!(a.caps.digest(), b.caps.digest(), "order doesn't matter");
        let c = manifest("api = \"0.1\"\n[provides]\nmcp_tools = [\"a_tool\", \"b_tool\"]\n");
        assert_ne!(
            a.caps.digest(),
            c.caps.digest(),
            "the hook line is a capability"
        );
        assert!(a.caps.covers(&c.caps) && !c.caps.covers(&a.caps));
        let grown: Vec<String> = a
            .caps
            .beyond(&c.caps)
            .lines()
            .into_iter()
            .map(|l| l.text)
            .collect();
        assert_eq!(
            grown,
            ["Adds a short line to what claude sees when a session starts or you send a prompt"]
        );
        // A pinned value: the digest is what the lock records, so its
        // definition must never drift silently.
        assert_eq!(
            manifest("api = \"0.2\"\n").caps.digest(),
            crate::fs::sha256_hex(DIGEST_VERSION.as_bytes())
        );
    }

    #[test]
    fn the_tier_follows_the_atoms() {
        let m = manifest("api = \"0.1\"\n");
        assert_eq!(m.caps.tier(), Tier::Sandboxed);
        let mut caps = m.caps.clone();
        caps.atoms.insert(atom(&["program", "latexmk"]));
        assert_eq!(caps.tier(), Tier::Privileged);
        assert_eq!(kind(&atom(&["program", "latexmk"])), "program");
        let line = caps.lines().pop().unwrap();
        assert!(line.privileged, "{line:?}");
    }

    #[test]
    fn a_programs_network_use_is_said_and_counted() {
        let quiet = manifest("api = \"0.2\"\n[[programs]]\nname = \"tlmgr\"\n");
        let loud =
            manifest("api = \"0.2\"\n[[programs]]\nname = \"tlmgr\"\nnetwork = \"CTAN mirrors\"\n");
        let text: Vec<String> = loud.caps.lines().into_iter().map(|l| l.text).collect();
        assert!(
            text.contains(&"tlmgr uses the network: CTAN mirrors".to_string()),
            "{text:?}"
        );
        // Saying it reaches the network is asking for more.
        assert_ne!(quiet.caps.digest(), loud.caps.digest());
        assert!(!loud.caps.beyond(&quiet.caps).is_empty());
    }

    #[test]
    fn a_programs_usual_folders_are_said_and_counted() {
        let plain = manifest("api = \"0.2\"\n[[programs]]\nname = \"soffice\"\n");
        let also = manifest(
            "api = \"0.2\"\n[[programs]]\nname = \"soffice\"\nalso = [\"/Applications/LibreOffice.app/Contents/MacOS\", \"~/Applications/LibreOffice.app/Contents/MacOS\"]\n",
        );
        let text: Vec<String> = also.caps.lines().into_iter().map(|l| l.text).collect();
        assert!(
            !text.iter().any(|t| t.contains("can't describe")),
            "{text:?}"
        );
        assert!(
            text.contains(
                &"Looks for soffice in /Applications/LibreOffice.app/Contents/MacOS, \
                  ~/Applications/LibreOffice.app/Contents/MacOS too"
                    .to_string()
            ),
            "{text:?}"
        );
        // Another place to run a program from is asking for more.
        assert_ne!(plain.caps.digest(), also.caps.digest());
        assert!(!also.caps.beyond(&plain.caps).is_empty());
    }

    #[test]
    fn a_program_that_asks_or_keeps_says_so_and_asks_again() {
        let plain = manifest("api = \"0.2\"\n[[programs]]\nname = \"ssh\"\n");
        let asks = manifest("api = \"0.2\"\n[[programs]]\nname = \"ssh\"\nasks = true\n");
        let keeps = manifest(
            "api = \"0.2\"\n[[programs]]\nname = \"ssh\"\nkeeps = \"a connection open after it ends\"\n",
        );
        let text =
            |m: &Manifest| -> Vec<String> { m.caps.lines().into_iter().map(|l| l.text).collect() };
        assert!(
            text(&asks).iter().any(|t| t
                .starts_with("ssh, run with options this plugin chooses, may ask you to sign in")),
            "{:?}",
            text(&asks)
        );
        assert!(
            text(&keeps).contains(
                &"ssh may leave a connection open after it ends, outside chimaera's time and \
                  CPU limits; it stays when the plugin is switched off or chimaera stops"
                    .to_string()
            ),
            "{:?}",
            text(&keeps)
        );
        for more in [&asks, &keeps] {
            assert!(!text(more).iter().any(|t| t.contains("can't describe")));
            assert_ne!(plain.caps.digest(), more.caps.digest());
            assert!(!more.caps.beyond(&plain.caps).is_empty());
        }
        for bad in ["\"\"", "\"   \"", "\"a\\u202eb\"", "\"line\\nbreak\""] {
            let err = super::super::parse_manifest(&format!(
                "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
                 api = \"0.2\"\n[[programs]]\nname = \"ssh\"\nkeeps = {bad}\n"
            ))
            .unwrap_err();
            assert!(err.contains("`keeps`"), "{bad}: {err}");
        }
    }

    fn with_writes(api: &str, patterns: &str) -> Result<Manifest, String> {
        super::super::parse_manifest(&format!(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
             api = \"{api}\"\n[access]\nwrites = [{patterns}]\n"
        ))
    }

    #[test]
    fn writes_patterns_are_checked_when_the_manifest_is_parsed() {
        for ok in [
            "\"*.pptx\"",
            "\"decks/**/*.pptx\"",
            "\"report-??.potx\"",
            "\"a.potx\", \"b/*.pptx\", \"c.ppsx\"",
        ] {
            with_writes("0.5", ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
        let long = format!("\"{}.pptx\"", "a".repeat(123));
        with_writes("0.5", &long).expect("128 bytes is allowed");
        let too_long = format!("\"{}.pptx\"", "a".repeat(124));
        let seventeen: Vec<String> = (0..17).map(|i| format!("\"d{i}/*.pptx\"")).collect();
        for (bad, says) in [
            ("\"*.ppt*\"", "literal document extension"),
            ("\"*.*\"", "literal document extension"),
            ("\"*.pptm\"", "literal document extension"),
            ("\"*.jar\"", "literal document extension"),
            ("\"*.PPTX\"", "literal document extension"),
            ("\"pptx\"", "literal document extension"),
            ("\"decks/**\"", "literal document extension"),
            ("\"\"", "1–128 bytes"),
            (too_long.as_str(), "1–128 bytes"),
            ("\"../*.pptx\"", "without . or .."),
            ("\"a/../b.pptx\"", "without . or .."),
            ("\"./b.pptx\"", "without . or .."),
            ("\"/abs/*.pptx\"", "no leading /"),
            ("\"a\\\\b.pptx\"", "backslash"),
            ("\"a//b.pptx\"", "empty folder name"),
            ("\"a\\u0000.pptx\"", "control or direction character"),
            ("\"a\\n.pptx\"", "control or direction character"),
            ("\"a\\u202e.pptx\"", "control or direction character"),
            ("\"x\\u2066/*.pptx\"", "control or direction character"),
            // Word and Excel kinds wait until their holds are detected.
            ("\"*.docx\"", "Word or Excel"),
            ("\"d/*.dotx\"", "Word or Excel"),
            ("\"*.xlsx\"", "Word or Excel"),
            ("\"*.xltx\"", "Word or Excel"),
            ("\"*.pptx\", \"*.pptx\"", "listed twice"),
            (seventeen.join(", ").as_str(), "at most 16 patterns"),
        ] {
            match with_writes("0.5", bad) {
                Ok(_) => panic!("{bad} was accepted"),
                Err(e) => assert!(e.contains(says), "{bad}: {e}"),
            }
        }
        // An older world has no function that writes; versions compare as
        // numbers, so 0.10 is later than 0.5.
        for api in ["0.1", "0.2", "0.3", "0.4"] {
            let e = with_writes(api, "\"*.pptx\"").unwrap_err();
            assert!(e.contains("needs api = \"0.5\" or later"), "{api}: {e}");
        }
        with_writes("0.10", "\"*.pptx\"").expect("0.10 is after 0.5");
        with_writes("1.0", "\"*.pptx\"").expect("1.0 is after 0.5");
        // No writes: any API, as before.
        with_writes("0.2", "").expect("an empty list is no writes");
    }

    #[test]
    fn may_write_needs_a_pattern_and_a_document() {
        let m = with_writes("0.5", "\"*.pptx\", \"decks/**/*.potx\", \"r-??.ppsx\"").unwrap();
        for (rel, yes) in [
            ("a.pptx", true),
            ("talks/2026/a.pptx", true),
            ("decks/x.potx", true),
            ("decks/a/b/x.potx", true),
            ("x.potx", false),
            ("other/x.potx", false),
            ("r-01.ppsx", true),
            ("r-1.ppsx", false),
            // No pattern names it (and no pattern may: not a written kind).
            ("decks/x.docx", false),
            // Case-sensitive like file kinds: `*.pptx` doesn't name A.PPTX.
            ("A.PPTX", false),
            ("a.pptm", false),
            ("a.pptx.jar", false),
            ("pptx", false),
        ] {
            assert_eq!(may_write(&m, rel), yes, "{rel}");
        }
        assert_eq!(writes(&m), ["*.pptx", "decks/**/*.potx", "r-??.ppsx"]);
        // Nothing declared, nothing written.
        let none = manifest("api = \"0.5\"\n[access]\nfiles = \"read\"\n");
        assert!(!may_write(&none, "a.pptx"));
        assert!(writes(&none).is_empty());
    }

    #[test]
    fn a_write_is_a_sandboxed_capability_with_its_own_line() {
        let m = with_writes("0.5", "\"decks/**/*.potx\", \"*.pptx\"").unwrap();
        assert_eq!(m.caps.tier(), Tier::Sandboxed);
        let atoms: Vec<&str> = m.caps.atoms().collect();
        assert_eq!(
            atoms,
            ["[\"write\",\"*.pptx\"]", "[\"write\",\"decks/**/*.potx\"]"]
        );
        assert_eq!(
            m.caps.lines(),
            [Line {
                text: "Changes *.pptx and decks/**/*.potx files in this workspace, never over \
                       a newer version on disk; it can't add macros, embedded objects, \
                       run-program actions or links other than web and mail links"
                    .into(),
                privileged: false,
            }]
        );
        let one = with_writes("0.5", "\"*.pptx\"").unwrap();
        assert_eq!(
            one.caps.lines()[0].text,
            "Changes *.pptx files in this workspace, never over a newer version on disk; it \
             can't add macros, embedded objects, run-program actions or links other than web and mail \
             links"
        );
        let three = with_writes("0.5", "\"c.ppsx\", \"a.pptx\", \"b.potx\"").unwrap();
        assert_eq!(
            three.caps.lines()[0].text,
            "Changes a.pptx, b.potx and c.ppsx files in this workspace, never over a newer \
             version on disk; it can't add macros, embedded objects, run-program actions or \
             links other than web and mail links"
        );
        // Order-free, and every pattern counts: adding or widening one asks.
        let swapped = with_writes("0.5", "\"*.pptx\", \"decks/**/*.potx\"").unwrap();
        assert_eq!(m.caps.digest(), swapped.caps.digest());
        let none = manifest("api = \"0.5\"\n");
        assert!(m.caps.covers(&none.caps) && !none.caps.covers(&m.caps));
        assert!(!one.caps.covers(&m.caps));
        let wider = with_writes("0.5", "\"**/*.pptx\"").unwrap();
        assert!(!one.caps.covers(&wider.caps) && !wider.caps.covers(&one.caps));
        let grown: Vec<String> = m
            .caps
            .beyond(&one.caps)
            .lines()
            .into_iter()
            .map(|l| l.text)
            .collect();
        assert_eq!(
            grown,
            [
                "Changes decks/**/*.potx files in this workspace, never over a newer version on \
              disk; it can't add macros, embedded objects, run-program actions or links other \
              than web and mail links"
            ]
        );
        // `chimaera plugin caps` has words for it.
        let v = describe_manifest(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
             api = \"0.5\"\n[access]\nwrites = [\"*.pptx\"]\n",
        )
        .unwrap();
        assert_eq!(v["tier"], "sandboxed");
        assert_eq!(v["atoms"], json!(["[\"write\",\"*.pptx\"]"]));
        assert_eq!(
            v["can"],
            json!([{"text": "Changes *.pptx files in this workspace, never over a newer version on disk; it can't add macros, embedded objects, run-program actions or links other than web and mail links", "privileged": false}])
        );
    }

    const SHA_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const SHA_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    /// A 0.6 plugin whose only download is a data tool with `packs` (each
    /// `(id, version, url, sha256, size, unpack)`), the tool's `kind` as
    /// given.
    fn data_text(kind: &str, packs: &[(&str, &str, &str, &str, u64, &str)]) -> String {
        let mut text = format!(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
             api = \"0.6\"\n[[tools]]\nid = \"icons\"\nname = \"Icon packs\"\nkind = \"{kind}\"\n"
        );
        for (id, version, url, sha, size, unpack) in packs {
            text.push_str(&format!(
                "[[tools.packs]]\nid = \"{id}\"\nname = \"Pack {id}\"\nversion = \"{version}\"\n\
                 platform = \"any\"\nurl = \"{url}\"\nsha256 = \"{sha}\"\nsize = {size}\n\
                 unpack = \"{unpack}\"\n"
            ));
        }
        text
    }

    const URL: &str = "https://example.org/packs/lucide-1.83.0.zip";

    fn one_pack() -> (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        u64,
        &'static str,
    ) {
        ("lucide", "1.83.0", URL, SHA_A, 786022, "zip")
    }

    #[test]
    fn a_data_pack_is_a_privileged_atom_with_its_own_line() {
        let m = super::super::parse_manifest(&data_text("data", &[one_pack()])).unwrap();
        assert_eq!(m.caps.tier(), Tier::Privileged, "a download of any kind");
        let atoms: Vec<&str> = m.caps.atoms().collect();
        assert_eq!(
            atoms,
            [atom(&[
                "data",
                "icons",
                "lucide",
                "Pack lucide",
                "1.83.0",
                "example.org",
                SHA_A,
                "786022",
                "zip"
            ])
            .as_str()]
        );
        assert_eq!(
            m.caps.lines(),
            [Line {
                text: "Downloads the Pack lucide data pack 1.83.0 (about 1 MB from example.org) \
                       when you ask, into its own folder; it is only read, never run"
                    .into(),
                privileged: true,
            }]
        );
        // Rounded up to whole MB, at least 1.
        let small = super::super::parse_manifest(&data_text(
            "data",
            &[
                ("tiny", "1", URL, SHA_A, 1, "zip"),
                ("big", "1", URL, SHA_B, 67_140_812, "tar"),
            ],
        ))
        .unwrap();
        let text: Vec<String> = small.caps.lines().into_iter().map(|l| l.text).collect();
        assert!(
            text.iter().any(|t| t.contains("(about 1 MB from")),
            "{text:?}"
        );
        assert!(
            text.iter().any(|t| t.contains("(about 68 MB from")),
            "{text:?}"
        );
        assert_eq!(text.len(), 2, "one line per pack");
    }

    #[test]
    fn a_packs_sha256_version_size_unpack_or_host_changes_its_atom() {
        let base = super::super::parse_manifest(&data_text("data", &[one_pack()])).unwrap();
        let (id, version, url, sha, size, unpack) = one_pack();
        for (label, pack) in [
            ("sha256", (id, version, url, SHA_B, size, unpack)),
            ("version", (id, "1.84.0", url, sha, size, unpack)),
            ("size", (id, version, url, sha, size + 1, unpack)),
            ("unpack", (id, version, url, sha, size, "tar")),
            (
                "host",
                (
                    id,
                    version,
                    "https://other.example/lucide-1.83.0.zip",
                    sha,
                    size,
                    unpack,
                ),
            ),
        ] {
            let next = super::super::parse_manifest(&data_text("data", &[pack])).unwrap();
            assert_ne!(base.caps.digest(), next.caps.digest(), "{label}");
            assert!(!base.caps.covers(&next.caps), "{label}: asks again");
        }
    }

    #[test]
    fn a_bump_names_each_pack_download() {
        let text = data_text("data", &[one_pack()]);
        let v = describe_bump(&text, &text).unwrap();
        assert_eq!(
            v["release"]["downloads"],
            json!([{"tool": "icons", "pack": "lucide", "platform": "any", "url": URL,
                    "sha256": SHA_A, "size": 786022}])
        );
        assert_eq!(v["release"]["tier"], "privileged");
        assert_eq!(v["same_behaviour"], true);
        // A program artifact's row says it is no pack.
        let program = "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
             api = \"0.6\"\n[[programs]]\nname = \"jq\"\n[[tools]]\nid = \"jq\"\nname = \"jq\"\n\
             version = \"1.7\"\nprograms = [\"jq\"]\n[[tools.artifacts]]\nplatform = \"linux-x86_64\"\n\
             url = \"https://example.org/jq\"\n\
             sha256 = \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"\n\
             size = 10\nunpack = \"none\"\n";
        let v = describe_bump(program, program).unwrap();
        assert_eq!(v["release"]["downloads"][0]["pack"], Value::Null);
        assert_eq!(v["release"]["downloads"][0]["tool"], "jq");
    }

    #[test]
    fn every_pack_field_and_a_tools_kind_are_behaviour() {
        let parse = |t: &str| super::super::parse_manifest(t).unwrap();
        let (id, version, url, sha, size, unpack) = one_pack();
        let second = ("feather", "4.29.0", URL, SHA_B, 1000, "tar.gz");
        let base = parse(&data_text("data", &[one_pack(), second]));
        assert!(super::super::same_behaviour(&base, &base.clone()));
        for (label, packs) in [
            (
                "url",
                vec![
                    (
                        id,
                        version,
                        "https://example.org/packs/other.zip",
                        sha,
                        size,
                        unpack,
                    ),
                    second,
                ],
            ),
            (
                "sha256",
                vec![(id, version, url, SHA_B, size, unpack), second],
            ),
            (
                "size",
                vec![(id, version, url, sha, size + 1, unpack), second],
            ),
            ("unpack", vec![(id, version, url, sha, size, "tar"), second]),
            (
                "version",
                vec![(id, "1.84.0", url, sha, size, unpack), second],
            ),
            (
                "id",
                vec![("lucide2", version, url, sha, size, unpack), second],
            ),
            ("order", vec![second, one_pack()]),
        ] {
            let next = parse(&data_text("data", &packs));
            assert!(!super::super::same_behaviour(&base, &next), "{label}");
        }
        // A tool's kind (a program tool with packs doesn't parse, so the
        // kind is changed on the parsed manifest).
        let mut as_programs = base.clone();
        as_programs.tools[0].kind = super::super::platform::ToolKind::Programs;
        assert!(!super::super::same_behaviour(&base, &as_programs), "kind");
    }

    #[test]
    fn indirect_paths_are_on_the_list() {
        let m = manifest(
            "api = \"0.1\"\n[setup]\nprompt = \"Set up.\"\n\
             [recommends.agent_plugins.claude]\nid = \"x@y\"\nmarketplace = \"acme/x\"\n",
        );
        let text: Vec<String> = m.caps.lines().into_iter().map(|l| l.text).collect();
        assert!(
            text.iter().any(|t| t.contains("x@y from acme/x")),
            "{text:?}"
        );
        assert!(text.iter().any(|t| t.contains("setup prompt")), "{text:?}");
    }
}
