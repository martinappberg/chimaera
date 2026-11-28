//! The 0.2 manifest tables: `[[views]]`, `[[files]]`, `[[actions]]` and
//! `[[settings]]`, their checks, and the path matching file kinds and
//! actions use. Design: docs/design/plugin-platform-plan.md §3 (screens), §5
//! (files) and §9 (settings).
//!
//! Everything here is data a manifest declares; the host acts on it
//! elsewhere (`screens`, `files`, `pdata`). A 0.1 manifest can't carry any
//! of it (`super::validate`).

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{json, Value};

use super::Manifest;

const VIEWS_MAX: usize = 32;
/// Sidebar rows one plugin may add (`[[views]] rail`): the sidebar is shared.
const RAIL_MAX: usize = 2;
const FILE_KINDS_MAX: usize = 16;
const ACTIONS_MAX: usize = 32;
const SETTINGS_MAX: usize = 64;
const PATTERNS_MAX: usize = 16;
const PATTERN_LEN_MAX: usize = 128;
const TITLE_MAX: usize = 80;
const DESCRIPTION_MAX: usize = 400;
const OPTIONS_MAX: usize = 32;
/// A file kind's event debounce: 300 ms unless it says, at most 5 s.
pub(crate) const DEBOUNCE_DEFAULT_MS: u64 = 300;
const DEBOUNCE_MAX_MS: u64 = 5_000;

/// Where a view is drawn.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Slot {
    /// Its own tab (quick-open, the card, an action opens it).
    Tab,
    /// On the workspace dashboard.
    Panel,
    /// A claimed file's view (`[[files]] view`).
    File,
    /// A chip in a file view's toolbar.
    Status,
    /// A section inside the plugin's own Extensions card.
    Card,
}

impl Slot {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Slot::Tab => "tab",
            Slot::Panel => "panel",
            Slot::File => "file",
            Slot::Status => "status",
            Slot::Card => "card",
        }
    }
}

/// `[[views]]`.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct ViewDecl {
    pub(crate) id: String,
    /// What the tab, panel or chip is called (required: every view has a
    /// name a screen reader can say).
    pub(crate) title: String,
    pub(crate) slot: Slot,
    /// An icon from chimaera's set, by name.
    #[serde(default)]
    pub(crate) icon: Option<String>,
    /// 0.3, a `tab` view: a row in the sidebar (with its icon, beside
    /// Knowledge) that opens or focuses the tab, shown only while the plugin
    /// is on in that workspace. For an app-like plugin people return to; a
    /// view that opens from a file or an agent needs none.
    #[serde(default)]
    pub(crate) rail: bool,
}

/// `[[files]]`: files matching `match` open in `view` where the plugin is
/// active (Open as text is always one click away).
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileKind {
    #[serde(rename = "match")]
    pub(crate) patterns: Vec<String>,
    pub(crate) view: String,
    /// The kind's name ("LaTeX"): the Open with menu says it.
    pub(crate) label: String,
    /// How long a burst of changes to one file settles before the plugin
    /// hears `file-changed` / `file-saved`.
    #[serde(default)]
    pub(crate) debounce_ms: Option<u64>,
}

/// `[[actions]]`: an item in matching files' toolbar and menu; a click
/// calls the plugin's `on-action` with view `""`.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileAction {
    #[serde(rename = "match")]
    pub(crate) patterns: Vec<String>,
    pub(crate) label: String,
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) icon: Option<String>,
}

/// A setting's type.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SettingType {
    Bool,
    Enum,
    String,
    Number,
    /// A workspace-relative path.
    Path,
}

/// Whose value it is.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SettingScope {
    /// One value for this host.
    Host,
    /// One value per workspace.
    #[default]
    Workspace,
}

/// `[[settings]]`.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingDecl {
    pub(crate) key: String,
    #[serde(rename = "type")]
    pub(crate) kind: SettingType,
    pub(crate) default: Value,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) scope: SettingScope,
    /// `enum`'s choices.
    #[serde(default)]
    pub(crate) options: Vec<String>,
    /// `number`'s bounds.
    #[serde(default)]
    pub(crate) min: Option<f64>,
    #[serde(default)]
    pub(crate) max: Option<f64>,
}

impl SettingDecl {
    /// `value` if it is one this setting can hold, in its canonical form.
    pub(crate) fn check(&self, value: &Value) -> Result<Value, String> {
        let bad = |what: &str| Err(format!("{}: {what}", self.key));
        match self.kind {
            SettingType::Bool => match value {
                Value::Bool(_) => Ok(value.clone()),
                _ => bad("is true or false"),
            },
            SettingType::Enum => match value.as_str() {
                Some(v) if self.options.iter().any(|o| o == v) => Ok(value.clone()),
                _ => bad(&format!("is one of {}", self.options.join(", "))),
            },
            SettingType::String => match value.as_str() {
                Some(v) if v.len() <= 1024 => Ok(value.clone()),
                Some(_) => bad("is at most 1 KiB"),
                None => bad("is text"),
            },
            SettingType::Number => match value.as_f64() {
                Some(n) if self.min.is_some_and(|m| n < m) => bad("is under its minimum"),
                Some(n) if self.max.is_some_and(|m| n > m) => bad("is over its maximum"),
                Some(_) => Ok(value.clone()),
                None => bad("is a number"),
            },
            SettingType::Path => match value.as_str() {
                Some("") => Ok(value.clone()),
                Some(v) if plain_relative(v) && v.len() <= 1024 => Ok(value.clone()),
                _ => bad("is a path inside the workspace, without `..`"),
            },
        }
    }

    /// The declaration on the wire (Settings → Plugins draws it).
    pub(crate) fn json(&self) -> Value {
        json!({
            "key": self.key,
            "type": self.kind,
            "default": self.default,
            "label": self.label,
            "description": self.description,
            "scope": self.scope,
            "options": self.options,
            "min": self.min,
            "max": self.max,
        })
    }
}

impl serde::Serialize for SettingType {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(match self {
            SettingType::Bool => "bool",
            SettingType::Enum => "enum",
            SettingType::String => "string",
            SettingType::Number => "number",
            SettingType::Path => "path",
        })
    }
}

impl serde::Serialize for SettingScope {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(match self {
            SettingScope::Host => "host",
            SettingScope::Workspace => "workspace",
        })
    }
}

/// `[[programs]]`: a program the plugin may run as a job, by name only
/// (resolved by the host on the user's PATH, then in the plugin's tools).
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProgramDecl {
    pub(crate) name: String,
    /// The arguments that print its version (the card and `tool-state`).
    #[serde(default)]
    pub(crate) version: Vec<String>,
    /// What it reaches over the network ("CTAN mirrors"): disclosed on the
    /// card, part of the capability digest, not enforced (plan §1).
    #[serde(default)]
    pub(crate) network: Option<String>,
    /// Folders it is usually installed in when an installer leaves the
    /// PATH alone (an application bundle): absolute, or `~/…` for the
    /// daemon user's home. Looked in after the PATH, before the plugin's
    /// own tools; disclosed on the card, part of the capability digest.
    #[serde(default)]
    pub(crate) also: Vec<String>,
}

/// An `also` folder as an absolute path (`~/` is the daemon user's home);
/// None when there is no home to expand.
pub(crate) fn also_dir(dir: &str) -> Option<std::path::PathBuf> {
    match dir.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| std::path::PathBuf::from(h).join(rest)),
        None => Some(std::path::PathBuf::from(dir)),
    }
}

/// `also` folders: a few, each absolute or under `~/`, plain components.
fn valid_also(dir: &str) -> bool {
    let rest = dir.strip_prefix("~/").or_else(|| dir.strip_prefix('/'));
    rest.is_some_and(|rest| {
        dir.len() <= 200
            && !dir.chars().any(|c| c.is_control() || c == ':')
            && rest
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..")
    })
}

/// Programs that run anything they are given: a plugin declaring one gets
/// the strongest wording on its card. One list on every host — a manifest
/// names its programs the same way wherever it runs — matched by
/// [`is_shell`] without regard to case or a Windows extension.
pub(crate) const SHELLS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "csh",
    "tcsh",
    "python",
    "python3",
    "perl",
    "ruby",
    "node",
    "env",
    "xargs",
    "powershell",
    "pwsh",
    "cmd",
    "wscript",
    "cscript",
    "wsl",
];

/// Whether `program` (a bare name or a path, either separator) is one of
/// [`SHELLS`]: compared case-insensitively, with a trailing `.exe`, `.cmd`,
/// `.bat` or `.com` ignored, because Windows resolves `PowerShell.EXE` and
/// `powershell` to the same program.
pub(crate) fn is_shell(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = name.to_ascii_lowercase();
    let stem = [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|ext| lower.strip_suffix(ext))
        .unwrap_or(&lower);
    SHELLS.contains(&stem)
}

/// `[[tools]]`: a side program the host downloads on the user's click.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToolDecl {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    /// The `[[programs]]` it provides.
    pub(crate) programs: Vec<String>,
    #[serde(default)]
    pub(crate) home: Option<String>,
    #[serde(default)]
    pub(crate) artifacts: Vec<ArtifactDecl>,
    /// Run once after unpacking, as jobs (programs of this tool only).
    #[serde(default)]
    pub(crate) setup: Vec<SetupStep>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArtifactDecl {
    /// One of [`PLATFORMS`]: `linux-x86_64`, `linux-aarch64`, `macos-x86_64`,
    /// `macos-aarch64`, `windows-x86_64`, `windows-aarch64`.
    pub(crate) platform: String,
    pub(crate) url: String,
    pub(crate) sha256: String,
    /// Bytes; the download stops past it.
    pub(crate) size: u64,
    /// `tar`, `tar.gz`, `tar.xz`, `zip`, or `none` (the file is the program,
    /// saved under the tool's first program's name).
    pub(crate) unpack: String,
    /// Where its programs are, relative to the unpacked folder.
    #[serde(default)]
    pub(crate) bin: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetupStep {
    pub(crate) program: String,
    #[serde(default)]
    pub(crate) args: Vec<String>,
}

pub(crate) const PLATFORMS: &[&str] = &[
    "linux-x86_64",
    "linux-aarch64",
    "macos-x86_64",
    "macos-aarch64",
    "windows-x86_64",
    "windows-aarch64",
];
const UNPACKS: &[&str] = &["tar", "tar.gz", "tar.xz", "zip", "none"];
/// A tool download's ceiling, whatever it declares.
pub(crate) const DOWNLOAD_MAX: u64 = 2 << 30;
const PROGRAMS_MAX: usize = 32;
const TOOLS_MAX: usize = 8;

/// This host's platform, as artifacts name it.
pub(crate) fn this_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        ("macos", "x86_64") => Some("macos-x86_64"),
        ("macos", "aarch64") => Some("macos-aarch64"),
        ("windows", "x86_64") => Some("windows-x86_64"),
        ("windows", "aarch64") => Some("windows-aarch64"),
        _ => None,
    }
}

impl ToolDecl {
    /// The artifact for this host, if the tool has one.
    pub(crate) fn artifact(&self) -> Option<&ArtifactDecl> {
        let here = this_platform()?;
        self.artifacts.iter().find(|a| a.platform == here)
    }
}

/// A program name: what the host looks up on a PATH, never a path.
fn valid_program(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.+".contains(&b))
}

/// The host part of an https URL (`None`: not https, or no host).
pub(crate) fn https_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?;
    (!host.is_empty() && !host.contains(char::is_whitespace)).then_some(host)
}

/// `[[programs]]` and `[[tools]]`: consistent, bounded, fixed.
fn validate_programs(m: &Manifest) -> Result<(), String> {
    if m.programs.len() > PROGRAMS_MAX || m.tools.len() > TOOLS_MAX {
        return Err(format!(
            "at most {PROGRAMS_MAX} programs and {TOOLS_MAX} tools"
        ));
    }
    let mut names = BTreeSet::new();
    for p in &m.programs {
        if !valid_program(&p.name) {
            return Err(format!(
                "program {:?} must be a name (letters, digits, `_-.+`), never a path",
                p.name
            ));
        }
        if !names.insert(p.name.as_str()) {
            return Err(format!("program {:?} is declared twice", p.name));
        }
        if p.version.len() > 8 || p.version.iter().any(|a| a.len() > 64) {
            return Err(format!(
                "program {}: `version` is a few short arguments",
                p.name
            ));
        }
        if p.also.len() > 4 || !p.also.iter().all(|d| valid_also(d)) {
            return Err(format!(
                "program {}: `also` is at most 4 folders, each absolute or under `~/`, \
                 with no `..`",
                p.name
            ));
        }
        if let Some(net) = &p.network {
            if net.trim().is_empty() || net.len() > 120 || net.chars().any(char::is_control) {
                return Err(format!(
                    "program {}: `network` is one short line saying what it reaches",
                    p.name
                ));
            }
        }
    }
    let mut ids = BTreeSet::new();
    for t in &m.tools {
        if !super::valid_id(&t.id) {
            return Err(format!(
                "tool id {:?} must be lowercase letters, digits and dashes",
                t.id
            ));
        }
        if !ids.insert(t.id.as_str()) {
            return Err(format!("tool {:?} is declared twice", t.id));
        }
        short(&format!("tool {}'s name", t.id), &t.name, TITLE_MAX)?;
        let version_ok = !t.version.is_empty()
            && t.version.len() <= 64
            && t.version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b));
        if !version_ok {
            return Err(format!(
                "tool {}: version {:?} is not a version",
                t.id, t.version
            ));
        }
        if t.programs.is_empty() {
            return Err(format!("tool {}: names the programs it provides", t.id));
        }
        for p in &t.programs {
            if !names.contains(p.as_str()) {
                return Err(format!(
                    "tool {}: program {p:?} is not in [[programs]] (only declared programs run)",
                    t.id
                ));
            }
        }
        if let Some(home) = &t.home {
            if https_host(home).is_none() {
                return Err(format!("tool {}: home must be an https URL", t.id));
            }
        }
        if t.artifacts.is_empty() {
            return Err(format!(
                "tool {}: lists its downloads ([[tools.artifacts]])",
                t.id
            ));
        }
        let mut platforms = BTreeSet::new();
        for a in &t.artifacts {
            if !PLATFORMS.contains(&a.platform.as_str()) {
                return Err(format!(
                    "tool {}: platform {:?} is one of {}",
                    t.id,
                    a.platform,
                    PLATFORMS.join(", ")
                ));
            }
            if !platforms.insert(a.platform.as_str()) {
                return Err(format!("tool {}: two artifacts for {}", t.id, a.platform));
            }
            if https_host(&a.url).is_none() {
                return Err(format!("tool {}: {} is not an https URL", t.id, a.url));
            }
            let moving = [
                "/latest/",
                "/latest",
                "/daily/",
                "/nightly/",
                "/main/",
                "/master/",
            ];
            if moving.iter().any(|m| a.url.contains(m)) {
                return Err(format!(
                    "tool {}: {} names a moving release; pin a fixed one",
                    t.id, a.url
                ));
            }
            if a.sha256.len() != 64 || !a.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("tool {}: every artifact needs its sha256", t.id));
            }
            if a.size == 0 || a.size > DOWNLOAD_MAX {
                return Err(format!(
                    "tool {}: an artifact's size is 1 byte to {} GiB",
                    t.id,
                    DOWNLOAD_MAX >> 30
                ));
            }
            if !UNPACKS.contains(&a.unpack.as_str()) {
                return Err(format!(
                    "tool {}: unpack is one of {}",
                    t.id,
                    UNPACKS.join(", ")
                ));
            }
            if let Some(bin) = &a.bin {
                if !plain_relative(bin) {
                    return Err(format!("tool {}: bin {bin:?} is a relative folder", t.id));
                }
            }
        }
        for step in &t.setup {
            if !t.programs.contains(&step.program) {
                return Err(format!(
                    "tool {}: a setup step runs {:?}, which the tool doesn't provide",
                    t.id, step.program
                ));
            }
        }
    }
    Ok(())
}

/// A name a manifest gives (a view id, an action, a setting key): what
/// rides a URL segment and a JSON key.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        && !name.starts_with('.')
}

/// A relative path of plain components.
fn plain_relative(path: &str) -> bool {
    !path.is_empty()
        && std::path::Path::new(path)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

fn check_patterns(what: &str, patterns: &[String]) -> Result<(), String> {
    if patterns.is_empty() || patterns.len() > PATTERNS_MAX {
        return Err(format!("{what}: `match` names 1–{PATTERNS_MAX} patterns"));
    }
    for p in patterns {
        let ok = !p.is_empty()
            && p.len() <= PATTERN_LEN_MAX
            && !p.starts_with('/')
            && !p.split('/').any(|part| part == ".." || part == ".")
            && !p.contains('\\');
        if !ok {
            return Err(format!(
                "{what}: pattern {p:?} must be a relative glob (`*.tex`, `docs/**/*.md`)"
            ));
        }
    }
    Ok(())
}

fn short(what: &str, text: &str, max: usize) -> Result<(), String> {
    if text.trim().is_empty() || text.len() > max {
        return Err(format!("{what} must be 1–{max} characters"));
    }
    Ok(())
}

/// The 0.2 tables' consistency.
pub(crate) fn validate(m: &Manifest) -> Result<(), String> {
    validate_programs(m)?;
    if m.views.len() > VIEWS_MAX
        || m.files.len() > FILE_KINDS_MAX
        || m.actions.len() > ACTIONS_MAX
        || m.settings.len() > SETTINGS_MAX
    {
        return Err(format!(
            "at most {VIEWS_MAX} views, {FILE_KINDS_MAX} file kinds, {ACTIONS_MAX} actions and \
             {SETTINGS_MAX} settings"
        ));
    }
    let mut ids = BTreeSet::new();
    for v in &m.views {
        if !valid_name(&v.id) {
            return Err(format!(
                "view id {:?} must be 1–64 letters, digits, `_`, `-` or `.`",
                v.id
            ));
        }
        if !ids.insert(v.id.as_str()) {
            return Err(format!("view {:?} is declared twice", v.id));
        }
        short(&format!("view {}'s title", v.id), &v.title, TITLE_MAX)?;
        if v.rail {
            if v.slot != Slot::Tab {
                return Err(format!(
                    "view {:?}: only a tab view (slot = \"tab\") can have a sidebar row (rail)",
                    v.id
                ));
            }
            if m.api == "0.1" || m.api == "0.2" {
                return Err(format!("view {:?}: rail needs api = \"0.3\"", v.id));
            }
        }
    }
    if m.views.iter().filter(|v| v.rail).count() > RAIL_MAX {
        return Err(format!(
            "at most {RAIL_MAX} views have a sidebar row (rail)"
        ));
    }
    for f in &m.files {
        check_patterns(&format!("[[files]] {}", f.label), &f.patterns)?;
        short("a [[files]] label", &f.label, TITLE_MAX)?;
        match m.views.iter().find(|v| v.id == f.view) {
            Some(v) if v.slot == Slot::File => {}
            Some(_) => {
                return Err(format!(
                    "[[files]] {}: view {:?} is not a file view (slot = \"file\")",
                    f.label, f.view
                ))
            }
            None => {
                return Err(format!(
                    "[[files]] {}: no view {:?} in [[views]]",
                    f.label, f.view
                ))
            }
        }
        if f.debounce_ms.is_some_and(|d| d > DEBOUNCE_MAX_MS) {
            return Err(format!(
                "[[files]] {}: debounce_ms is at most {DEBOUNCE_MAX_MS}",
                f.label
            ));
        }
    }
    let mut actions = BTreeSet::new();
    for a in &m.actions {
        if !valid_name(&a.action) {
            return Err(format!(
                "action {:?} must be 1–64 letters, digits, `_`, `-` or `.`",
                a.action
            ));
        }
        if !actions.insert(a.action.as_str()) {
            return Err(format!("action {:?} is declared twice", a.action));
        }
        short(&format!("action {}'s label", a.action), &a.label, TITLE_MAX)?;
        check_patterns(&format!("action {}", a.action), &a.patterns)?;
    }
    let mut keys = BTreeSet::new();
    for s in &m.settings {
        if !valid_name(&s.key) {
            return Err(format!(
                "setting key {:?} must be 1–64 letters, digits, `_`, `-` or `.`",
                s.key
            ));
        }
        if !keys.insert(s.key.as_str()) {
            return Err(format!("setting {:?} is declared twice", s.key));
        }
        short(&format!("setting {}'s label", s.key), &s.label, TITLE_MAX)?;
        if let Some(d) = &s.description {
            short(
                &format!("setting {}'s description", s.key),
                d,
                DESCRIPTION_MAX,
            )?;
        }
        if s.kind == SettingType::Enum
            && (s.options.is_empty()
                || s.options.len() > OPTIONS_MAX
                || s.options
                    .iter()
                    .any(|o| o.is_empty() || o.len() > TITLE_MAX))
        {
            return Err(format!(
                "setting {}: an enum lists 1–{OPTIONS_MAX} options",
                s.key
            ));
        }
        if s.kind != SettingType::Enum && !s.options.is_empty() {
            return Err(format!("setting {}: only an enum has options", s.key));
        }
        s.check(&s.default)
            .map_err(|e| format!("setting {}'s default: {e}", s.key))?;
    }
    Ok(())
}

/// Whether workspace-relative `path` matches `pattern`: `*` and `?` stay
/// within one path component, `**` spans any number; a pattern without a
/// `/` matches the file name wherever it is (`*.tex` matches
/// `chapters/intro.tex`).
pub(crate) fn matches(pattern: &str, path: &str) -> bool {
    if !pattern.contains('/') {
        let name = path.rsplit('/').next().unwrap_or(path);
        return glob(pattern.as_bytes(), name.as_bytes());
    }
    let pat: Vec<&str> = pattern.split('/').collect();
    let parts: Vec<&str> = path.split('/').collect();
    components(&pat, &parts)
}

/// `pat` against `parts`, component by component, row by row from the end:
/// `row[j]` says whether `pat[i..]` matches `parts[j..]`. Linear in both
/// (a pattern of many `**`s tried by recursion is exponential, and a
/// manifest chooses its patterns).
fn components(pat: &[&str], parts: &[&str]) -> bool {
    let n = parts.len();
    let mut next = vec![false; n + 1];
    next[n] = true;
    for p in pat.iter().rev() {
        let mut row = vec![false; n + 1];
        for j in (0..=n).rev() {
            row[j] = if *p == "**" {
                next[j] || (j < n && row[j + 1])
            } else {
                j < n && next[j + 1] && glob(p.as_bytes(), parts[j].as_bytes())
            };
        }
        next = row;
    }
    next[0]
}

/// `*` and `?` within one component (no `/` in either side here).
fn glob(pat: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while t < text.len() {
        if p < pat.len() && (pat[p] == b'?' || pat[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == b'*' {
        p += 1;
    }
    p == pat.len()
}

/// The file kind of `m` that claims `path`, if any.
pub(crate) fn file_kind<'a>(m: &'a Manifest, path: &str) -> Option<&'a FileKind> {
    m.files
        .iter()
        .find(|f| f.patterns.iter().any(|p| matches(p, path)))
}

/// Whether `view` (a file view of `m`) may draw `path`: a file `m` claims
/// for that view, or one any of its file actions take, since an action's
/// answer may open any of its file views on that file (a genome view on a
/// plain VCF). Any file view of the plugin, for any file any of its actions
/// match: drawing is the plugin's own choice, and reading the file still
/// goes through `[access]`, the real limit on what it sees.
pub(crate) fn file_view_may_draw(m: &Manifest, view: &str, path: &str) -> bool {
    file_kind(m, path).is_some_and(|k| k.view == view)
        || m.actions
            .iter()
            .any(|a| a.patterns.iter().any(|p| matches(p, path)))
}

/// The 0.2 tables on the wire (the card, the file-kind dispatch, the file
/// menus, Settings → Plugins).
pub(crate) fn wire(m: &Manifest) -> Value {
    json!({
        "views": m.views.iter().map(|v| json!({
            "id": v.id, "title": v.title, "slot": v.slot.as_str(), "icon": v.icon,
            "rail": v.rail,
        })).collect::<Vec<_>>(),
        "files": m.files.iter().map(|f| json!({
            "match": f.patterns, "view": f.view, "label": f.label,
        })).collect::<Vec<_>>(),
        "actions": m.actions.iter().map(|a| json!({
            "match": a.patterns, "label": a.label, "action": a.action, "icon": a.icon,
        })).collect::<Vec<_>>(),
        "settings": m.settings.iter().map(SettingDecl::json).collect::<Vec<_>>(),
        "programs": m.programs.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
        "tools": m.tools.iter().map(|t| {
            let a = t.artifact();
            json!({
                "id": t.id,
                "name": t.name,
                "version": t.version,
                "programs": t.programs,
                "home": t.home,
                // What Install would download here (none: no build for
                // this host).
                "download": a.map(|a| json!({
                    "host": https_host(&a.url),
                    "size": a.size,
                })),
            })
        }).collect::<Vec<_>>(),
    })
}

/// The platform's per-daemon half (on `AppState`): output folders,
/// durable data, surfaces, screens' invalidation and activity, and file
/// events. Hot state except `pdata` and the output folders themselves.
pub(crate) struct Platform {
    /// Where output folders live (`output::root_for`).
    pub(crate) output_root: std::path::PathBuf,
    pub(crate) usage: std::sync::Mutex<super::output::Usage>,
    pub(crate) data: super::pdata::PluginData,
    pub(crate) surfaces: std::sync::Mutex<super::surfaces::Surfaces>,
    pub(crate) screens: std::sync::Mutex<super::screens::Screens>,
    pub(crate) files: std::sync::Mutex<super::files::Files>,
    pub(crate) files_wake: std::sync::Arc<tokio::sync::Notify>,
    /// The file-events worker is running (`files::spawn_worker`).
    pub(crate) worker: std::sync::atomic::AtomicBool,
    /// Programs running as jobs, and the ones waiting (`jobs`).
    pub(crate) jobs: super::jobs::Jobs,
    /// Tool installs in flight (`toolchain`).
    pub(crate) installs: super::toolchain::Installs,
    /// Web views: grants, data tickets, unpacked bundles (`web`).
    pub(crate) web: super::web::Web,
    /// Calls from plugins to their pages (`web_calls`), and the headless
    /// pages that answer when no window shows one (`web_headless`).
    pub(crate) web_calls: super::web_calls::WebCalls,
    pub(crate) web_headless: super::web_headless::Headless,
    /// Views opened beside a session, per session (`reveal`).
    pub(crate) reveals: super::reveal::Reveals,
    /// Files a person has open elsewhere, and who waits for them (`holds`).
    pub(crate) holds: super::holds::Holds,
    /// Package writes: per-plugin rate windows and the writer limit
    /// (`package`).
    pub(crate) package: super::package::Writes,
}

impl Platform {
    pub(crate) fn new(data_dir: &std::path::Path) -> Self {
        Platform {
            output_root: super::output::root_for(data_dir),
            usage: Default::default(),
            data: Default::default(),
            surfaces: Default::default(),
            screens: Default::default(),
            files: Default::default(),
            files_wake: Default::default(),
            worker: Default::default(),
            jobs: Default::default(),
            installs: Default::default(),
            web: Default::default(),
            web_calls: Default::default(),
            web_headless: Default::default(),
            reveals: Default::default(),
            holds: Default::default(),
            package: Default::default(),
        }
    }
}

/// A removed plugin: its surfaces, screens' state, file events, durable
/// data and output folders.
pub(crate) async fn forget_plugin(state: &std::sync::Arc<crate::AppState>, plugin: &str) {
    let p = &state.plugin_platform;
    crate::lock(&p.surfaces).forget_plugin(plugin);
    crate::lock(&p.screens).forget_plugin(plugin);
    crate::lock(&p.files).forget_plugin(plugin);
    super::holds::forget_plugin(state, plugin);
    super::jobs::cancel_where(state, plugin, None);
    let state = state.clone();
    let plugin = plugin.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        super::pdata::forget_plugin(&state, &plugin);
        super::output::forget_plugin(&state, &plugin);
        super::toolchain::forget_plugin(&state, &plugin);
    })
    .await;
}

/// A deleted workspace: every plugin's platform state for it, off the
/// caller's path.
pub(crate) fn forget_workspace(state: &std::sync::Arc<crate::AppState>, ws: &str) {
    let p = &state.plugin_platform;
    crate::lock(&p.surfaces).forget_workspace(ws);
    crate::lock(&p.screens).forget_workspace(ws);
    crate::lock(&p.files).forget_workspace(ws);
    super::holds::forget_workspace(state, ws);
    for m in super::catalog(state).iter() {
        super::jobs::cancel_where(state, &m.id, Some(ws));
    }
    let state = state.clone();
    let ws = ws.to_string();
    tokio::task::spawn_blocking(move || {
        super::pdata::forget_workspace(&state, &ws);
        super::output::forget_workspace(&state.plugin_platform.output_root, &ws);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells_match_whatever_the_case_or_windows_extension() {
        for program in [
            "sh",
            "bash",
            "PowerShell.EXE",
            "pwsh",
            "cmd.exe",
            r"C:\Windows\System32\cmd.exe",
            "/bin/sh",
            "Python3",
        ] {
            assert!(is_shell(program), "{program}");
        }
        for program in ["latexmk", "typst", "shell", "cmdline.exe", "git"] {
            assert!(!is_shell(program), "{program}");
        }
    }

    #[test]
    fn globs_match_like_a_shell() {
        assert!(matches("*.tex", "main.tex"));
        assert!(matches("*.tex", "chapters/intro.tex"));
        assert!(!matches("*.tex", "main.texx"));
        assert!(matches("docs/*.md", "docs/a.md"));
        assert!(!matches("docs/*.md", "docs/sub/a.md"));
        assert!(matches("docs/**/*.md", "docs/a.md"));
        assert!(matches("docs/**/*.md", "docs/sub/deeper/a.md"));
        assert!(matches("**/Makefile", "Makefile"));
        assert!(matches("ma?n.typ", "main.typ"));
        assert!(matches("*", "anything"));
        assert!(!matches("a*b", "a/b"));
        assert!(matches("docs/**", "docs/a/b.md"));
        assert!(matches("a/**/**/b", "a/b"));
        assert!(!matches("a/**/b", "a/x/c"));
        // Many `**`s (within a manifest's pattern cap) cost no more than a few.
        let many = format!("{}x", "**/".repeat(41));
        let started = std::time::Instant::now();
        assert!(!matches(&many, "a/b/c/d/e/f/g"));
        assert!(matches(&many, "a/b/c/d/e/f/x"));
        assert!(started.elapsed() < std::time::Duration::from_millis(100));
    }

    fn manifest(extra: &str) -> Result<Manifest, String> {
        super::super::parse_manifest(&format!(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\napi = \"0.2\"\n{extra}"
        ))
    }

    #[test]
    fn a_programs_usual_folders_are_absolute_or_home_and_few() {
        let with = |also: &str| {
            manifest(&format!(
                "[[programs]]\nname = \"soffice\"\nalso = {also}\n"
            ))
        };
        assert!(with(r#"["/Applications/LibreOffice.app/Contents/MacOS"]"#).is_ok());
        assert!(with(r#"["~/Applications/LibreOffice.app/Contents/MacOS"]"#).is_ok());
        for bad in [
            r#"["Applications/X"]"#,
            r#"["/opt/../etc"]"#,
            r#"["~/./x"]"#,
            r#"["~user/x"]"#,
            r#"["/a:/b"]"#,
            r#"["/a//b"]"#,
            r#"["/a", "/b", "/c", "/d", "/e"]"#,
        ] {
            let err = with(bad).unwrap_err();
            assert!(err.contains("`also`"), "{bad}: {err}");
        }
    }

    #[test]
    fn a_name_is_words_without_control_characters() {
        // `name` as TOML source (`\u001B` is TOML's escape for ESC).
        let with = |name: &str| {
            super::super::parse_manifest(&format!(
                "id = \"demo\"\nname = \"{name}\"\nversion = \"0.1.0\"\nsummary = \"x\"\napi = \"0.2\"\n"
            ))
        };
        assert!(with("Demo").is_ok());
        let escaped = with(r"Evil\u001B[2KGood").unwrap_err();
        assert!(escaped.contains("control characters"), "{escaped}");
        assert!(with("  ").unwrap_err().contains("the name"));
    }

    /// Every host a daemon runs on picks its own `[[tools.artifacts]]`
    /// entry; Windows hosts included.
    #[test]
    fn this_host_names_its_tool_downloads() {
        let here = this_platform().expect("a platform for this host");
        assert!(PLATFORMS.contains(&here), "{here}");
        assert_eq!(here.starts_with("windows-"), cfg!(windows), "{here}");
    }

    #[test]
    fn the_tables_are_checked() {
        let good = manifest(
            r#"
[[views]]
id = "document"
title = "Document"
slot = "file"

[[files]]
match = ["*.tex"]
view = "document"
label = "LaTeX"

[[actions]]
match = ["*.md"]
label = "Export PDF"
action = "export-pdf"

[[settings]]
key = "engine"
type = "enum"
options = ["pdflatex", "xelatex"]
default = "pdflatex"
label = "Engine"
"#,
        )
        .unwrap();
        assert_eq!(file_kind(&good, "a/b.tex").unwrap().label, "LaTeX");
        assert!(file_kind(&good, "a/b.md").is_none());

        for (bad, why) in [
            (
                "[[files]]\nmatch = [\"*.tex\"]\nview = \"nope\"\nlabel = \"L\"",
                "no view",
            ),
            (
                "[[views]]\nid = \"t\"\ntitle = \"T\"\nslot = \"tab\"\n[[files]]\nmatch = [\"*.tex\"]\nview = \"t\"\nlabel = \"L\"",
                "not a file view",
            ),
            (
                "[[views]]\nid = \"a b\"\ntitle = \"T\"\nslot = \"tab\"",
                "view id",
            ),
            (
                "[[settings]]\nkey = \"n\"\ntype = \"number\"\ndefault = \"x\"\nlabel = \"N\"",
                "default",
            ),
            (
                "[[settings]]\nkey = \"e\"\ntype = \"enum\"\ndefault = \"c\"\noptions = [\"a\"]\nlabel = \"E\"",
                "default",
            ),
            (
                "[[actions]]\nmatch = [\"../*.md\"]\nlabel = \"X\"\naction = \"x\"",
                "relative glob",
            ),
        ] {
            let err = manifest(bad).err().unwrap_or_default();
            assert!(err.contains(why), "{bad}: {err}");
        }
        // 0.1 can't declare them.
        let err = super::super::parse_manifest(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\napi = \"0.1\"\n\
             [[views]]\nid = \"t\"\ntitle = \"T\"\nslot = \"tab\"",
        )
        .err()
        .unwrap();
        assert!(err.contains("0.2"), "{err}");
    }

    #[test]
    fn settings_check_their_values() {
        let m = manifest(
            "[[settings]]\nkey = \"n\"\ntype = \"number\"\ndefault = 3\nmin = 1\nmax = 5\nlabel = \"N\"\n\
             [[settings]]\nkey = \"p\"\ntype = \"path\"\ndefault = \"\"\nlabel = \"P\"",
        )
        .unwrap();
        let n = &m.settings[0];
        assert!(n.check(&json!(4)).is_ok());
        assert!(n.check(&json!(9)).is_err());
        assert!(n.check(&json!("4")).is_err());
        let p = &m.settings[1];
        assert!(p.check(&json!("main.tex")).is_ok());
        assert!(p.check(&json!("../x")).is_err());
        assert!(p.check(&json!("/etc")).is_err());
    }
}
