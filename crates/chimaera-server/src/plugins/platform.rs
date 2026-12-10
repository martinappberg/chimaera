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
    /// It may ask the user a question while it runs (a password, a sign-in
    /// code, a host key), through `SSH_ASKPASS`: a job that says `ask`
    /// gets the host's helper, and the question shows in the plugin's own
    /// view (`signin` node). On the card, part of the capability digest.
    #[serde(default)]
    pub(crate) asks: bool,
    /// What it may leave running after its job ends ("a connection open
    /// after it ends"): a job that says `keep` is not stopped as a whole
    /// process group when it exits cleanly. On the card, part of the
    /// capability digest.
    #[serde(default)]
    pub(crate) keeps: Option<String>,
}

/// An `also` folder as an absolute path on this host (`~/` is the daemon
/// user's home), read with this host's own path rules. None when there is
/// no home to expand, when it is not absolute here (a `/opt/…` folder has
/// no drive on Windows, so only `~/` folders apply there), when a part is
/// `.` or `..`, or when looking at it could reach another machine
/// (`paths::may_touch`: a share is allowed only on the server the home
/// itself is on).
pub(crate) fn also_dir(dir: &str) -> Option<std::path::PathBuf> {
    use std::path::Component;
    let (path, bases) = match dir.strip_prefix("~/") {
        Some(rest) => {
            let home = chimaera_core::paths::home_dir()?;
            (home.join(rest), vec![home])
        }
        None => (std::path::PathBuf::from(dir), Vec::new()),
    };
    let plain = path.is_absolute()
        && path
            .components()
            .all(|c| !matches!(c, Component::CurDir | Component::ParentDir));
    (plain && chimaera_core::paths::may_touch(&path, &bases)).then_some(path)
}

/// `also` folders: a few, each absolute or under `~/`, plain components
/// separated by `/` (a manifest means the same folder on every host, so a
/// `\`, which Windows reads as a separator, is refused everywhere).
fn valid_also(dir: &str) -> bool {
    let rest = dir.strip_prefix("~/").or_else(|| dir.strip_prefix('/'));
    rest.is_some_and(|rest| {
        dir.len() <= 200
            && !dir.chars().any(|c| c.is_control() || c == ':' || c == '\\')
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
    "sh", "bash", "zsh", "fish", "dash", "ksh", "csh", "tcsh", "python", "python3", "perl", "ruby",
    "node", "env", "xargs",
    // Windows programs that run a script, a command line or a library
    // they are handed.
    "wscript", "cscript", "mshta", "rundll32", "regsvr32", "msiexec", "forfiles",
];

/// Windows shells and launchers (the Python launcher `py` among them): each
/// runs whatever command it is given, and started bare or with flags alone
/// (`pwsh -NoLogo`) it is an interactive session, which is how
/// `episodes.rs` reads a terminal command. Part of [`is_shell`]'s list too.
pub(crate) const WINDOWS_SHELLS: [&str; 5] = ["pwsh", "powershell", "cmd", "wsl", "py"];

/// Whether `program` (a bare name or a path, either separator) is one of
/// [`SHELLS`] or [`WINDOWS_SHELLS`]: compared case-insensitively, with a
/// trailing `.exe`, `.cmd`, `.bat` or `.com` ignored, because Windows
/// resolves `PowerShell.EXE` and `powershell` to the same program.
pub(crate) fn is_shell(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = name.to_ascii_lowercase();
    let stem = [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|ext| lower.strip_suffix(ext))
        .unwrap_or(&lower);
    SHELLS.contains(&stem) || WINDOWS_SHELLS.contains(&stem)
}

/// What a `[[tools]]` entry downloads: programs (the default), or data
/// packs that are only ever read (0.6).
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ToolKind {
    #[default]
    Programs,
    Data,
}

impl ToolKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ToolKind::Programs => "programs",
            ToolKind::Data => "data",
        }
    }
}

/// `[[tools]]`: a side program the host downloads on the user's click, or
/// (`kind = "data"`, 0.6) a set of data packs the plugin reads through the
/// host and nothing runs.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToolDecl {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: ToolKind,
    /// A program tool's version (a data tool's packs carry their own).
    #[serde(default)]
    pub(crate) version: String,
    /// The `[[programs]]` it provides (none for a data tool).
    #[serde(default)]
    pub(crate) programs: Vec<String>,
    #[serde(default)]
    pub(crate) home: Option<String>,
    #[serde(default)]
    pub(crate) artifacts: Vec<ArtifactDecl>,
    /// Run once after unpacking, as jobs (programs of this tool only).
    #[serde(default)]
    pub(crate) setup: Vec<SetupStep>,
    /// A data tool's packs, each installed on its own click.
    #[serde(default)]
    pub(crate) packs: Vec<PackDecl>,
}

/// `[[tools.packs]]`: one data pack, the same download on every platform.
/// No `bin`, `setup` or `programs`: unknown keys are refused at parse.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackDecl {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    /// Always `"any"`: a pack is data, the same bytes everywhere.
    pub(crate) platform: String,
    pub(crate) url: String,
    pub(crate) sha256: String,
    /// Bytes; the download stops past it.
    pub(crate) size: u64,
    /// `tar`, `tar.gz`, `tar.xz` or `zip`.
    pub(crate) unpack: String,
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
/// A pack is an archive of files: `none` would name a lone file after a
/// program, and a pack has none.
const PACK_UNPACKS: &[&str] = &["tar", "tar.gz", "tar.xz", "zip"];
/// A tool download's ceiling, whatever it declares.
pub(crate) const DOWNLOAD_MAX: u64 = 2 << 30;
const PROGRAMS_MAX: usize = 32;
const TOOLS_MAX: usize = 8;
/// A data pack's platform: the only one it may name.
pub(crate) const PLATFORM_ANY: &str = "any";
/// Packs per plugin, all its data tools together.
pub(crate) const PACKS_MAX: usize = 16;
/// A pack download's ceiling.
pub(crate) const PACK_DOWNLOAD_MAX: u64 = 512 << 20;
/// The first API with data tools (and `tool-read`).
const DATA_API: (u64, u64) = (0, 6);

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
    /// The artifact for this host, if the tool has one (a data tool has
    /// none: its packs are its downloads).
    pub(crate) fn artifact(&self) -> Option<&ArtifactDecl> {
        let here = this_platform()?;
        self.artifacts.iter().find(|a| a.platform == here)
    }

    pub(crate) fn is_data(&self) -> bool {
        self.kind == ToolKind::Data
    }

    pub(crate) fn pack(&self, id: &str) -> Option<&PackDecl> {
        self.packs.iter().find(|p| p.id == id)
    }
}

/// A tool's or pack's version: what names its folder, so never `.`, `..`
/// or another dot-name (the plugin's own folder, or a name swept as an
/// install's leftover and refused by `tool-read`).
fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && !v.starts_with('.')
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

/// A URL that names a release that moves (a pinned sha256 would then stop
/// matching, or worse, match only by accident of timing).
fn moving_release(url: &str) -> bool {
    [
        "/latest/",
        "/latest",
        "/daily/",
        "/nightly/",
        "/main/",
        "/master/",
    ]
    .iter()
    .any(|m| url.contains(m))
}

fn valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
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
        if let Some(keeps) = &p.keeps {
            // Read on the card's Can line: no control or direction character.
            if keeps.trim().is_empty()
                || keeps.len() > 120
                || !keeps.chars().all(|c| super::surfaces::plain_char(c, false))
            {
                return Err(format!(
                    "program {}: `keeps` is one short line saying what it leaves running",
                    p.name
                ));
            }
        }
    }
    let mut ids = BTreeSet::new();
    let mut packs = 0;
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
        if let Some(home) = &t.home {
            if https_host(home).is_none() {
                return Err(format!("tool {}: home must be an https URL", t.id));
            }
        }
        if t.is_data() {
            packs += t.packs.len();
            if packs > PACKS_MAX {
                return Err(format!(
                    "at most {PACKS_MAX} data packs a plugin (all its data tools together)"
                ));
            }
            validate_data_tool(m, t)?;
            continue;
        }
        if !t.packs.is_empty() {
            return Err(format!(
                "tool {}: only a data tool (kind = \"data\") has packs",
                t.id
            ));
        }
        if !valid_version(&t.version) {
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
            if moving_release(&a.url) {
                return Err(format!(
                    "tool {}: {} names a moving release; pin a fixed one",
                    t.id, a.url
                ));
            }
            if !valid_sha256(&a.sha256) {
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

/// A data tool (0.6): packs only, each a fixed, checked download of plain
/// files for every platform.
fn validate_data_tool(m: &Manifest, t: &ToolDecl) -> Result<(), String> {
    if super::api_parts(&m.api).is_none_or(|v| v < DATA_API) {
        return Err(format!(
            "tool {}: kind = \"data\" needs api = \"0.6\" or later",
            t.id
        ));
    }
    for (field, empty) in [
        ("programs", t.programs.is_empty()),
        ("artifacts", t.artifacts.is_empty()),
        ("setup", t.setup.is_empty()),
        ("version", t.version.is_empty()),
    ] {
        if !empty {
            return Err(format!(
                "tool {}: a data tool has no {field} (it lists [[tools.packs]], each with its \
                 own version, and nothing in it runs)",
                t.id
            ));
        }
    }
    if t.packs.is_empty() {
        return Err(format!(
            "tool {}: a data tool lists its packs ([[tools.packs]])",
            t.id
        ));
    }
    let mut ids = BTreeSet::new();
    for p in &t.packs {
        if !super::valid_id(&p.id) {
            return Err(format!(
                "tool {}: pack id {:?} must be lowercase letters, digits and dashes",
                t.id, p.id
            ));
        }
        if !ids.insert(p.id.as_str()) {
            return Err(format!("tool {}: pack {:?} is declared twice", t.id, p.id));
        }
        let what = format!("tool {} pack {}", t.id, p.id);
        short(&format!("{what}'s name"), &p.name, TITLE_MAX)?;
        // "current" is the name of the link that points at a version.
        if !valid_version(&p.version) || p.version == "current" {
            return Err(format!("{what}: version {:?} is not a version", p.version));
        }
        if p.platform != PLATFORM_ANY {
            return Err(format!(
                "{what}: platform is \"{PLATFORM_ANY}\" (a pack is the same data everywhere)"
            ));
        }
        if https_host(&p.url).is_none() {
            return Err(format!("{what}: {} is not an https URL", p.url));
        }
        if moving_release(&p.url) {
            return Err(format!(
                "{what}: {} names a moving release; pin a fixed one",
                p.url
            ));
        }
        if !valid_sha256(&p.sha256) {
            return Err(format!("{what}: sha256 is 64 hex digits"));
        }
        if p.size == 0 || p.size > PACK_DOWNLOAD_MAX {
            return Err(format!(
                "{what}: size is 1 byte to {} MiB",
                PACK_DOWNLOAD_MAX >> 20
            ));
        }
        if !PACK_UNPACKS.contains(&p.unpack.as_str()) {
            return Err(format!(
                "{what}: unpack is one of {}",
                PACK_UNPACKS.join(", ")
            ));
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
            if t.is_data() {
                return json!({
                    "id": t.id,
                    "name": t.name,
                    "kind": t.kind.as_str(),
                    "version": "",
                    "programs": [],
                    "home": t.home,
                    "download": null,
                    "packs": t.packs.iter().map(|p| json!({
                        "id": p.id,
                        "name": p.name,
                        "version": p.version,
                        "download": {"host": https_host(&p.url), "size": p.size},
                    })).collect::<Vec<_>>(),
                });
            }
            let a = t.artifact();
            json!({
                "id": t.id,
                "name": t.name,
                "kind": t.kind.as_str(),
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
    /// Data pack reads: per-plugin rate windows and the reader limit
    /// (`packs`).
    pub(crate) packs: super::packs::PackReads,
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
            packs: Default::default(),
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
            "py.exe",
            "mshta",
            "RunDll32.exe",
            "wsl",
        ] {
            assert!(is_shell(program), "{program}");
        }
        for program in ["latexmk", "typst", "shell", "cmdline.exe", "git", "pyright"] {
            assert!(!is_shell(program), "{program}");
        }
    }

    #[test]
    fn an_also_folder_is_written_with_slashes_only() {
        assert!(valid_also("/Applications/LibreOffice.app/Contents/MacOS"));
        assert!(valid_also("~/Applications/X.app"));
        for bad in [
            r"/\host\share\bin",
            r"~/a\..\b",
            "//host/share",
            "/a/../b",
            "C:/x",
            "relative/x",
        ] {
            assert!(!valid_also(bad), "{bad}");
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

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// A 0.6 manifest with a data tool whose one pack has `pack` as its
    /// body (TOML lines), after `tool` lines on the tool itself.
    fn data_manifest(api: &str, tool: &str, pack: &str) -> Result<Manifest, String> {
        super::super::parse_manifest(&format!(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
             api = \"{api}\"\n[[tools]]\nid = \"icons\"\nname = \"Icon packs\"\n\
             kind = \"data\"\n{tool}\n[[tools.packs]]\n{pack}\n"
        ))
    }

    fn pack_lines(over: &[(&str, &str)]) -> String {
        let mut fields = vec![
            ("id", "\"lucide\"".to_string()),
            ("name", "\"Lucide\"".to_string()),
            ("version", "\"1.83.0\"".to_string()),
            ("platform", "\"any\"".to_string()),
            (
                "url",
                "\"https://example.org/packs/lucide-1.83.0.zip\"".to_string(),
            ),
            ("sha256", format!("\"{SHA}\"")),
            ("size", "786022".to_string()),
            ("unpack", "\"zip\"".to_string()),
        ];
        for (k, v) in over {
            match fields.iter_mut().find(|(f, _)| f == k) {
                Some(slot) => slot.1 = v.to_string(),
                None => fields.push((k, v.to_string())),
            }
        }
        fields
            .into_iter()
            .filter(|(_, v)| v != "-")
            .map(|(k, v)| format!("{k} = {v}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_data_tool_declares_packs_and_the_card_says_them() {
        let m = data_manifest(
            "0.6",
            "home = \"https://example.org/packs\"",
            &pack_lines(&[]),
        )
        .unwrap();
        let t = &m.tools[0];
        assert_eq!(t.kind, ToolKind::Data);
        assert!(t.version.is_empty() && t.programs.is_empty());
        assert_eq!(t.pack("lucide").unwrap().size, 786022);
        assert!(t.artifact().is_none());
        let card = wire(&m);
        assert_eq!(
            card["tools"][0],
            json!({
                "id": "icons", "name": "Icon packs", "kind": "data", "version": "",
                "programs": [], "home": "https://example.org/packs", "download": null,
                "packs": [{"id": "lucide", "name": "Lucide", "version": "1.83.0",
                           "download": {"host": "example.org", "size": 786022}}],
            })
        );
        // A program tool says its kind too, and is otherwise as before.
        let p = manifest(
            "[[programs]]\nname = \"jq\"\n[[tools]]\nid = \"jq\"\nname = \"jq\"\n\
             version = \"1.7\"\nprograms = [\"jq\"]\n[[tools.artifacts]]\n\
             platform = \"linux-x86_64\"\nurl = \"https://example.org/jq\"\n\
             sha256 = \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"\n\
             size = 10\nunpack = \"none\"\n",
        )
        .unwrap();
        assert_eq!(p.tools[0].kind, ToolKind::Programs);
        assert_eq!(wire(&p)["tools"][0]["kind"], "programs");
        assert!(wire(&p)["tools"][0].get("packs").is_none());
    }

    #[test]
    fn a_data_tool_is_refused_what_it_may_not_have() {
        let ok = pack_lines(&[]);
        let second = |id: &str| {
            format!(
                "{ok}\n[[tools.packs]]\n{}",
                pack_lines(&[("id", &format!("\"{id}\""))])
            )
        };
        let seventeen = (0..17)
            .map(|i| pack_lines(&[("id", &format!("\"p{i}\""))]))
            .collect::<Vec<_>>()
            .join("\n[[tools.packs]]\n");
        let too_big = (PACK_DOWNLOAD_MAX + 1).to_string();
        let cases: Vec<(&str, String, String, &str)> = vec![
            (
                "programs",
                "0.6".into(),
                "programs = [\"x\"]".into(),
                "has no programs",
            ),
            (
                "artifacts",
                "0.6".into(),
                format!(
                    "[[tools.artifacts]]\nplatform = \"linux-x86_64\"\n\
                     url = \"https://example.org/x\"\nsha256 = \"{SHA}\"\nsize = 1\n\
                     unpack = \"zip\""
                ),
                "has no artifacts",
            ),
            (
                "setup",
                "0.6".into(),
                "[[tools.setup]]\nprogram = \"x\"".into(),
                "has no setup",
            ),
            (
                "version",
                "0.6".into(),
                "version = \"1.0\"".into(),
                "has no version",
            ),
            (
                "old api",
                "0.5".into(),
                String::new(),
                "needs api = \"0.6\"",
            ),
        ];
        for (label, api, tool, why) in cases {
            // `[[tools.artifacts]]` / `[[tools.setup]]` must come after the
            // tool's own keys and before its packs.
            let err = data_manifest(&api, &tool, &ok).unwrap_err();
            assert!(err.contains(why), "{label}: {err}");
        }
        // No packs at all.
        let err = super::super::parse_manifest(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
             api = \"0.6\"\n[[tools]]\nid = \"icons\"\nname = \"Icons\"\nkind = \"data\"\n",
        )
        .unwrap_err();
        assert!(err.contains("lists its packs"), "{err}");
        for (label, pack, why) in [
            ("duplicate", second("lucide"), "declared twice"),
            ("bad id", pack_lines(&[("id", "\"A+b\"")]), "pack id"),
            (
                "platform",
                pack_lines(&[("platform", "\"linux-x86_64\"")]),
                "platform is \"any\"",
            ),
            (
                "unpack none",
                pack_lines(&[("unpack", "\"none\"")]),
                "unpack is one of",
            ),
            (
                "unpack rar",
                pack_lines(&[("unpack", "\"rar\"")]),
                "unpack is one of",
            ),
            (
                "http",
                pack_lines(&[("url", "\"http://example.org/p.zip\"")]),
                "not an https URL",
            ),
            (
                "moving",
                pack_lines(&[("url", "\"https://example.org/releases/latest/p.zip\"")]),
                "moving release",
            ),
            ("short sha", pack_lines(&[("sha256", "\"abc\"")]), "64 hex"),
            (
                "not hex",
                pack_lines(&[("sha256", &format!("\"{}\"", "g".repeat(64)))]),
                "64 hex",
            ),
            ("zero size", pack_lines(&[("size", "0")]), "size is 1 byte"),
            (
                "over the cap",
                pack_lines(&[("size", &too_big)]),
                "size is 1 byte",
            ),
            (
                "version",
                pack_lines(&[("version", "\"1 0\"")]),
                "not a version",
            ),
            (
                "current",
                pack_lines(&[("version", "\"current\"")]),
                "not a version",
            ),
            ("dot", pack_lines(&[("version", "\".\"")]), "not a version"),
            (
                "dotdot",
                pack_lines(&[("version", "\"..\"")]),
                "not a version",
            ),
            (
                "dot-name",
                pack_lines(&[("version", "\".x\"")]),
                "not a version",
            ),
            ("bin", pack_lines(&[("bin", "\"bin\"")]), "unknown field"),
            ("setup", pack_lines(&[("setup", "[]")]), "unknown field"),
            ("no platform", pack_lines(&[("platform", "-")]), "platform"),
            ("too many", seventeen, "at most 16 data packs"),
        ] {
            let err = data_manifest("0.6", "", &pack).unwrap_err();
            assert!(err.contains(why), "{label}: {err}");
        }
        // Sixteen is the cap, across every data tool of the plugin.
        let eight = |prefix: &str| {
            (0..8)
                .map(|i| pack_lines(&[("id", &format!("\"{prefix}{i}\""))]))
                .collect::<Vec<_>>()
                .join("\n[[tools.packs]]\n")
        };
        let two_tools = |second_count: usize| {
            let more = (0..second_count)
                .map(|i| pack_lines(&[("id", &format!("\"b{i}\""))]))
                .collect::<Vec<_>>()
                .join("\n[[tools.packs]]\n");
            super::super::parse_manifest(&format!(
                "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
                 api = \"0.6\"\n[[tools]]\nid = \"a\"\nname = \"A\"\nkind = \"data\"\n\
                 [[tools.packs]]\n{}\n[[tools]]\nid = \"b\"\nname = \"B\"\n\
                 kind = \"data\"\n[[tools.packs]]\n{more}\n",
                eight("a")
            ))
        };
        two_tools(8).expect("sixteen packs in two tools");
        assert!(two_tools(9).unwrap_err().contains("at most 16 data packs"));
    }

    #[test]
    fn a_program_tool_has_no_packs_and_no_any_platform() {
        let base = format!(
            "[[programs]]\nname = \"jq\"\n[[tools]]\nid = \"jq\"\nname = \"jq\"\n\
             version = \"1.7\"\nprograms = [\"jq\"]\n[[tools.artifacts]]\n\
             url = \"https://example.org/jq\"\nsha256 = \"{SHA}\"\nsize = 10\n\
             unpack = \"none\"\n"
        );
        let with = |platform: &str, extra: &str| {
            super::super::parse_manifest(&format!(
                "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
                 api = \"0.6\"\n{base}platform = \"{platform}\"\n{extra}"
            ))
        };
        with("linux-x86_64", "").unwrap();
        let err = with("any", "").unwrap_err();
        assert!(err.contains("platform \"any\" is one of"), "{err}");
        let err = with(
            "linux-x86_64",
            &format!("[[tools.packs]]\n{}", pack_lines(&[])),
        )
        .unwrap_err();
        assert!(err.contains("only a data tool"), "{err}");
        // A program tool still needs its version and programs.
        let err = super::super::parse_manifest(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
             api = \"0.6\"\n[[tools]]\nid = \"jq\"\nname = \"jq\"\n",
        )
        .unwrap_err();
        assert!(err.contains("is not a version"), "{err}");
        // Nor may a program tool's version name a dot-folder.
        for v in [".", "..", ".x"] {
            let err = super::super::parse_manifest(
                &format!(
                    "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
                 api = \"0.6\"\n{base}platform = \"linux-x86_64\"\n"
                )
                .replace("version = \"1.7\"", &format!("version = \"{v}\"")),
            )
            .unwrap_err();
            assert!(err.contains("is not a version"), "{v}: {err}");
        }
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
