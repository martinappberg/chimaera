//! Active content a `package-write` may not add (API 0.6): embedded (OLE)
//! objects and controls, external relationships other than web links,
//! run-program, macro and file actions, and DDE fields. What the starting
//! package can already do may stay, move or be repeated; something new is
//! refused. `package.rs` calls [`refuse_added`] after the edit's parts are
//! opened and before the temp file is made, so a refusal leaves nothing
//! behind and never touches the target.
//!
//! **The rule: what the deck can do, not how many times.** Each kind below
//! is a key. The write is refused when a part it writes (replaced or added,
//! or every part of a template with no baseline) holds a key that the
//! starting package holds nowhere: not in any of its XML and `.rels` parts,
//! touched or not. A duplicated slide that repeats the original's file link,
//! linked picture, action or embedded object (even with its own copy of the
//! payload) adds nothing the deck could not do already. Until PR #425 the
//! rule was a count over the touched parts (more occurrences in the new
//! versions than in the old ones was refused), which refused such a
//! duplicate. The starting package is the target for an edit in place and
//! a workspace `source` for a write made from it; a template from the
//! plugin's own output folder ([`Baseline::Empty`]) has none, so everything
//! active in it counts as added.
//!
//! | Kind | Key: what makes two the same | Allowed when new |
//! |---|---|---|
//! | Embedded object or control | A relationship of an internal target in a `.rels` part whose `Type` ends in `oleObject`, `package`, `control` or `activeXControlBinary`: its type and the sha256 of the bytes it targets (its own copy under a new name is the same; changed bytes are not). A payload replaced under a relationship the write did not touch is judged the same way. A dangling one (no such part) does nothing and is not counted | A chart's own data workbook (below) |
//! | Placing element | An element named `oleObj`, `control` or `OLEObject`: its name | — |
//! | External relationship | `TargetMode` other than `Internal` (trimmed, any case), or a `Target` with a URI scheme or starting with `//` or `\`: its type, its target and its target mode | A `hyperlink` relationship to `http://` or `https://` |
//! | Web address used as a source | A reference to an external http(s) `hyperlink` relationship from any element but `hlinkClick`, `hlinkHover` or `hlinkMouseOver` (any attribute of its source part whose value is its `Id`): the address | References from those three; an `Id` nothing refers to |
//! | Action | An attribute named `action` on any element: its value, trimmed, lower case. An animation `cmd` of type `verb` (opens an embedded object): its `cmd` | Empty, or `ppaction://` with the verb `hlinksldjump`, `hlinkshowjump`, `customshow`, `noaction` or `media` |
//! | DDE field | A `fldSimple` `instr`, the `instrText` runs of a field (from its `fldChar` begin to its separate or end) whose first word is `DDE` or `DDEAUTO`, or a formula (`f`) holding `|`: the instruction | None |
//!
//! The placing elements are keyed by their name only: an element alone gives
//! the deck nothing without the relationship and payload it names, and
//! those are judged on their own, so a deck that already places an object
//! may place another (whose relationship must then be a repeat or a chart's
//! workbook); a deck that places none can't start. The animation verb is
//! keyed by its command alone for the same reason: it acts on an object
//! whose own relationship is judged.
//!
//! `mailto:`, `file:`, `javascript:`, UNC and drive paths are external
//! relationships like any other non-web scheme. `ppaction://hlinkfile` and
//! `ppaction://hlinkpres` (open a file, another presentation) are actions
//! like `program` and `macro`: a relative "internal" target can name a file
//! beside the deck.
//!
//! **A chart may bring its data workbook.** A new embedded package is not
//! counted when all of these hold: its relationship's type ends in `package`;
//! the part its `.rels` belongs to is a chart by the new package's
//! `[Content_Types].xml` (`CHART_TYPES`), not by its name; the chart's
//! `externalData` refers to that relationship's `Id`; and the target is a
//! macro-free workbook by its own content ([`judge_workbook`]): a zip
//! whose content types name the plain spreadsheet main part and nothing in
//! `WORKBOOK_TYPES` (macro-enabled, binary, add-in, macro and dialog sheets,
//! ActiveX, OLE objects, form controls, external links, connections, query
//! tables), no part with `vbaProject` in its name in any case, and in its
//! parts nothing in `WORKBOOK_ELEMENTS` (external references, DDE and OLE
//! links, connections, web queries, query tables, XML data bindings), no
//! relationship of a type in `WORKBOOK_RELS`, no external target, no web
//! link, no embedded object or control, no action and no DDE formula. Its
//! file name decides nothing. Every other embedded package is refused.
//!
//! **Web addresses used as sources.** Whether PowerPoint checks a
//! relationship's type before it fetches a picture (`a:blip r:link`), media
//! (`a:videoFile`, `p14:media`) or data (`c:externalData`) through its `Id`
//! was not measured, so a web hyperlink is allowed only where every
//! reference to its `Id` in its source part (the part its `.rels` belongs
//! to) is on a link element. The new side is read for every source part the
//! write touches or whose `.rels` it touches; a new source part version
//! that can't be scanned counts every web hyperlink of its `.rels` as used.
//! `Id`s are compared trimmed and in lower case, against every attribute.
//!
//! **How it reads.** Parsed and decoded XML only, never a byte or substring
//! scan of raw bytes: UTF-8 (with or without a BOM) and UTF-16 LE and BE (by
//! BOM, or by the NUL of an ASCII first character) are decoded; a declared
//! encoding that does not match the bytes, any other encoding, XML other
//! than 1.0, a NUL, a DOCTYPE, an undeclared entity or malformed XML makes a
//! part unscannable. Attribute values are read entity-decoded and normalized
//! as XML 1.0 says (`&#112;paction://program` is `ppaction://program`).
//! Elements and attributes are matched by local name, ASCII-case-
//! insensitively, whatever their prefix or namespace, and every branch of
//! `mc:AlternateContent` is walked. Part names and relationship targets are
//! percent-decoded (`\` read as `/`, `..` resolved, targets from the `.rels`
//! part's source folder) and compared in lower case, so `slide1.xml.%72els`
//! is a `.rels` part. A part is scanned when its decoded name ends in
//! `.xml`, `.rels` or `.vml`, or when its first bytes look like XML (a BOM,
//! or `<` after whitespace and NULs): Office reads a part by its declared
//! content type, not its name.
//!
//! **Errs toward refusing.** A part the write writes that can't be scanned
//! is refused. A part of the starting package that can't be read, scanned
//! or hashed within the budgets is simply not in the baseline, so the check
//! only gets stricter. An untouched `.rels` part that can't be read refuses
//! any write that adds or replaces a part, since a payload under it could
//! not be judged.
//!
//! **Bounded.** Per scanned part at most `PART_SCAN_MAX` bytes and
//! `ELEMENTS_MAX` elements. The parts a write writes (and the source parts
//! and workbooks read to judge them) share `SCAN_TOTAL_MAX`; past it the
//! write is refused. The starting package is read only when the write holds
//! something that could be new, `.rels` parts first, at most `BASE_SCAN_MAX`
//! bytes of XML; past it the rest is not in the baseline. Payloads are
//! hashed streaming, `HASH_CHUNK` at a time (never whole in memory): one of
//! more than `PAYLOAD_HASH_MAX` bytes is not hashed, and all hashing in one
//! write inflates at most `HASH_BUDGET` bytes (an old part is re-inflated
//! from its start for each chunk); an unhashed old payload is not in the
//! baseline and an unhashed new one is never a repeat. A chart's workbook is
//! read whole only up to `WORKBOOK_MAX` bytes, with at most
//! `WORKBOOK_PARTS_MAX` entries, `WORKBOOK_INFLATED_MAX` bytes inflated in
//! all and `WORKBOOK_XML_MAX` bytes of its XML scanned; past any, refused.
//! A key holds a value's sha256 (what keys are compared on, so two values
//! never share one) and its first `CLIPPED` characters (what a refusal
//! shows). A scan, the write's keys and the baseline each hold at most
//! `KEYS_MAX` distinct keys, the relationships kept per write at most
//! `KEYS_MAX` embeds and web links with targets of at most `TARGET_KEY_MAX`
//! bytes (a longer one is never a repeat); past it a scan of a written part
//! or the write is refused and the baseline keeps what it had. So keys and
//! kept relationships stay under about 45 MiB in the worst case (4-byte
//! characters in every clip, the longest kept names at every cap; a few
//! KiB in a real deck), beside one part, its decoded copy, one hash chunk,
//! one workbook, and a few copies of the package's part names (which
//! `zip_splice` bounds with its 16 MiB central directory).
//!
//! **What this does not catch.** It refuses the known ways to add active
//! content; it is not a proof that a deck is inert.
//!
//! - Kinds not listed above: Office add-ins (`webextension` parts, which load
//!   web content from a store id), relationship types or elements Office
//!   adds later, fields other than `DDE` / `DDEAUTO` (`INCLUDETEXT`,
//!   `INCLUDEPICTURE`, `LINK`), and a DDE field name built from a nested
//!   field's result.
//! - What the deck could already do, anywhere: a write may repeat it in any
//!   part, attach a repeated action or object to any shape, and use a kept
//!   object's `progId` or verb differently. A payload's bytes are compared
//!   whole; what is inside an embedded package the deck already had is not
//!   read.
//! - Relative to the file a write starts from: a workspace `source` is the
//!   baseline for a write made from it, so a plugin that may read files can
//!   carry active content from one deck in the workspace into a new file.
//!   "Can't add" means beyond what that file already had.
//! - Parts that do not look like XML are not read: pictures, media and fonts
//!   added as ordinary parts (a file crafted to exploit a parser), and what
//!   `[Content_Types].xml` declares a part to be (beyond the macro and Strict
//!   checks in `package.rs`, and the chart check above).
//! - A chart's workbook is judged by the lists above; a formula in it is
//!   judged only for DDE (`|`), and a workbook can still hold ordinary
//!   formulas, defined names and hidden sheets.
//! - Allowed links still go somewhere: an http or https hyperlink can point
//!   anywhere, and a slide jump, a custom show or media playback stays
//!   allowed. Office follows a hyperlink only on a click. A web hyperlink in
//!   the root relationships (`_rels/.rels`, which has no source part) is not
//!   judged as a source.
//! - Office still asks before it runs or fetches any of the kinds above that
//!   a file already had.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Seek, SeekFrom};

use crate::fs::zip_splice::{self, Archive};

/// Bytes of one part read to be scanned. A real slide is well under 1 MiB.
pub(super) const PART_SCAN_MAX: usize = 16 << 20;
/// Bytes scanned for what a write writes, every part together.
pub(super) const SCAN_TOTAL_MAX: usize = 64 << 20;
/// Bytes of the starting package's XML read for its baseline.
pub(super) const BASE_SCAN_MAX: usize = 64 << 20;
/// Elements one scanned part may hold.
pub(super) const ELEMENTS_MAX: usize = 262_144;
/// Distinct keys one scan, a write and a baseline may hold each: a real
/// deck has a handful of links, actions and objects that count.
pub(super) const KEYS_MAX: usize = 4096;
/// A payload larger than this is not hashed.
pub(super) const PAYLOAD_HASH_MAX: u64 = 64 << 20;
/// Bytes inflated in all to hash payloads in one write.
pub(super) const HASH_BUDGET: u64 = 512 << 20;
/// Bytes of a payload hashed at a time.
const HASH_CHUNK: usize = 8 << 20;
/// A chart's data workbook, as stored in the deck.
pub(super) const WORKBOOK_MAX: usize = 16 << 20;
/// Entries a chart's data workbook may have.
pub(super) const WORKBOOK_PARTS_MAX: usize = 1024;
/// Bytes a chart's data workbook may inflate to, every entry together.
pub(super) const WORKBOOK_INFLATED_MAX: u64 = 64 << 20;
/// Bytes of a chart's data workbook's XML scanned.
pub(super) const WORKBOOK_XML_MAX: usize = 16 << 20;
/// A relationship target kept to find its part: a longer one is never a
/// repeat.
const TARGET_KEY_MAX: usize = 1024;
/// `Id`s kept per relationship (more under other prefixes are ignored for
/// the chart check, which then only refuses more).
const IDS_KEPT: usize = 4;
/// Bytes looked at to tell whether a part is XML.
const SNIFF: usize = 4096;
/// Added items named in a refusal.
const ITEMS_NAMED: usize = 3;
/// A value shown in a refusal, in characters.
const SHOWN_MAX: usize = 80;
/// A value kept beside its hash, in characters.
const CLIPPED: usize = 120;
/// The content types part, as a part key.
const CONTENT_TYPES: &str = "[content_types].xml";

#[derive(Debug, Clone, Copy)]
struct Limits {
    part: usize,
    total: usize,
    base: usize,
    elements: usize,
    keys: usize,
    payload: u64,
    hash: u64,
    chunk: usize,
    workbook: usize,
    workbook_parts: usize,
    workbook_inflated: u64,
    workbook_xml: usize,
}

const LIMITS: Limits = Limits {
    part: PART_SCAN_MAX,
    total: SCAN_TOTAL_MAX,
    base: BASE_SCAN_MAX,
    elements: ELEMENTS_MAX,
    keys: KEYS_MAX,
    payload: PAYLOAD_HASH_MAX,
    hash: HASH_BUDGET,
    chunk: HASH_CHUNK,
    workbook: WORKBOOK_MAX,
    workbook_parts: WORKBOOK_PARTS_MAX,
    workbook_inflated: WORKBOOK_INFLATED_MAX,
    workbook_xml: WORKBOOK_XML_MAX,
};

/// Relationship types (lower case, by suffix) that embed an object or a
/// control.
const OLE_TYPES: &[&str] = &["oleobject", "package", "control", "activexcontrolbinary"];
/// Elements (lower-case local names) that place an embedded object or a
/// control.
const OLE_ELEMENTS: &[&str] = &["oleobj", "control", "oleobject"];
/// Elements (lower-case local names) a web hyperlink may be referenced from.
const LINK_ELEMENTS: &[&str] = &["hlinkclick", "hlinkhover", "hlinkmouseover"];
/// The only relationship type that may point outside the package, to a web
/// address.
const HYPERLINK: &str =
    "http://schemas.openxmlformats.org/officedocument/2006/relationships/hyperlink";
/// `ppaction://` verbs that navigate the show or play its media.
const NAVIGATION: &[&str] = &[
    "hlinksldjump",
    "hlinkshowjump",
    "customshow",
    "noaction",
    "media",
];
/// Content types (lower case) of a chart part: a chart, and the newer chart
/// kinds (`cx:chartSpace`).
const CHART_TYPES: &[&str] = &[
    "application/vnd.openxmlformats-officedocument.drawingml.chart+xml",
    "application/vnd.ms-office.chartex+xml",
];
/// The content type a plain workbook's main part has.
const SHEET_MAIN: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml";

const MACRO: &str = "holds a macro project";
const MACRO_SHEET: &str = "holds a macro or dialog sheet";
const LINKS_FILE: &str = "links to another file";
const FETCHES: &str = "fetches data from a connection or a web query";
const EMBEDS: &str = "holds an embedded object or control";

/// Content types (decoded, lower case, contained) a chart's workbook may not
/// declare, and why.
const WORKBOOK_TYPES: &[(&str, &str)] = &[
    ("macroenabled", MACRO),
    ("vbaproject", MACRO),
    ("macrosheet", MACRO_SHEET),
    ("dialogsheet", MACRO_SHEET),
    ("addin", "is an add-in"),
    ("sheet.binary", "is a binary workbook (.xlsb)"),
    ("activex", EMBEDS),
    ("oleobject", EMBEDS),
    ("controlproperties", EMBEDS),
    ("externallink", LINKS_FILE),
    ("connections", FETCHES),
    ("querytable", FETCHES),
];
/// Relationship types (lower case, contained) a chart's workbook may not
/// hold, and why.
const WORKBOOK_RELS: &[(&str, &str)] = &[
    ("vbaproject", MACRO),
    ("macrosheet", MACRO_SHEET),
    ("dialogsheet", MACRO_SHEET),
    ("externallink", LINKS_FILE),
    ("connections", FETCHES),
    ("querytable", FETCHES),
];
/// Elements (lower-case local names) a chart's workbook may not hold, and
/// why.
const WORKBOOK_ELEMENTS: &[(&str, &str)] = &[
    ("externalreference", LINKS_FILE),
    ("externalreferences", LINKS_FILE),
    ("externalbook", LINKS_FILE),
    ("ddelink", "holds a DDE link"),
    ("olelink", "holds an OLE link"),
    ("connection", FETCHES),
    ("dbpr", FETCHES),
    ("webpr", FETCHES),
    ("olappr", FETCHES),
    ("querytable", FETCHES),
    ("querytablerefresh", FETCHES),
    ("databinding", "binds data from another file"),
];

/// What the new package is compared against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Baseline {
    /// A template from the plugin's own output folder: everything in it is
    /// new to the person's workspace.
    Empty,
    /// The package the write starts from (the target, or a workspace
    /// `source`).
    Package,
}

pub(super) trait Stream: Read + Seek {}
impl<T: Read + Seek + ?Sized> Stream for T {}

/// A new part's contents: bytes, or a file read from its start (and left
/// rewound to it).
pub(super) enum New<'a> {
    Bytes(&'a [u8]),
    Stream(&'a mut dyn Stream),
}

type Digest = [u8; 32];

fn digest(bytes: &[u8]) -> Digest {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

/// A value in a key: the sha256 of the whole decoded value, which keys are
/// compared on, and its first `CLIPPED` characters, which a refusal shows.
/// The clip follows from the value, so equal hashes mean equal keys.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Val {
    hash: Digest,
    clip: Box<str>,
}

impl Val {
    fn of(text: &str) -> Val {
        Val {
            hash: digest(text.as_bytes()),
            clip: text.chars().take(CLIPPED).collect::<String>().into(),
        }
    }
}

/// An embedded object's payload: its bytes' sha256, or unknown (too large
/// or past the budget, never the same as anything).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Payload {
    Bytes(Digest),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Embed { ty: Val, payload: Payload },
    Places(&'static str),
    External { ty: Val, target: Val, mode: Val },
    WebSource(Val),
    Action(Val),
    Verb(Val),
    Dde(Val),
}

/// An internal relationship of an embedding type.
#[derive(Debug, Clone)]
struct Embed {
    ty: Val,
    /// Its type ends in `package` (a chart's workbook may be one).
    package: bool,
    /// The part key it reaches; None when longer than `TARGET_KEY_MAX`.
    target: Option<String>,
    /// Its `Id`s (trimmed, lower case, hashed).
    ids: Vec<Digest>,
}

/// One part's keys; its embedding relationships, external web hyperlinks
/// (by `Id`) and `externalData` references; which watched `Id`s it
/// references from elements other than links; and the workbook-only
/// findings. Each holds at most `cap` entries (`full` past it).
#[derive(Debug, Default)]
struct Scan {
    keys: BTreeSet<Key>,
    embeds: Vec<Embed>,
    web_links: BTreeMap<Digest, Val>,
    hits: BTreeSet<Digest>,
    data_refs: BTreeSet<Digest>,
    notes: BTreeSet<&'static str>,
    cap: usize,
    full: bool,
}

impl Scan {
    fn new(cap: usize) -> Scan {
        Scan {
            cap,
            ..Scan::default()
        }
    }

    fn add(&mut self, key: Key) {
        if self.keys.len() < self.cap || self.keys.contains(&key) {
            self.keys.insert(key);
        } else {
            self.full = true;
        }
    }

    fn room(&mut self, len: usize) -> bool {
        let room = len < self.cap;
        self.full |= !room;
        room
    }
}

/// Refused in words when the package `archive` (read through `source`),
/// edited by `replaced`, `added` and `removed`, can do something
/// `baseline` could not. Streams are rewound to their start on every path.
/// The error says what was added and what a write may add; the caller
/// prefixes the target.
pub(super) fn refuse_added<'a, R: Read + Seek>(
    source: &mut R,
    archive: &Archive,
    baseline: Baseline,
    replaced: &mut [(&'a str, New<'a>)],
    added: &mut [(&'a str, New<'a>)],
    removed: &[String],
) -> Result<(), String> {
    let result = judge(source, archive, baseline, replaced, added, removed, LIMITS);
    for (_, content) in replaced.iter_mut().chain(added.iter_mut()) {
        if let New::Stream(s) = content {
            s.seek(SeekFrom::Start(0))
                .map_err(|e| format!("a part could not be read again: {e}"))?;
        }
    }
    result
}

struct Budget(usize);

impl Budget {
    fn take(&mut self, n: usize) -> bool {
        if n > self.0 {
            return false;
        }
        self.0 -= n;
        true
    }
}

fn too_much(limits: Limits) -> String {
    format!(
        "the write holds more than {} MiB of XML to check for active content; nothing \
         was written",
        limits.total >> 20
    )
}

fn too_many(limits: Limits) -> String {
    format!(
        "more than {} distinct links, actions or embedded objects, too many to check",
        limits.keys
    )
}

fn cant(part: &str, why: &str) -> String {
    format!(
        "{} can't be checked for active content: {why}; nothing was written",
        shown(part)
    )
}

fn over(what: &str, limit: usize) -> String {
    format!("{what} over {} MiB, too large to check", limit >> 20)
}

/// Where a part of the new package is: one of the edit's parts, or a part
/// of the starting package.
#[derive(Debug, Clone, Copy)]
enum Where {
    Edit(usize),
    Old(usize),
}

/// A part version read for a scan: `Ok(None)` when it does not look like
/// XML; an empty error is the budget spent.
type Version = Result<Option<Vec<u8>>, String>;

/// The starting package and the edit, read part by part.
struct Pkg<'p, 'a, R> {
    source: &'p mut R,
    archive: &'p Archive,
    names: Vec<String>,
    sizes: Vec<u64>,
    /// The starting package's parts, by part key.
    old: BTreeMap<String, usize>,
    /// The edit's parts, by part key.
    edited: BTreeMap<String, usize>,
    /// Removed parts, by part key.
    gone: BTreeSet<String>,
    edits: Vec<(&'a str, &'p mut New<'a>)>,
    limits: Limits,
    /// Bytes inflated or read to hash payloads so far.
    hashed: u64,
    hashes: BTreeMap<usize, Payload>,
    /// The new package's content types, read once.
    types: Option<Option<Types>>,
}

impl<'a, R: Read + Seek> Pkg<'_, 'a, R> {
    /// A part of the new package.
    fn locate(&self, key: &str) -> Option<Where> {
        if let Some(&i) = self.edited.get(key) {
            return Some(Where::Edit(i));
        }
        if self.gone.contains(key) {
            return None;
        }
        self.old.get(key).map(|&i| Where::Old(i))
    }

    fn name(&self, w: Where) -> String {
        match w {
            Where::Edit(i) => self.edits[i].0.to_string(),
            Where::Old(i) => self.names[i].clone(),
        }
    }

    /// A part's bytes when it looks like XML.
    fn xml(&mut self, w: Where, budget: &mut Budget) -> Version {
        match w {
            Where::Edit(i) => {
                let (name, content) = (self.edits[i].0, &mut *self.edits[i].1);
                let (head, _) = take(content, SNIFF)?;
                if !(named_xml(name) || looks_xml(&head)) {
                    return Ok(None);
                }
                let (bytes, more) = take(content, self.limits.part)?;
                if more {
                    return Err(over("", self.limits.part).trim_start().to_string());
                }
                if !budget.take(bytes.len()) {
                    return Err(String::new());
                }
                Ok(Some(bytes.into_owned()))
            }
            Where::Old(i) => {
                let name = &self.names[i];
                if !named_xml(name) {
                    let (head, _) =
                        zip_splice::read_part(&mut *self.source, self.archive, i, 0, SNIFF)
                            .map_err(|e| e.to_string())?;
                    if !looks_xml(&head) {
                        return Ok(None);
                    }
                }
                if self.sizes[i] > self.limits.part as u64 {
                    return Err(over("", self.limits.part).trim_start().to_string());
                }
                if !budget.take(self.sizes[i] as usize) {
                    return Err(String::new());
                }
                let (bytes, _) =
                    zip_splice::read_part(&mut *self.source, self.archive, i, 0, self.limits.part)
                        .map_err(|e| e.to_string())?;
                Ok(Some(bytes))
            }
        }
    }

    /// A part's bytes whatever they are, at most `max`.
    fn raw(&mut self, w: Where, max: usize) -> Result<Vec<u8>, String> {
        let large = || format!("is over the {} MiB a chart's workbook may be", max >> 20);
        match w {
            Where::Edit(i) => {
                let (bytes, more) = take(&mut *self.edits[i].1, max)?;
                if more {
                    return Err(large());
                }
                Ok(bytes.into_owned())
            }
            Where::Old(i) => {
                if self.sizes[i] > max as u64 {
                    return Err(large());
                }
                zip_splice::read_part(&mut *self.source, self.archive, i, 0, max)
                    .map(|(bytes, _)| bytes)
                    .map_err(|e| format!("can't be read ({e})"))
            }
        }
    }

    /// The sha256 of a part's bytes, streamed.
    fn hash(&mut self, w: Where) -> Payload {
        use sha2::Digest as _;
        let limits = self.limits;
        match w {
            Where::Edit(i) => match &mut *self.edits[i].1 {
                New::Bytes(b) => Payload::Bytes(digest(b)),
                New::Stream(s) => {
                    let mut hasher = sha2::Sha256::new();
                    let mut buf = vec![0u8; 64 << 10];
                    if s.seek(SeekFrom::Start(0)).is_err() {
                        return Payload::Unknown;
                    }
                    loop {
                        let n = match s.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => n,
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => return Payload::Unknown,
                        };
                        self.hashed += n as u64;
                        if self.hashed > limits.hash {
                            return Payload::Unknown;
                        }
                        hasher.update(&buf[..n]);
                    }
                    Payload::Bytes(hasher.finalize().into())
                }
            },
            Where::Old(i) => {
                if let Some(known) = self.hashes.get(&i) {
                    return *known;
                }
                let payload = self.hash_old(i);
                self.hashes.insert(i, payload);
                payload
            }
        }
    }

    /// An old part's sha256, `chunk` bytes at a time: each read inflates
    /// from the part's start, which the budget counts.
    fn hash_old(&mut self, i: usize) -> Payload {
        use sha2::Digest as _;
        let limits = self.limits;
        if self.sizes[i] > limits.payload {
            return Payload::Unknown;
        }
        let mut hasher = sha2::Sha256::new();
        let mut offset = 0u64;
        loop {
            self.hashed += offset + limits.chunk as u64;
            if self.hashed > limits.hash {
                return Payload::Unknown;
            }
            match zip_splice::read_part(&mut *self.source, self.archive, i, offset, limits.chunk) {
                Ok((bytes, more)) => {
                    hasher.update(&bytes);
                    offset += bytes.len() as u64;
                    if !more || bytes.is_empty() {
                        break;
                    }
                }
                Err(_) => return Payload::Unknown,
            }
        }
        Payload::Bytes(hasher.finalize().into())
    }

    /// A part's content type in the new package (lower case).
    fn new_type(&mut self, key: &str, budget: &mut Budget) -> Option<String> {
        if self.types.is_none() {
            let read = self
                .locate(CONTENT_TYPES)
                .and_then(|w| self.xml(w, budget).ok().flatten())
                .and_then(|bytes| content_types(&bytes, self.limits).ok());
            self.types = Some(read);
        }
        self.types
            .as_ref()
            .and_then(Option::as_ref)
            .and_then(|t| t.of(key))
            .map(str::to_string)
    }
}

/// Where a key was first found in what the write writes.
#[derive(Debug)]
struct Occ {
    at: Box<str>,
    detail: Option<Box<str>>,
}

/// An embedded package the write writes: what the chart check needs.
#[derive(Debug)]
struct Use {
    key: Key,
    /// The `.rels` part's key; None when longer than `TARGET_KEY_MAX` (then
    /// no chart's, which only refuses more).
    rels: Option<String>,
    ids: Vec<Digest>,
    target: Option<String>,
}

/// What the write writes: keys with where each was first found, and every
/// embedded package (each is judged on its own).
struct Found {
    keys: BTreeMap<Key, Occ>,
    uses: Vec<Use>,
    cap: usize,
    full: bool,
}

impl Found {
    fn add(&mut self, key: Key, at: &str, detail: Option<&str>) {
        if self.keys.contains_key(&key) {
            return;
        }
        if self.keys.len() >= self.cap {
            self.full = true;
            return;
        }
        let clip = |s: &str| s.chars().take(CLIPPED).collect::<String>().into_boxed_str();
        self.keys.insert(
            key,
            Occ {
                at: clip(at),
                detail: detail.map(clip),
            },
        );
    }

    /// An embedding relationship of the `.rels` part `rels` (shown as `at`)
    /// in the new package.
    fn embed<R: Read + Seek>(&mut self, pkg: &mut Pkg<'_, '_, R>, rels: &str, at: &str, e: Embed) {
        let payload = match &e.target {
            None => Payload::Unknown,
            Some(target) => match pkg.locate(target) {
                // A relationship to nothing embeds nothing.
                None => return,
                Some(w) => pkg.hash(w),
            },
        };
        let key = Key::Embed {
            ty: e.ty.clone(),
            payload,
        };
        let detail = e
            .target
            .as_deref()
            .unwrap_or("a part with a very long name");
        self.add(key.clone(), at, Some(detail));
        if e.package {
            if self.uses.len() >= self.cap {
                self.full = true;
                return;
            }
            self.uses.push(Use {
                key,
                rels: (rels.len() <= TARGET_KEY_MAX).then(|| rels.to_string()),
                ids: e.ids,
                target: e.target,
            });
        }
    }
}

/// What the starting package can do.
struct Base {
    keys: BTreeSet<Key>,
    cap: usize,
}

impl Base {
    fn add(&mut self, key: Key) {
        // Past the cap the rest is not in the baseline: stricter, never
        // looser.
        if self.keys.len() < self.cap {
            self.keys.insert(key);
        }
    }
}

/// A `.rels` part of the starting package, as the baseline and the payload
/// check need it.
struct OldRels {
    links: BTreeMap<Digest, Val>,
    embeds: Vec<Embed>,
}

#[allow(clippy::too_many_arguments)]
fn judge<'a, R: Read + Seek>(
    source: &mut R,
    archive: &Archive,
    baseline: Baseline,
    replaced: &mut [(&'a str, New<'a>)],
    added: &mut [(&'a str, New<'a>)],
    removed: &[String],
    limits: Limits,
) -> Result<(), String> {
    let names: Vec<String> = archive
        .parts()
        .map(|p| String::from_utf8_lossy(p.name).into_owned())
        .collect();
    let sizes: Vec<u64> = archive.parts().map(|p| u64::from(p.size)).collect();
    let mut old = BTreeMap::new();
    for (i, name) in names.iter().enumerate() {
        old.entry(part_key(name)).or_insert(i);
    }
    let edits: Vec<(&'a str, &mut New<'a>)> = replaced
        .iter_mut()
        .chain(added.iter_mut())
        .map(|(name, content)| (*name, content))
        .collect();
    let edited: BTreeMap<String, usize> = edits
        .iter()
        .enumerate()
        .map(|(i, (name, _))| (part_key(name), i))
        .collect();
    let writes_bytes = !edits.is_empty();
    let mut pkg = Pkg {
        source,
        archive,
        names,
        sizes,
        old,
        edited,
        gone: removed.iter().map(|n| part_key(n)).collect(),
        edits,
        limits,
        hashed: 0,
        hashes: BTreeMap::new(),
        types: None,
    };
    let none = BTreeSet::new();
    let mut budget = Budget(limits.total);
    let mut base_budget = Budget(limits.base);
    let mut base = Base {
        keys: BTreeSet::new(),
        cap: limits.keys,
    };

    // The starting package's relationships: part of the baseline, and what
    // the payload and web-source checks need of the parts the write leaves.
    let mut old_rels: BTreeMap<String, OldRels> = BTreeMap::new();
    let mut unread: Vec<(String, String)> = Vec::new();
    if baseline == Baseline::Package {
        let rels: Vec<(String, usize)> = pkg
            .old
            .iter()
            .filter(|(k, _)| is_rels_key(k))
            .map(|(k, &i)| (k.clone(), i))
            .collect();
        let mut kept = 0usize;
        for (key, i) in rels {
            let scanned = match pkg.xml(Where::Old(i), &mut base_budget) {
                Ok(Some(bytes)) => scan(&key, &bytes, limits, &none),
                Ok(None) => continue,
                Err(why) if why.is_empty() => Err("past the scan budget".to_string()),
                Err(why) => Err(why),
            };
            match scanned {
                Ok(s) if kept + s.embeds.len() + s.web_links.len() <= limits.keys => {
                    kept += s.embeds.len() + s.web_links.len();
                    for k in s.keys {
                        base.add(k);
                    }
                    old_rels.insert(
                        key,
                        OldRels {
                            links: s.web_links,
                            embeds: s.embeds,
                        },
                    );
                }
                Ok(_) => unread.push((pkg.names[i].clone(), too_many(limits))),
                Err(why) => unread.push((pkg.names[i].clone(), why)),
            }
        }
    }

    // What the write writes.
    let mut found = Found {
        keys: BTreeMap::new(),
        uses: Vec::new(),
        cap: limits.keys,
        full: false,
    };
    let mut new_links: BTreeMap<String, BTreeMap<Digest, Val>> = BTreeMap::new();
    let written: Vec<String> = match baseline {
        Baseline::Package => pkg.edited.keys().cloned().collect(),
        Baseline::Empty => pkg
            .old
            .keys()
            .filter(|k| !pkg.gone.contains(*k) && !pkg.edited.contains_key(*k))
            .chain(pkg.edited.keys())
            .cloned()
            .collect(),
    };
    for key in &written {
        let Some(w) = pkg.locate(key) else {
            continue;
        };
        let at = pkg.name(w);
        let bytes = match pkg.xml(w, &mut budget) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(why) if why.is_empty() => return Err(too_much(limits)),
            Err(why) => return Err(cant(&at, &why)),
        };
        let s = scan(key, &bytes, limits, &none).map_err(|why| cant(&at, &why))?;
        for k in s.keys {
            found.add(k, &at, None);
        }
        if is_rels_key(key) {
            new_links.insert(key.clone(), s.web_links);
        }
        for e in s.embeds {
            found.embed(&mut pkg, key, &at, e);
        }
    }

    // A payload replaced under a relationship the write did not touch: the
    // relationship is unchanged, so only the bytes tell.
    if baseline == Baseline::Package && writes_bytes {
        let untouched = |k: &str| !pkg.edited.contains_key(k) && !pkg.gone.contains(k);
        if let Some((name, why)) = unread.iter().find(|(n, _)| untouched(&part_key(n))) {
            return Err(cant(name, why));
        }
        // One name per `.rels` part, not per relationship: names may be long.
        let swapped: Vec<(String, Vec<Embed>)> = old_rels
            .iter()
            .filter(|(k, _)| untouched(k))
            .map(|(k, r)| {
                let embeds = r.embeds.iter().filter(|e| {
                    e.target
                        .as_ref()
                        .is_some_and(|t| pkg.edited.contains_key(t))
                });
                (k.clone(), embeds.cloned().collect::<Vec<_>>())
            })
            .filter(|(_, embeds)| !embeds.is_empty())
            .collect();
        for (rels, embeds) in swapped {
            let at = pkg
                .old
                .get(&rels)
                .map_or(rels.clone(), |&i| pkg.names[i].clone());
            for e in embeds {
                found.embed(&mut pkg, &rels, &at, e);
            }
        }
    }

    // Web hyperlinks referenced from elements other than links, for every
    // source part the write touches or whose `.rels` it touches (every one,
    // with no baseline).
    let mut sources = BTreeSet::new();
    let touched: Vec<String> = match baseline {
        Baseline::Package => pkg.edited.keys().chain(&pkg.gone).cloned().collect(),
        Baseline::Empty => new_links.keys().cloned().collect(),
    };
    for key in touched {
        if is_rels_key(&key) {
            sources.extend(source_of(&key));
        } else {
            sources.insert(key);
        }
    }
    for part in &sources {
        let rels = rels_of(part);
        let links = match (new_links.get(&rels), pkg.locate(&rels)) {
            (Some(links), _) => links.clone(),
            (None, Some(Where::Old(_))) => match old_rels.get(&rels) {
                Some(r) => r.links.clone(),
                None => continue,
            },
            _ => continue,
        };
        if links.is_empty() {
            continue;
        }
        let Some(w) = pkg.locate(part) else {
            continue;
        };
        let at = pkg.name(w);
        let ids: BTreeSet<Digest> = links.keys().copied().collect();
        let hits = match pkg.xml(w, &mut budget) {
            Ok(Some(bytes)) => scan(part, &bytes, limits, &ids).map(|s| s.hits),
            Ok(None) => Ok(BTreeSet::new()),
            Err(why) if why.is_empty() => return Err(too_much(limits)),
            Err(why) => Err(why),
        };
        match hits {
            Ok(hits) => {
                for id in hits {
                    found.add(Key::WebSource(links[&id].clone()), &at, None);
                }
            }
            // A source that can't be read could use any of them.
            Err(_) => {
                for target in links.values() {
                    found.add(Key::WebSource(target.clone()), &at, None);
                }
            }
        }
    }

    if found.full {
        return Err(format!("{}; nothing was written", too_many(limits)));
    }
    if found.keys.is_empty() {
        return Ok(());
    }

    // The rest of the starting package, read only now that something could
    // be new.
    if baseline == Baseline::Package {
        let parts: Vec<(String, usize)> = pkg
            .old
            .iter()
            .filter(|(k, _)| !is_rels_key(k))
            .map(|(k, &i)| (k.clone(), i))
            .collect();
        for (key, i) in parts {
            let links = old_rels.get(&rels_of(&key)).map(|r| &r.links);
            let ids: BTreeSet<Digest> = links
                .map(|l| l.keys().copied().collect())
                .unwrap_or_default();
            // Not read, not scanned: not in the baseline.
            let Ok(Some(bytes)) = pkg.xml(Where::Old(i), &mut base_budget) else {
                continue;
            };
            let Ok(s) = scan(&key, &bytes, limits, &ids) else {
                continue;
            };
            for k in s.keys {
                base.add(k);
            }
            if let Some(links) = links {
                for id in s.hits {
                    base.add(Key::WebSource(links[&id].clone()));
                }
            }
        }
        if found.keys.keys().any(|k| matches!(k, Key::Embed { .. })) {
            let embeds: Vec<Embed> = old_rels.values().flat_map(|r| r.embeds.clone()).collect();
            for e in embeds {
                let Some(&i) = e.target.as_ref().and_then(|t| pkg.old.get(t)) else {
                    continue;
                };
                if let Payload::Bytes(hash) = pkg.hash(Where::Old(i)) {
                    base.add(Key::Embed {
                        ty: e.ty,
                        payload: Payload::Bytes(hash),
                    });
                }
            }
        }
    }

    let mut items = Vec::new();
    let mut added_count = 0usize;
    for (key, occ) in &found.keys {
        if base.keys.contains(key) {
            continue;
        }
        let uses: Vec<&Use> = found.uses.iter().filter(|u| &u.key == key).collect();
        if !uses.is_empty() {
            match uses
                .iter()
                .try_for_each(|u| chart_data(&mut pkg, u, &mut budget))
            {
                Ok(()) => continue,
                Err(why) => {
                    added_count += 1;
                    if items.len() < ITEMS_NAMED {
                        items.push(why);
                    }
                    continue;
                }
            }
        }
        added_count += 1;
        if items.len() < ITEMS_NAMED {
            items.push(describe(key, occ));
        }
    }
    if added_count == 0 {
        return Ok(());
    }
    if added_count > ITEMS_NAMED {
        items.push(format!("{} more", added_count - ITEMS_NAMED));
    }
    Err(format!(
        "the write adds active content Office could run or open: {}. A write may change any \
         text, picture, layout or slide, add web links (http and https) and links between \
         slides, repeat what the file already does, and give a chart its own macro-free data \
         workbook; it may not add macros, embedded (OLE) objects or controls, links to files, \
         other presentations or other programs, web addresses used as a picture, media or \
         data source, run-program or macro actions, or DDE fields; nothing was written",
        items.join("; ")
    ))
}

/// Whether an embedded package the write writes is a chart's own data
/// workbook: from a chart part (by the new package's content types) whose
/// `externalData` refers to it, reaching a macro-free workbook with nothing
/// active in it. The error says why not.
fn chart_data<R: Read + Seek>(
    pkg: &mut Pkg<'_, '_, R>,
    u: &Use,
    budget: &mut Budget,
) -> Result<(), String> {
    let limits = pkg.limits;
    let only = |from: &str| {
        format!(
            "an embedded package from {}: only a chart may embed its data workbook",
            shown(from)
        )
    };
    let rels = u.rels.as_deref().unwrap_or("a part with a very long name");
    let chart = source_of(rels).ok_or_else(|| only(rels))?;
    let is_chart = pkg
        .new_type(&chart, budget)
        .is_some_and(|ct| CHART_TYPES.contains(&ct.as_str()));
    let w = pkg
        .locate(&chart)
        .filter(|_| is_chart)
        .ok_or_else(|| only(&chart))?;
    let at = pkg.name(w);
    let refs = match pkg.xml(w, budget) {
        Ok(Some(bytes)) => scan(&chart, &bytes, limits, &BTreeSet::new())
            .map(|s| s.data_refs)
            .unwrap_or_default(),
        _ => BTreeSet::new(),
    };
    if !u.ids.iter().any(|id| refs.contains(id)) {
        return Err(format!(
            "an embedded package in {} that chart {} does not use as its data (no externalData \
             refers to it)",
            shown(rels),
            shown(&at)
        ));
    }
    let workbook = |why: &str| format!("the workbook embedded for chart {} {why}", shown(&at));
    let w = u
        .target
        .as_ref()
        .and_then(|t| pkg.locate(t))
        .ok_or_else(|| workbook("can't be found"))?;
    let bytes = pkg.raw(w, limits.workbook).map_err(|why| workbook(&why))?;
    judge_workbook(&bytes, limits).map_err(|why| workbook(&why))
}

/// A chart's data workbook, judged by its own content: a zip whose content
/// types name the plain spreadsheet main part and nothing that carries code
/// or reaches outside, and whose parts hold nothing active. The error says
/// what it holds, after "the workbook …".
fn judge_workbook(bytes: &[u8], limits: Limits) -> Result<(), String> {
    if bytes.len() > limits.workbook {
        return Err(format!(
            "is over the {} MiB a chart's workbook may be",
            limits.workbook >> 20
        ));
    }
    let mut r = Cursor::new(bytes);
    let archive =
        zip_splice::read_archive_within(&mut r, bytes.len() as u64, limits.workbook_parts)
            .map_err(|e| format!("is not a workbook that can be read ({e})"))?;
    let names: Vec<String> = archive
        .parts()
        .map(|p| String::from_utf8_lossy(p.name).into_owned())
        .collect();
    let inflated: u64 = archive.parts().map(|p| u64::from(p.size)).sum();
    if inflated > limits.workbook_inflated {
        return Err(format!(
            "is over the {} MiB a chart's workbook may inflate to",
            limits.workbook_inflated >> 20
        ));
    }
    if names.iter().any(|n| {
        part_key(n)
            .rsplit('/')
            .next()
            .is_some_and(|last| last.contains("vbaproject"))
    }) {
        return Err(MACRO.into());
    }
    let types: Vec<usize> = (0..names.len())
        .filter(|&i| part_key(&names[i]) == CONTENT_TYPES)
        .collect();
    let &[types_at] = &types[..] else {
        return Err("is not a workbook (it needs exactly one [Content_Types].xml)".into());
    };
    let mut budget = Budget(limits.workbook_xml);
    let read = |r: &mut Cursor<&[u8]>, i: usize, budget: &mut Budget| -> Result<Vec<u8>, String> {
        let size = archive.parts().nth(i).map_or(0, |p| p.size as usize);
        if size > limits.part {
            return Err(over(
                &format!("can't be checked: {}", shown(&names[i])),
                limits.part,
            ));
        }
        if !budget.take(size) {
            return Err(format!(
                "holds more than the {} MiB of XML a chart's workbook may",
                limits.workbook_xml >> 20
            ));
        }
        zip_splice::read_part(r, &archive, i, 0, limits.part)
            .map(|(bytes, _)| bytes)
            .map_err(|e| format!("can't be read ({e})"))
    };
    let declared = read(&mut r, types_at, &mut budget)?;
    let declared = content_types(&declared, limits)
        .map_err(|why| format!("can't be checked: [Content_Types].xml {why}"))?;
    for ct in declared.all() {
        if let Some((_, why)) = WORKBOOK_TYPES.iter().find(|(m, _)| ct.contains(m)) {
            return Err((*why).into());
        }
    }
    if !declared.overrides.values().any(|ct| ct == SHEET_MAIN) {
        return Err(
            "is not a plain workbook (its content types name no spreadsheet main part)".into(),
        );
    }
    for (i, name) in names.iter().enumerate() {
        if !named_xml(name) {
            let (head, _) = zip_splice::read_part(&mut r, &archive, i, 0, SNIFF)
                .map_err(|e| format!("can't be read ({e})"))?;
            if !looks_xml(&head) {
                continue;
            }
        }
        let bytes = read(&mut r, i, &mut budget)?;
        let s = scan(&part_key(name), &bytes, limits, &BTreeSet::new())
            .map_err(|why| format!("can't be checked: {} {why}", shown(name)))?;
        if let Some(note) = s.notes.first() {
            return Err((*note).into());
        }
        if !s.embeds.is_empty() || s.keys.iter().any(|k| matches!(k, Key::Places(_))) {
            return Err(EMBEDS.into());
        }
        if let Some(key) = s.keys.first() {
            return Err(match key {
                Key::External { .. } | Key::WebSource(_) | Key::Embed { .. } => LINKS_FILE,
                Key::Dde(_) => "holds a DDE link",
                Key::Action(_) | Key::Verb(_) | Key::Places(_) => "holds an action",
            }
            .into());
        }
        if !s.web_links.is_empty() {
            return Err("links to a web address".into());
        }
    }
    Ok(())
}

/// One key in words, with where it was found.
fn describe(key: &Key, occ: &Occ) -> String {
    let at = shown(&occ.at);
    let detail = occ.detail.as_deref().map(shown).unwrap_or_default();
    match key {
        Key::Embed { ty, payload } => format!(
            "an embedded object or control ({} relationship in {at} to {detail}{})",
            shown(last_segment(&ty.clip)),
            if *payload == Payload::Unknown {
                ", too large to compare"
            } else {
                ""
            }
        ),
        Key::Places(name) => {
            format!("an embedded object or control (a {name} element in {at})")
        }
        Key::External { ty, target, .. } => format!(
            "a link to {} ({} relationship in {at})",
            shown(&target.clip),
            shown(last_segment(&ty.clip))
        ),
        Key::WebSource(target) => format!(
            "a web address used as a picture, media or data source ({} in {at})",
            shown(&target.clip)
        ),
        Key::Action(action) => format!("the action {} (in {at})", shown(&action.clip)),
        Key::Verb(cmd) => format!(
            "an animation command that opens an embedded object (verb {} in {at})",
            shown(&cmd.clip)
        ),
        Key::Dde(instr) => format!("a DDE field ({} in {at})", shown(&instr.clip)),
    }
}

fn last_segment(ty: &str) -> &str {
    ty.rsplit('/').next().unwrap_or(ty)
}

/// A value from the plugin as a person reads it: no control or direction
/// characters, clipped.
fn shown(text: &str) -> String {
    let mut out: String = text
        .chars()
        .take(SHOWN_MAX)
        .map(|c| {
            if super::surfaces::plain_char(c, false) {
                c
            } else {
                '?'
            }
        })
        .collect();
    if text.chars().nth(SHOWN_MAX).is_some() {
        out.push('…');
    }
    out
}

/// At most `max` bytes of a new part from its start, and whether more
/// follow.
fn take<'b>(content: &'b mut New<'_>, max: usize) -> Result<(Cow<'b, [u8]>, bool), String> {
    match content {
        New::Bytes(b) => Ok((Cow::Borrowed(&b[..b.len().min(max)]), b.len() > max)),
        New::Stream(s) => {
            let mut bytes = Vec::new();
            s.seek(SeekFrom::Start(0))
                .and_then(|_| (&mut **s).take(max as u64 + 1).read_to_end(&mut bytes))
                .map_err(|e| format!("a part could not be read: {e}"))?;
            let more = bytes.len() > max;
            bytes.truncate(max);
            Ok((Cow::Owned(bytes), more))
        }
    }
}

fn is_rels_key(key: &str) -> bool {
    key.ends_with(".rels")
}

/// Whether a part is a relationships part, by its decoded name.
fn is_rels(name: &str) -> bool {
    is_rels_key(&part_key(name))
}

/// Whether a part's decoded name says XML.
fn named_xml(name: &str) -> bool {
    let key = part_key(name);
    [".xml", ".rels", ".vml"].iter().any(|s| key.ends_with(s))
}

/// The part a relationships part belongs to (both as part keys): None for
/// the package's own (`_rels/.rels`) and for one outside a `_rels` folder.
fn source_of(rels: &str) -> Option<String> {
    let (folder, file) = rels.rsplit_once('/').unwrap_or(("", rels));
    let file = file.strip_suffix(".rels")?;
    let parent = match folder.rsplit_once('/') {
        Some((parent, "_rels")) => Some(parent),
        None if folder == "_rels" => Some(""),
        _ => None,
    }?;
    if file.is_empty() {
        return None;
    }
    Some(if parent.is_empty() {
        file.to_string()
    } else {
        format!("{parent}/{file}")
    })
}

/// The relationships part of a part (as part keys).
fn rels_of(part: &str) -> String {
    match part.rsplit_once('/') {
        Some((folder, file)) => format!("{folder}/_rels/{file}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}

/// A BOM, or `<` as the first byte that is not whitespace or NUL (UTF-16
/// without a BOM has a NUL beside each ASCII character). A head of nothing
/// but those is read too: XML may follow past it.
fn looks_xml(head: &[u8]) -> bool {
    if [&[0xEF, 0xBB, 0xBF][..], &[0xFF, 0xFE], &[0xFE, 0xFF]]
        .iter()
        .any(|bom| head.starts_with(bom))
    {
        return true;
    }
    match head
        .iter()
        .find(|b| !matches!(b, 0 | b' ' | b'\t' | b'\r' | b'\n'))
    {
        Some(b) => *b == b'<',
        None => !head.is_empty(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl Encoding {
    fn names(self) -> &'static [&'static str] {
        match self {
            Encoding::Utf8 => &["utf-8", "utf8"],
            Encoding::Utf16Le => &["utf-16", "utf-16le"],
            Encoding::Utf16Be => &["utf-16", "utf-16be"],
        }
    }
}

/// The text of an XML part: UTF-8 (a BOM at most) or UTF-16 LE or BE (by
/// BOM, or by a NUL beside the first character); nothing else.
fn decode(bytes: &[u8]) -> Result<(Cow<'_, str>, Encoding), String> {
    let refused = || "not UTF-8 or UTF-16 (only those are read)".to_string();
    if bytes.starts_with(&[0xFF, 0xFE, 0, 0]) || bytes.starts_with(&[0, 0, 0xFE, 0xFF]) {
        return Err(refused());
    }
    let (encoding, body) = if let Some(b) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]) {
        (Encoding::Utf8, b)
    } else if let Some(b) = bytes.strip_prefix(&[0xFF, 0xFE][..]) {
        (Encoding::Utf16Le, b)
    } else if let Some(b) = bytes.strip_prefix(&[0xFE, 0xFF][..]) {
        (Encoding::Utf16Be, b)
    } else {
        match bytes {
            [0, 0, ..] => return Err(refused()),
            [_, 0, ..] => (Encoding::Utf16Le, bytes),
            [0, _, ..] => (Encoding::Utf16Be, bytes),
            _ => (Encoding::Utf8, bytes),
        }
    };
    let text = match encoding {
        Encoding::Utf8 => Cow::Borrowed(std::str::from_utf8(body).map_err(|_| refused())?),
        Encoding::Utf16Le | Encoding::Utf16Be => {
            if body.len() % 2 != 0 {
                return Err(refused());
            }
            let units = body.as_chunks::<2>().0.iter().map(|c| {
                if encoding == Encoding::Utf16Le {
                    u16::from_le_bytes(*c)
                } else {
                    u16::from_be_bytes(*c)
                }
            });
            Cow::Owned(
                char::decode_utf16(units)
                    .collect::<Result<String, _>>()
                    .map_err(|_| refused())?,
            )
        }
    };
    if text.contains('\0') {
        return Err("it holds a NUL character, which XML may not".into());
    }
    Ok((text, encoding))
}

fn bad(why: &dyn std::fmt::Display) -> String {
    format!("not well-formed XML ({why})")
}

/// The XML declaration agrees with the bytes: version 1.0, and an encoding
/// (when named) that is the one the bytes are in.
fn declared(decl: &quick_xml::events::BytesDecl<'_>, encoding: Encoding) -> Result<(), String> {
    let version = decl.version().map_err(|e| bad(&e))?;
    if version.as_ref() != b"1.0" {
        return Err(format!(
            "XML version {}, and only 1.0 is read",
            shown(&String::from_utf8_lossy(&version))
        ));
    }
    if let Some(named) = decl.encoding() {
        let named = named.map_err(|e| bad(&e))?;
        if !encoding
            .names()
            .iter()
            .any(|n| named.eq_ignore_ascii_case(n.as_bytes()))
        {
            return Err(format!(
                "it declares the encoding {} but its bytes are {}",
                shown(&String::from_utf8_lossy(&named)),
                encoding.names()[0].to_ascii_uppercase()
            ));
        }
    }
    Ok(())
}

fn lower(name: &[u8]) -> String {
    String::from_utf8_lossy(name).to_ascii_lowercase()
}

/// What a walk over a part's XML is told: each element (its lower-case
/// local name, its attributes with lower-case local names and decoded
/// values, and whether it has content), its end, and text when asked for.
trait Visit {
    fn element(&mut self, local: &str, attrs: &[(String, String)], start: bool);
    fn end(&mut self, _local: &str) {}
    fn wants_text(&self) -> bool {
        false
    }
    fn text(&mut self, _text: &str) {}
}

/// Walk one part's XML as Office reads it, refusing what this reader can't
/// judge the same way (see the module doc).
fn walk(bytes: &[u8], limits: Limits, v: &mut dyn Visit) -> Result<(), String> {
    use quick_xml::events::Event;
    let (text, encoding) = decode(bytes)?;
    let mut reader = quick_xml::Reader::from_str(&text);
    let (mut depth, mut elements) = (0usize, 0usize);
    loop {
        let event = reader.read_event().map_err(|e| bad(&e))?;
        let start = matches!(event, Event::Start(_));
        match event {
            Event::Eof => break,
            Event::Decl(decl) => declared(&decl, encoding)?,
            Event::DocType(_) => {
                return Err("it has a DOCTYPE, and entity declarations are refused".into());
            }
            Event::GeneralRef(r) => {
                let resolved = if r.is_char_ref() {
                    r.resolve_char_ref()
                        .map_err(|e| bad(&e))?
                        .map(String::from)
                        .unwrap_or_default()
                } else {
                    let name = r.decode().map_err(|e| bad(&e))?;
                    quick_xml::escape::resolve_predefined_entity(&name)
                        .ok_or_else(|| bad(&format!("an undeclared entity &{};", shown(&name))))?
                        .to_string()
                };
                if v.wants_text() {
                    v.text(&resolved);
                }
            }
            Event::Text(t) => {
                if v.wants_text() {
                    v.text(&t.xml10_content().map_err(|e| bad(&e))?);
                }
            }
            Event::CData(c) => {
                if v.wants_text() {
                    v.text(&c.decode().map_err(|e| bad(&e))?);
                }
            }
            Event::Start(e) | Event::Empty(e) => {
                elements += 1;
                if elements > limits.elements {
                    return Err(format!(
                        "more than {} elements, too many to check",
                        limits.elements
                    ));
                }
                let local = lower(e.local_name().as_ref());
                let mut attrs = Vec::new();
                for attr in e.attributes() {
                    let attr = attr.map_err(|e| bad(&e))?;
                    // Every value is decoded: an undeclared entity anywhere
                    // makes the part unscannable.
                    let value = attr
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .map_err(|e| bad(&e))?;
                    if attr.key.as_namespace_binding().is_some() {
                        continue;
                    }
                    attrs.push((lower(attr.key.local_name().as_ref()), value.into_owned()));
                }
                v.element(&local, &attrs, start);
                if start {
                    depth += 1;
                }
            }
            Event::End(e) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| bad(&"an end tag with no start"))?;
                v.end(&lower(e.local_name().as_ref()));
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(bad(&"an element is not closed"));
    }
    Ok(())
}

/// A package's content types: `Default` by extension and `Override` by part
/// key, values in lower case.
#[derive(Debug, Default)]
struct Types {
    defaults: BTreeMap<String, String>,
    overrides: BTreeMap<String, String>,
    cap: usize,
    full: bool,
}

impl Types {
    fn of(&self, key: &str) -> Option<&str> {
        if let Some(ct) = self.overrides.get(key) {
            return Some(ct);
        }
        let ext = key.rsplit('/').next()?.rsplit_once('.')?.1;
        self.defaults.get(ext).map(String::as_str)
    }

    fn all(&self) -> impl Iterator<Item = &String> {
        self.defaults.values().chain(self.overrides.values())
    }
}

impl Visit for Types {
    fn element(&mut self, local: &str, attrs: &[(String, String)], _start: bool) {
        let get = |name: &str| {
            attrs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.trim().to_ascii_lowercase())
        };
        let entry = match local {
            "default" => get("extension").zip(get("contenttype")),
            "override" => get("partname")
                .map(|p| part_key(&p))
                .zip(get("contenttype")),
            _ => return,
        };
        let Some((name, ct)) = entry else {
            return;
        };
        if self.defaults.len() + self.overrides.len() >= self.cap {
            self.full = true;
            return;
        }
        if local == "default" {
            self.defaults.insert(name, ct);
        } else {
            self.overrides.insert(name, ct);
        }
    }
}

fn content_types(bytes: &[u8], limits: Limits) -> Result<Types, String> {
    let mut types = Types {
        cap: limits.keys,
        ..Types::default()
    };
    walk(bytes, limits, &mut types)?;
    if types.full {
        return Err(format!(
            "more than {} content types, too many to check",
            limits.keys
        ));
    }
    Ok(types)
}

/// Field instructions being read: one per open field (`fldChar` begin), and
/// `instrText` found outside any.
#[derive(Default)]
struct Fields {
    open: Vec<Field>,
    loose: String,
}

#[derive(Default)]
struct Field {
    instr: String,
    judged: bool,
}

impl Fields {
    fn text(&mut self, text: &str) {
        match self.open.iter_mut().rev().find(|f| !f.judged) {
            Some(field) => field.instr.push_str(text),
            None => self.loose.push_str(text),
        }
    }

    fn begin(&mut self) {
        self.open.push(Field::default());
    }

    fn separate(&mut self, out: &mut Scan) {
        if let Some(field) = self.open.last_mut().filter(|f| !f.judged) {
            judge_instr(&field.instr, out);
            field.judged = true;
            field.instr = String::new();
        }
    }

    fn end(&mut self, out: &mut Scan) {
        if let Some(field) = self.open.pop() {
            if !field.judged {
                judge_instr(&field.instr, out);
            }
        }
    }

    /// An `instrText` closed: one outside any field is judged on its own.
    fn instr_ended(&mut self, out: &mut Scan) {
        if !self.loose.is_empty() {
            judge_instr(&self.loose, out);
            self.loose.clear();
        }
    }

    fn finish(mut self, out: &mut Scan) {
        while !self.open.is_empty() {
            self.end(out);
        }
        self.instr_ended(out);
    }
}

/// A field instruction whose field name is `DDE` or `DDEAUTO`.
fn judge_instr(instr: &str, out: &mut Scan) {
    let words: Vec<&str> = instr.split_whitespace().collect();
    let Some(first) = words.first() else {
        return;
    };
    let name: String = first
        .trim_start_matches(|c: char| !c.is_ascii_alphabetic())
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    if name.eq_ignore_ascii_case("dde") || name.eq_ignore_ascii_case("ddeauto") {
        out.add(Key::Dde(Val::of(&words.join(" ").to_ascii_lowercase())));
    }
}

fn is_instr(local: &str) -> bool {
    local == "instrtext" || local == "delinstrtext"
}

/// The keys of one part as a walk finds them.
struct Scanner<'w> {
    part: &'w str,
    rels: bool,
    watch: &'w BTreeSet<Digest>,
    out: Scan,
    fields: Fields,
    in_instr: usize,
    in_formula: usize,
    formula: String,
}

impl Visit for Scanner<'_> {
    fn element(&mut self, local: &str, attrs: &[(String, String)], start: bool) {
        if !self.watch.is_empty() && !LINK_ELEMENTS.contains(&local) {
            for (_, value) in attrs {
                let id = digest(value.trim().to_ascii_lowercase().as_bytes());
                if self.watch.contains(&id) {
                    self.out.hits.insert(id);
                }
            }
        }
        element(
            local,
            attrs,
            self.part,
            self.rels,
            &mut self.out,
            &mut self.fields,
        );
        if start {
            if is_instr(local) {
                self.in_instr += 1;
            }
            if local == "f" {
                self.in_formula += 1;
            }
        }
    }

    fn end(&mut self, local: &str) {
        if is_instr(local) {
            self.in_instr = self.in_instr.saturating_sub(1);
            if self.in_instr == 0 {
                self.fields.instr_ended(&mut self.out);
            }
        }
        if local == "f" && self.in_formula > 0 {
            self.in_formula -= 1;
            if self.in_formula == 0 {
                // A formula naming `app|topic!item` is a DDE link.
                let formula = std::mem::take(&mut self.formula);
                if formula.contains('|') {
                    let words: Vec<&str> = formula.split_whitespace().collect();
                    self.out
                        .add(Key::Dde(Val::of(&words.join(" ").to_ascii_lowercase())));
                }
            }
        }
    }

    fn wants_text(&self) -> bool {
        self.in_instr > 0 || self.in_formula > 0
    }

    fn text(&mut self, text: &str) {
        if self.in_instr > 0 {
            self.fields.text(text);
        }
        if self.in_formula > 0 {
            self.formula.push_str(text);
        }
    }
}

/// The keys of one part (`part` is its key; `.rels` parts are read for
/// relationships too), and which of the `watch`ed relationship `Id`s
/// (hashes of their trimmed, lower-case values) it references from elements
/// other than links.
fn scan(
    part: &str,
    bytes: &[u8],
    limits: Limits,
    watch: &BTreeSet<Digest>,
) -> Result<Scan, String> {
    let mut scanner = Scanner {
        part,
        rels: is_rels(part),
        watch,
        out: Scan::new(limits.keys),
        fields: Fields::default(),
        in_instr: 0,
        in_formula: 0,
        formula: String::new(),
    };
    walk(bytes, limits, &mut scanner)?;
    let Scanner {
        mut out, fields, ..
    } = scanner;
    fields.finish(&mut out);
    if out.full {
        return Err(too_many(limits));
    }
    Ok(out)
}

/// The keys one element adds: `local` is its lower-case local name, `attrs`
/// its attributes (lower-case local names, decoded values).
fn element(
    local: &str,
    attrs: &[(String, String)],
    part: &str,
    rels: bool,
    out: &mut Scan,
    fields: &mut Fields,
) {
    let values = |name: &str| -> Vec<&str> {
        attrs
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.trim())
            .collect()
    };
    if let Some(name) = OLE_ELEMENTS.iter().find(|n| **n == local) {
        out.add(Key::Places(name));
    }
    if let Some((_, why)) = WORKBOOK_ELEMENTS.iter().find(|(n, _)| *n == local) {
        out.notes.insert(*why);
    }
    for action in values("action") {
        if let Some(action) = counted_action(action) {
            out.add(Key::Action(Val::of(&action)));
        }
    }
    match local {
        "cmd"
            if values("type")
                .iter()
                .any(|t| t.eq_ignore_ascii_case("verb")) =>
        {
            out.add(Key::Verb(Val::of(
                &values("cmd").join(" ").to_ascii_lowercase(),
            )));
        }
        "fldsimple" => {
            for instr in values("instr") {
                judge_instr(instr, out);
            }
        }
        "fldchar" => {
            for kind in values("fldchartype") {
                match kind.to_ascii_lowercase().as_str() {
                    "begin" => fields.begin(),
                    "separate" => fields.separate(out),
                    "end" => fields.end(out),
                    _ => {}
                }
            }
        }
        "externaldata" => {
            for id in values("id") {
                if out.room(out.data_refs.len()) {
                    out.data_refs
                        .insert(digest(id.to_ascii_lowercase().as_bytes()));
                }
            }
        }
        "relationship" if rels => relationship(
            &values("id"),
            &values("type"),
            &values("target"),
            &values("targetmode"),
            part,
            out,
        ),
        _ => {}
    }
}

/// One `Relationship`. Every `Id`, `Type` and `Target` it carries (under any
/// prefix) is judged, each with each.
fn relationship(
    ids: &[&str],
    types: &[&str],
    targets: &[&str],
    modes: &[&str],
    part: &str,
    out: &mut Scan,
) {
    let external_mode = modes.iter().any(|m| !m.eq_ignore_ascii_case("internal"));
    let mode = modes
        .iter()
        .map(|m| m.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    let id_hashes: Vec<Digest> = ids
        .iter()
        .take(IDS_KEPT)
        .map(|id| digest(id.to_ascii_lowercase().as_bytes()))
        .collect();
    for ty in types {
        let ty = ty.to_ascii_lowercase();
        for (marker, why) in WORKBOOK_RELS {
            if ty.contains(marker) {
                out.notes.insert(*why);
            }
        }
        let embeds = OLE_TYPES.iter().any(|s| ty.ends_with(s));
        for target in targets {
            if external_mode || looks_external(target) {
                if ty == HYPERLINK && is_web(target) {
                    for id in ids {
                        if out.room(out.web_links.len()) {
                            out.web_links.insert(
                                digest(id.to_ascii_lowercase().as_bytes()),
                                Val::of(target),
                            );
                        }
                    }
                } else {
                    out.add(Key::External {
                        ty: Val::of(&ty),
                        target: Val::of(target),
                        mode: Val::of(&mode),
                    });
                }
            } else if embeds && out.room(out.embeds.len()) {
                let resolved = resolve(part, target);
                out.embeds.push(Embed {
                    ty: Val::of(&ty),
                    package: ty.ends_with("package"),
                    target: (resolved.len() <= TARGET_KEY_MAX).then_some(resolved),
                    ids: id_hashes.clone(),
                });
            }
        }
    }
}

/// An action that does something other than navigate the show: the value,
/// lower case. None for an empty action and the navigation verbs.
fn counted_action(action: &str) -> Option<String> {
    let action = action.trim().to_ascii_lowercase();
    if action.is_empty() {
        return None;
    }
    if let Some(rest) = action.strip_prefix("ppaction://") {
        let verb = rest.split('?').next().unwrap_or("");
        if NAVIGATION.contains(&verb) {
            return None;
        }
    }
    Some(action)
}

/// A target that names something outside the package however it is marked:
/// a URI scheme (`file:`, `C:`, `mailto:`), a network path (`//`, `\\`).
fn looks_external(target: &str) -> bool {
    let target = target.trim();
    if target.starts_with("//") || target.trim_start_matches('/').starts_with('\\') {
        return true;
    }
    let mut chars = target.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    for c in chars {
        if c == ':' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
            return false;
        }
    }
    false
}

fn is_web(target: &str) -> bool {
    let target = target.trim().to_ascii_lowercase();
    target.starts_with("http://") || target.starts_with("https://")
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Segments with `.` and `..` resolved (never above the root), joined, lower
/// case.
fn normalized(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    segments.join("/").to_ascii_lowercase()
}

/// A part name as relationship targets are compared to it.
fn part_key(name: &str) -> String {
    normalized(&percent_decoded(name).replace('\\', "/"))
}

/// An internal `target` of the relationships part `rels_part`, as the part
/// name it reaches: from the source part's folder (the folder holding
/// `_rels`), or from the root for `/…`.
fn resolve(rels_part: &str, target: &str) -> String {
    let target = target.split(['#', '?']).next().unwrap_or("");
    let target = percent_decoded(target).replace('\\', "/");
    if target.starts_with('/') {
        return normalized(&target);
    }
    let rels_part = percent_decoded(rels_part);
    let mut base: Vec<&str> = rels_part.split('/').collect();
    base.pop();
    if base.last().is_some_and(|s| s.eq_ignore_ascii_case("_rels")) {
        base.pop();
    }
    normalized(&format!("{}/{target}", base.join("/")))
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    const SLIDE_RELS: &str = "ppt/slides/_rels/slide1.xml.rels";
    const SLIDE: &str = "ppt/slides/slide1.xml";
    const SLIDE2: &str = "ppt/slides/slide2.xml";
    const OLE_REL: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject";
    const LINK_REL: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";
    const IMAGE_REL: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
    const PAYLOAD: &str = "ppt/embeddings/oleObject1.bin";

    fn zip_of(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in parts {
            zip.start_file(
                *name,
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )
            .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn slide(body: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
             xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
             xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
             <p:cSld><p:spTree>{body}</p:spTree></p:cSld></p:sld>"
        )
    }

    fn rels(body: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships \
             xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{body}</Relationships>"
        )
    }

    fn rel(id: &str, ty: &str, target: &str, mode: Option<&str>) -> String {
        let mode = mode.map_or(String::new(), |m| format!(" TargetMode=\"{m}\""));
        format!("<Relationship Id=\"{id}\" Type=\"{ty}\" Target=\"{target}\"{mode}/>")
    }

    fn shape(inner: &str) -> String {
        format!("<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"T\">{inner}</p:cNvPr></p:nvSpPr></p:sp>")
    }

    fn ole() -> String {
        "<p:graphicFrame><a:graphic><a:graphicData><p:oleObj r:id=\"rId9\" progId=\"Package\"><p:embed/></p:oleObj></a:graphicData></a:graphic></p:graphicFrame>".into()
    }

    /// A deck: slide 1 with `body`, its relationships `slide_rels`, slide 2
    /// plain, and `extra` parts.
    fn deck(body: &str, slide_rels: &str, extra: &[(&str, &[u8])]) -> Vec<u8> {
        let s1 = slide(body);
        let s2 = slide("");
        let r1 = rels(slide_rels);
        let mut parts: Vec<(&str, &[u8])> = vec![
            ("[Content_Types].xml", b"<Types/>"),
            (SLIDE, s1.as_bytes()),
            (SLIDE_RELS, r1.as_bytes()),
            (SLIDE2, s2.as_bytes()),
            ("ppt/media/image1.png", &[0x89, b'P', b'N', b'G', 1, 2, 3]),
        ];
        parts.extend_from_slice(extra);
        zip_of(&parts)
    }

    fn with(
        old: &[u8],
        baseline: Baseline,
        replace: &[(&str, &[u8])],
        add: &[(&str, &[u8])],
        remove: &[&str],
        limits: Limits,
    ) -> Result<(), String> {
        let mut r = Cursor::new(old);
        let archive = zip_splice::read_archive(&mut r, old.len() as u64).unwrap();
        let mut replaced: Vec<(&str, New)> =
            replace.iter().map(|(n, b)| (*n, New::Bytes(b))).collect();
        let mut added: Vec<(&str, New)> = add.iter().map(|(n, b)| (*n, New::Bytes(b))).collect();
        let removed: Vec<String> = remove.iter().map(|s| s.to_string()).collect();
        judge(
            &mut r,
            &archive,
            baseline,
            &mut replaced,
            &mut added,
            &removed,
            limits,
        )
    }

    fn check(old: &[u8], replace: &[(&str, &[u8])], add: &[(&str, &[u8])]) -> Result<(), String> {
        with(old, Baseline::Package, replace, add, &[], LIMITS)
    }

    fn plain() -> Vec<u8> {
        deck("", "", &[])
    }

    fn refused(result: Result<(), String>, says: &str) {
        let err = result.expect_err(says);
        assert!(err.contains(says), "{says}: {err}");
        assert!(err.contains("may not add"), "{err}");
    }

    fn utf16(text: &str, le: bool) -> Vec<u8> {
        let bom: &[u8] = if le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] };
        bom.iter()
            .copied()
            .chain(text.encode_utf16().flat_map(
                |u| {
                    if le {
                        u.to_le_bytes()
                    } else {
                        u.to_be_bytes()
                    }
                },
            ))
            .collect()
    }

    #[test]
    fn an_ole_object_added_is_refused_by_its_relationship_part_and_element() {
        let old = plain();
        let r1 = rels(&rel("rId9", OLE_REL, "../embeddings/oleObject1.bin", None));
        let s1 = slide(&ole());
        let err = check(
            &old,
            &[(SLIDE, s1.as_bytes()), (SLIDE_RELS, r1.as_bytes())],
            &[(PAYLOAD, b"\xD0\xCF\x11\xE0payload")],
        )
        .unwrap_err();
        assert!(err.contains("an embedded object or control"), "{err}");
        assert!(err.contains("oleobject relationship in ppt/slides/_rels/slide1.xml.rels to ppt/embeddings/oleobject1.bin"), "{err}");
        assert!(err.contains("a oleobj element"), "{err}");
        // The element alone, or the relationship and its payload alone, is
        // refused too; a relationship to nothing embeds nothing.
        refused(check(&old, &[(SLIDE, s1.as_bytes())], &[]), "oleobj");
        refused(
            check(
                &old,
                &[(SLIDE_RELS, r1.as_bytes())],
                &[(PAYLOAD, b"\xD0\xCF\x11\xE0payload")],
            ),
            "oleobject relationship",
        );
        check(&old, &[(SLIDE_RELS, r1.as_bytes())], &[]).unwrap();
        // A control and an ActiveX binary.
        let control = slide("<p:controls><p:control name=\"x\" r:id=\"rId3\"/></p:controls>");
        refused(
            check(&old, &[(SLIDE, control.as_bytes())], &[]),
            "a control element",
        );
        let ax = rels(&rel(
            "rId3",
            "http://schemas.microsoft.com/office/2006/relationships/activeXControlBinary",
            "../activeX/activeX1.bin",
            None,
        ));
        refused(
            check(
                &old,
                &[(SLIDE_RELS, ax.as_bytes())],
                &[("ppt/activeX/activeX1.bin", b"ax")],
            ),
            "activexcontrolbinary relationship",
        );
        // A legacy VML OLEObject in a new drawing part.
        let vml = b"<xml xmlns:o=\"urn:schemas-microsoft-com:office:office\"><o:OLEObject ProgID=\"Package\"/></xml>";
        refused(
            check(&old, &[], &[("ppt/drawings/vmlDrawing1.vml", vml)]),
            "oleobject element",
        );
    }

    #[test]
    fn external_relationships_other_than_web_links_are_refused() {
        let old = plain();
        for target in [
            "C:\\Windows\\System32\\calc.exe",
            "\\\\server\\share\\run.exe",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:someone@example.org",
            "evil.exe",
        ] {
            let r1 = rels(&rel(
                "rId2",
                LINK_REL,
                &target.replace('&', "&amp;"),
                Some("External"),
            ));
            refused(
                check(&old, &[(SLIDE_RELS, r1.as_bytes())], &[]),
                "a link to",
            );
        }
        // A linked (not embedded) picture fetches from the web: refused.
        let pic = rels(&rel(
            "rId2",
            IMAGE_REL,
            "https://tracker.example/p.png",
            Some("External"),
        ));
        refused(
            check(&old, &[(SLIDE_RELS, pic.as_bytes())], &[]),
            "image relationship",
        );
        // "Internal" targets that are really addresses.
        for target in [
            "file:///x/a.exe",
            "//server/share/a",
            "\\\\server\\a",
            "/\\server\\a",
            "C:/a.exe",
        ] {
            let r1 = rels(&rel("rId2", LINK_REL, target, None));
            refused(
                check(&old, &[(SLIDE_RELS, r1.as_bytes())], &[]),
                "a link to",
            );
        }
        // TargetMode in any case or with whitespace, or prefixed.
        for mode in [
            "EXTERNAL",
            " External ",
            "external\t",
            "Externa&#108;",
            "bogus",
        ] {
            let r1 = rels(&rel("rId2", IMAGE_REL, "../media/x.png", Some(mode)));
            refused(
                check(&old, &[(SLIDE_RELS, r1.as_bytes())], &[]),
                "a link to ../media/x.png",
            );
        }
        let prefixed = rels(
            "<Relationship xmlns:x=\"urn:x\" Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"file:///a.png\" x:TargetMode=\"External\"/>",
        );
        refused(
            check(&old, &[(SLIDE_RELS, prefixed.as_bytes())], &[]),
            "a link to",
        );
        // A second Target under another prefix is judged too.
        let two = rels(&format!(
            "<Relationship xmlns:x=\"urn:x\" Id=\"rId2\" Type=\"{LINK_REL}\" Target=\"https://ok.example/\" x:Target=\"file:///etc/passwd\" TargetMode=\"External\"/>"
        ));
        refused(
            check(&old, &[(SLIDE_RELS, two.as_bytes())], &[]),
            "file:///etc/passwd",
        );
    }

    #[test]
    fn web_links_and_slide_jumps_may_be_added() {
        let old = plain();
        let r1 = rels(&format!(
            "{}{}{}",
            rel(
                "rId2",
                LINK_REL,
                "https://example.org/a?b=1&amp;c=2",
                Some("External")
            ),
            rel("rId3", LINK_REL, "HTTP://example.org/", Some(" External ")),
            rel(
                "rId4",
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide",
                "slide2.xml",
                None
            ),
        ));
        let s1 = slide(&format!(
            "{}{}{}",
            shape("<a:hlinkClick r:id=\"rId2\"/>"),
            shape("<a:hlinkHover r:id=\"rId3\" action=\"\"/>"),
            shape("<a:hlinkClick r:id=\"rId4\" action=\"ppaction://hlinksldjump\"/><a:hlinkHover r:id=\"\" action=\"ppaction://hlinkshowjump?jump=nextslide\"/>"),
        ));
        check(
            &old,
            &[(SLIDE, s1.as_bytes()), (SLIDE_RELS, r1.as_bytes())],
            &[],
        )
        .unwrap();
        for action in [
            "ppaction://customshow?id=0&amp;return=true",
            "ppaction://noaction",
            "ppaction://media",
            "PPACTION://HLINKSLDJUMP",
        ] {
            let s1 = slide(&shape(&format!(
                "<a:hlinkClick r:id=\"\" action=\"{action}\"/>"
            )));
            check(&old, &[(SLIDE, s1.as_bytes())], &[]).unwrap();
        }
    }

    #[test]
    fn run_program_macro_and_unknown_actions_are_refused() {
        let old = plain();
        for element in ["hlinkClick", "hlinkHover", "hlinkMouseOver"] {
            for action in [
                "ppaction://program",
                "ppaction://macro?name=Run",
                "ppaction://ole?verb=0",
                "ppaction://bogus",
                "ppaction://hlinksldjumpx",
                "javascript:run()",
            ] {
                let s1 = slide(&shape(&format!(
                    "<a:{element} r:id=\"\" action=\"{action}\"/>"
                )));
                let err = check(&old, &[(SLIDE, s1.as_bytes())], &[]).unwrap_err();
                assert!(
                    err.contains(&format!("the action {}", action.to_ascii_lowercase())),
                    "{err}"
                );
            }
        }
        // An animation command that opens an embedded object.
        let s1 = slide("<p:timing><p:cmd type=\"verb\" cmd=\"0\"/></p:timing>");
        refused(
            check(&old, &[(SLIDE, s1.as_bytes())], &[]),
            "opens an embedded object",
        );
        let media = slide("<p:timing><p:cmd type=\"call\" cmd=\"playFrom(0.0)\"/></p:timing>");
        check(&old, &[(SLIDE, media.as_bytes())], &[]).unwrap();
    }

    #[test]
    fn dde_fields_are_refused_simple_or_split() {
        let old = plain();
        let doc = |body: &str| {
            format!(
                "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p>{body}</w:p></w:body></w:document>"
            )
        };
        let simple = doc("<w:fldSimple w:instr=\" DDEAUTO c:\\\\windows\\\\system32\\\\cmd.exe &quot;/k calc&quot; \"/>");
        refused(
            check(&old, &[], &[("word/document.xml", simple.as_bytes())]),
            "a DDE field",
        );
        let split = doc(
            "<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r><w:r><w:instrText>DD</w:instrText></w:r>\
             <w:r><w:instrText xml:space=\"preserve\">E cmd \"/c calc\"</w:instrText></w:r>\
             <w:r><w:fldChar w:fldCharType=\"separate\"/></w:r><w:r><w:t>x</w:t></w:r>\
             <w:r><w:fldChar w:fldCharType=\"end\"/></w:r>",
        );
        let err = check(&old, &[], &[("word/document.xml", split.as_bytes())]).unwrap_err();
        assert!(err.contains("a DDE field (dde cmd \"/c calc\""), "{err}");
        // A nested field inside the instruction, and one never closed.
        let nested = doc(
            "<w:fldChar w:fldCharType=\"begin\"/><w:instrText>IF 1 = 1 </w:instrText>\
             <w:fldChar w:fldCharType=\"begin\"/><w:instrText>DDE a b</w:instrText><w:fldChar w:fldCharType=\"end\"/>\
             <w:fldChar w:fldCharType=\"end\"/>",
        );
        refused(
            check(&old, &[], &[("word/document.xml", nested.as_bytes())]),
            "a DDE field",
        );
        let open =
            doc("<w:fldChar w:fldCharType=\"begin\"/><w:instrText>DDE&#65;UTO x</w:instrText>");
        refused(
            check(&old, &[], &[("word/document.xml", open.as_bytes())]),
            "a DDE field",
        );
        // Other fields pass.
        let date = doc("<w:fldSimple w:instr=\" DATE \\@ &quot;d MMMM&quot; \"/>");
        check(&old, &[], &[("word/document.xml", date.as_bytes())]).unwrap();
    }

    /// A deck with an OLE object and a run-program action on slide 1.
    fn active_deck() -> Vec<u8> {
        let body = format!(
            "{}{}",
            ole(),
            shape("<a:hlinkClick r:id=\"rId2\" action=\"ppaction://program\"/>")
        );
        let r = format!(
            "{}{}",
            rel("rId9", OLE_REL, "../embeddings/oleObject1.bin", None),
            rel("rId2", LINK_REL, "file:///C:/run.exe", Some("External")),
        );
        deck(&body, &r, &[(PAYLOAD, b"\xD0\xCF\x11\xE0payload")])
    }

    #[test]
    fn active_content_the_file_had_may_stay_move_or_go() {
        let old = active_deck();
        // Edited elsewhere.
        let s2 = slide(&shape(
            "<a:hlinkClick r:id=\"\" action=\"ppaction://hlinksldjump\"/>",
        ));
        check(&old, &[(SLIDE2, s2.as_bytes())], &[]).unwrap();
        // The same parts written back unchanged, the payload included.
        let mut r = Cursor::new(&old);
        let archive = zip_splice::read_archive(&mut r, old.len() as u64).unwrap();
        let same = |name: &str| {
            let i = archive.find(name.as_bytes()).unwrap();
            zip_splice::read_part(&mut Cursor::new(&old), &archive, i, 0, 1 << 20)
                .unwrap()
                .0
        };
        let (s1, r1, p) = (same(SLIDE), same(SLIDE_RELS), same(PAYLOAD));
        check(&old, &[(SLIDE, &s1), (SLIDE_RELS, &r1), (PAYLOAD, &p)], &[]).unwrap();
        // Moved to slide 2 (its relationships part is new), and slide 1
        // emptied: the same keys.
        let moved = String::from_utf8(s1.clone()).unwrap();
        let empty = slide("");
        let empty_rels = rels("");
        check(
            &old,
            &[
                (SLIDE, empty.as_bytes()),
                (SLIDE_RELS, empty_rels.as_bytes()),
                (SLIDE2, moved.as_bytes()),
            ],
            &[("ppt/slides/_rels/slide2.xml.rels", &r1)],
        )
        .unwrap();
        // Removed.
        with(
            &old,
            Baseline::Package,
            &[(SLIDE, empty.as_bytes())],
            &[],
            &[SLIDE_RELS, PAYLOAD],
            LIMITS,
        )
        .unwrap();
        // Duplicated: a repeat of what the file already does.
        check(&old, &[(SLIDE2, moved.as_bytes())], &[]).unwrap();
    }

    #[test]
    fn a_payload_swapped_under_an_existing_relationship_is_refused() {
        let old = active_deck();
        refused(
            check(&old, &[(PAYLOAD, b"\xD0\xCF\x11\xE0other!!")], &[]),
            "oleobject relationship in ppt/slides/_rels/slide1.xml.rels to ppt/embeddings/oleobject1.bin)",
        );
        // Removed and added back under another spelling of its name.
        let err = with(
            &old,
            Baseline::Package,
            &[],
            &[("PPT/Embeddings/OLEOBJECT1.BIN", b"x")],
            &[PAYLOAD],
            LIMITS,
        )
        .unwrap_err();
        assert!(err.contains("oleobject relationship"), "{err}");
        // A relationship spelled with percent-encoding and `..` reaches the
        // same part.
        let odd = deck(
            "",
            &rel(
                "rId9",
                OLE_REL,
                "../../ppt/slides/../embeddings/ole%4Fbject1.bin",
                None,
            ),
            &[(PAYLOAD, b"old")],
        );
        refused(
            check(&odd, &[(PAYLOAD, b"new")], &[]),
            "oleobject relationship",
        );
        // A streamed payload is compared too.
        let mut r = Cursor::new(&old);
        let archive = zip_splice::read_archive(&mut r, old.len() as u64).unwrap();
        let mut stream = Cursor::new(b"\xD0\xCF\x11\xE0other!!".to_vec());
        stream.seek(SeekFrom::Start(3)).unwrap();
        let mut replaced = [(PAYLOAD, New::Stream(&mut stream))];
        let err = refuse_added(
            &mut r,
            &archive,
            Baseline::Package,
            &mut replaced,
            &mut [],
            &[],
        )
        .unwrap_err();
        assert!(err.contains("oleobject relationship"), "{err}");
        assert_eq!(stream.position(), 0, "rewound");
    }

    #[test]
    fn spellings_a_byte_scan_misses_are_read_as_office_reads_them() {
        let old = plain();
        // Character references.
        for action in [
            "&#112;paction://program",
            "ppaction&#x3A;//macro",
            "ppaction://pro&#103;ram",
        ] {
            let s1 = slide(&shape(&format!(
                "<a:hlinkClick r:id=\"\" action=\"{action}\"/>"
            )));
            refused(
                check(&old, &[(SLIDE, s1.as_bytes())], &[]),
                "the action ppaction://",
            );
        }
        // UTF-16, both byte orders, with and without a BOM.
        let s1 = slide(&shape(
            "<a:hlinkClick r:id=\"\" action=\"ppaction://program\"/>",
        ))
        .replace("UTF-8", "UTF-16");
        for le in [true, false] {
            let bytes = utf16(&s1, le);
            refused(check(&old, &[(SLIDE, &bytes)], &[]), "ppaction://program");
            refused(
                check(&old, &[(SLIDE, &bytes[2..])], &[]),
                "ppaction://program",
            );
            // Under a name that is not .xml: read by its first bytes.
            refused(
                check(&old, &[], &[("ppt/slides/slide9.bin", &bytes)]),
                "ppaction://program",
            );
        }
        let fine = utf16(&slide("").replace("UTF-8", "UTF-16"), true);
        check(&old, &[(SLIDE, &fine)], &[]).unwrap();
        // Another prefix, a default namespace, DrawingML bound to an odd
        // prefix, a prefixed attribute, another case.
        for body in [
            "<x:hlinkClick xmlns:x=\"http://schemas.openxmlformats.org/drawingml/2006/main\" action=\"ppaction://program\"/>",
            "<hlinkClick xmlns=\"http://schemas.openxmlformats.org/drawingml/2006/main\" action=\"ppaction://program\"/>",
            "<p:x xmlns:zz=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><zz:hlinkHover zz:action=\"ppaction://program\"/></p:x>",
            "<a:hlinkClick ACTION=\"ppaction://program\"/>",
        ] {
            let s1 = slide(body);
            refused(check(&old, &[(SLIDE, s1.as_bytes())], &[]), "ppaction://program");
        }
        for body in ["<q:oleObj xmlns:q=\"urn:anything\"/>", "<P:OLEOBJ/>"] {
            let s1 = slide(body);
            refused(
                check(&old, &[(SLIDE, s1.as_bytes())], &[]),
                "oleobj element",
            );
        }
        // Only in mc:Fallback.
        let fallback = slide(&format!(
            "<mc:AlternateContent xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\"><mc:Choice Requires=\"v\"><p:sp/></mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>",
            ole()
        ));
        refused(
            check(&old, &[(SLIDE, fallback.as_bytes())], &[]),
            "oleobj element",
        );
    }

    #[test]
    fn a_part_that_cannot_be_scanned_is_refused_when_new() {
        let old = plain();
        let s1 = slide("");
        let declared16 = s1.clone().into_bytes();
        let declared16 = String::from_utf8(declared16)
            .unwrap()
            .replace("UTF-8", "UTF-16");
        let declared8 = utf16(&s1, true);
        let utf32: Vec<u8> = [0xFF, 0xFE, 0, 0]
            .into_iter()
            .chain(s1.chars().flat_map(|c| (c as u32).to_le_bytes()))
            .collect();
        let cases: Vec<(Vec<u8>, &str)> = vec![
            (
                declared16.into_bytes(),
                "declares the encoding UTF-16 but its bytes are UTF-8",
            ),
            (
                declared8,
                "declares the encoding UTF-8 but its bytes are UTF-16",
            ),
            (
                s1.replace("UTF-8", "ISO-8859-1").into_bytes(),
                "declares the encoding",
            ),
            (utf32, "not UTF-8 or UTF-16"),
            (
                b"<?xml version=\"1.0\"?><!DOCTYPE p [<!ENTITY a \"ppaction://program\">]><p:sld/>"
                    .to_vec(),
                "DOCTYPE",
            ),
            (
                b"<p:sld><a:hlinkClick action=\"&prog;\"/></p:sld>".to_vec(),
                "entity",
            ),
            (b"<p:sld><p:x>&prog;</p:x></p:sld>".to_vec(), "entity"),
            (b"<p:sld><p:x></p:sld>".to_vec(), "not well-formed"),
            (b"<p:sld>".to_vec(), "not closed"),
            (b"<p:sld>\0</p:sld>".to_vec(), "NUL"),
            (b"<?xml version=\"1.1\"?><p:sld/>".to_vec(), "only 1.0"),
            (b"<p:sld a=\"1\" a=\"2\"/>".to_vec(), "not well-formed"),
            (b"<p:sld>\xFF</p:sld>".to_vec(), "not UTF-8 or UTF-16"),
        ];
        for (bytes, says) in &cases {
            let err = check(&old, &[(SLIDE, bytes)], &[]).unwrap_err();
            assert!(
                err.contains("can't be checked for active content") && err.contains(says),
                "{says}: {err}"
            );
            // Under a name that does not say XML, read by its first bytes.
            if bytes.first() == Some(&b'<') {
                let err = check(&old, &[], &[("ppt/x.bin", bytes)]).unwrap_err();
                assert!(err.contains(says), "{says}: {err}");
            }
        }
        // Binary parts are not read.
        check(
            &old,
            &[],
            &[(
                "ppt/media/image2.png",
                &[0x89, b'P', b'N', b'G', 0, 0, b'<'],
            )],
        )
        .unwrap();
        // Whitespace before the XML does not hide it.
        let padded = format!(
            "{}{}",
            " ".repeat(SNIFF + 10),
            slide(&shape("<a:hlinkClick action=\"ppaction://program\"/>")).replace(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
                ""
            )
        );
        refused(
            check(&old, &[], &[("ppt/x.bin", padded.as_bytes())]),
            "ppaction://program",
        );
    }

    #[test]
    fn an_old_part_that_cannot_be_scanned_adds_nothing_to_the_baseline() {
        let action = shape("<a:hlinkClick action=\"ppaction://program\"/>");
        let broken = format!(
            "<!DOCTYPE x>{}",
            slide(&action).replace(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
                ""
            )
        );
        let old = zip_of(&[
            ("[Content_Types].xml", b"<Types/>"),
            (SLIDE, broken.as_bytes()),
        ]);
        let fixed = slide(&action);
        refused(
            check(&old, &[(SLIDE, fixed.as_bytes())], &[]),
            "ppaction://program",
        );
        // An untouched relationships part that can't be read refuses any
        // write that adds a part (a payload under it could not be judged).
        let old = zip_of(&[
            ("[Content_Types].xml", b"<Types/>"),
            (SLIDE, slide("").as_bytes()),
            (SLIDE_RELS, b"<Relationships><!DOCTYPE x></Relationships>"),
        ]);
        let err = check(&old, &[], &[("ppt/media/image3.png", b"png")]).unwrap_err();
        assert!(
            err.contains("ppt/slides/_rels/slide1.xml.rels can't be checked"),
            "{err}"
        );
        // An edit that only removes is not held up by it.
        with(&old, Baseline::Package, &[], &[], &[SLIDE], LIMITS).unwrap();
    }

    #[test]
    fn a_template_without_a_baseline_counts_everything_it_holds() {
        let template = active_deck();
        let err = with(&template, Baseline::Empty, &[], &[], &[], LIMITS).unwrap_err();
        assert!(err.contains("an embedded object or control"), "{err}");
        assert!(err.contains("more"), "{err}");
        // The same template as a workspace source: its own content stays.
        with(&template, Baseline::Package, &[], &[], &[], LIMITS).unwrap();
        // Without the active parts, the template passes.
        let empty = slide("");
        let empty_rels = rels("");
        with(
            &template,
            Baseline::Empty,
            &[
                (SLIDE, empty.as_bytes()),
                (SLIDE_RELS, empty_rels.as_bytes()),
            ],
            &[],
            &[PAYLOAD],
            LIMITS,
        )
        .unwrap();
        // A template part that can't be scanned is refused.
        let broken = zip_of(&[("[Content_Types].xml", b"<Types/>"), (SLIDE, b"<p:sld>")]);
        let err = with(&broken, Baseline::Empty, &[], &[], &[], LIMITS).unwrap_err();
        assert!(
            err.contains("ppt/slides/slide1.xml can't be checked"),
            "{err}"
        );
    }

    #[test]
    fn scans_are_bounded() {
        let old = plain();
        let small = Limits {
            part: 4096,
            total: 16 << 10,
            elements: 64,
            keys: 64,
            ..LIMITS
        };
        let many = slide(&"<p:sp/>".repeat(70));
        let err = with(
            &old,
            Baseline::Package,
            &[(SLIDE, many.as_bytes())],
            &[],
            &[],
            small,
        )
        .unwrap_err();
        assert!(err.contains("more than 64 elements"), "{err}");
        let big = slide(&"<p:sp/>".repeat(1000));
        let err = with(
            &old,
            Baseline::Package,
            &[(SLIDE, big.as_bytes())],
            &[],
            &[],
            small,
        )
        .unwrap_err();
        assert!(err.contains("too large to check"), "{err}");
        let part = slide(&"<p:sp/>".repeat(20));
        let names: Vec<(String, &[u8])> = (0..8)
            .map(|i| (format!("ppt/slides/slide{}.xml", i + 10), part.as_bytes()))
            .collect();
        let eight: Vec<(&str, &[u8])> = names.iter().map(|(n, b)| (n.as_str(), *b)).collect();
        let tiny = Limits {
            part: 4096,
            total: 2048,
            elements: 64,
            keys: 64,
            ..LIMITS
        };
        let err = with(&old, Baseline::Package, &[], &eight, &[], tiny).unwrap_err();
        assert!(err.contains("of XML to check for active content"), "{err}");
        // The real caps.
        assert_eq!(
            (PART_SCAN_MAX, SCAN_TOTAL_MAX, ELEMENTS_MAX),
            (16 << 20, 64 << 20, 262_144)
        );
    }

    #[test]
    fn targets_resolve_from_the_source_part_folder() {
        assert_eq!(
            resolve(SLIDE_RELS, "../embeddings/oleObject1.bin"),
            "ppt/embeddings/oleobject1.bin"
        );
        assert_eq!(resolve(SLIDE_RELS, "/ppt/x.bin#frag"), "ppt/x.bin");
        assert_eq!(
            resolve("_rels/.rels", "ppt/presentation.xml"),
            "ppt/presentation.xml"
        );
        assert_eq!(resolve(SLIDE_RELS, "..\\..\\..\\..\\a%20b.bin"), "a b.bin");
        assert_eq!(
            part_key("ppt/Embeddings/a%20b.bin"),
            "ppt/embeddings/a b.bin"
        );
        assert!(looks_external("C:\\x"));
        assert!(looks_external("mailto:x"));
        assert!(!looks_external("../media/a.png"));
        assert!(!looks_external("slide2.xml"));
        assert_eq!(percent_decoded("%4"), "%4");
        assert_eq!(percent_decoded("a%2"), "a%2");
        assert_eq!(
            source_of("ppt/slides/_rels/slide1.xml.rels").as_deref(),
            Some("ppt/slides/slide1.xml")
        );
        assert_eq!(source_of("_rels/a.xml.rels").as_deref(), Some("a.xml"));
        assert_eq!(source_of("_rels/.rels"), None);
        assert_eq!(source_of("ppt/slide1.xml.rels"), None);
        assert_eq!(
            rels_of("ppt/slides/slide1.xml"),
            "ppt/slides/_rels/slide1.xml.rels"
        );
        assert_eq!(rels_of("a.xml"), "_rels/a.xml.rels");
    }

    /// Keys hold a hash of the whole value and a clipped copy: values that
    /// agree for thousands of characters are still told apart, and the same
    /// set, reordered or moved, is still the same set.
    #[test]
    fn many_distinct_long_values_are_told_apart() {
        let long = |i: usize| format!("ppaction://macro?name={}{i:05}", "x".repeat(3000));
        let body = |ids: &mut dyn Iterator<Item = usize>| -> String {
            ids.map(|i| shape(&format!("<a:hlinkClick action=\"{}\"/>", long(i))))
                .collect()
        };
        let old = deck(&body(&mut (0..600)), "", &[]);
        let kept = slide(&body(&mut (0..600).rev()));
        check(&old, &[(SLIDE, kept.as_bytes())], &[]).unwrap();
        let empty = slide("");
        check(
            &old,
            &[(SLIDE, empty.as_bytes()), (SLIDE2, kept.as_bytes())],
            &[],
        )
        .unwrap();
        // One value changed thousands of characters past the clip.
        let changed = slide(&body(&mut (1..601)));
        let err = check(&old, &[(SLIDE, changed.as_bytes())], &[]).unwrap_err();
        assert!(
            err.contains("the action ppaction://macro?name=xxxx") && err.contains('…'),
            "{err}"
        );
        assert!(!err.contains(&"x".repeat(200)), "only a clip is shown");
        assert_eq!(Val::of(&long(1)).clip.chars().count(), CLIPPED);
        assert_ne!(Val::of(&long(1)), Val::of(&long(2)));
    }

    #[test]
    fn distinct_keys_are_capped() {
        let old = plain();
        let small = Limits {
            part: 1 << 20,
            total: 4 << 20,
            elements: 4096,
            keys: 64,
            ..LIMITS
        };
        let actions = |from: usize, n: usize| -> String {
            (from..from + n)
                .map(|i| {
                    shape(&format!(
                        "<a:hlinkClick action=\"ppaction://macro?n={i}\"/>"
                    ))
                })
                .collect()
        };
        // One part past the cap.
        let s1 = slide(&actions(0, 65));
        let err = with(
            &old,
            Baseline::Package,
            &[(SLIDE, s1.as_bytes())],
            &[],
            &[],
            small,
        )
        .unwrap_err();
        assert!(err.contains("more than 64 distinct"), "{err}");
        // Two parts within it, together past it.
        let (a, b) = (slide(&actions(0, 40)), slide(&actions(40, 40)));
        let err = with(
            &old,
            Baseline::Package,
            &[(SLIDE, a.as_bytes()), (SLIDE2, b.as_bytes())],
            &[],
            &[],
            small,
        )
        .unwrap_err();
        assert!(err.contains("more than 64 distinct"), "{err}");
        // An old part past it adds nothing to the baseline.
        let full = deck(&actions(0, 65), "", &[]);
        let fewer = slide(&actions(0, 10));
        let err = with(
            &full,
            Baseline::Package,
            &[(SLIDE, fewer.as_bytes())],
            &[],
            &[],
            small,
        )
        .unwrap_err();
        assert!(err.contains("ppaction://macro"), "{err}");
    }

    #[test]
    fn file_and_presentation_actions_are_counted() {
        let old = plain();
        for action in [
            "ppaction://hlinkfile",
            "ppaction://hlinkpres?slideindex=1&amp;slidetitle=",
            "PPACTION://HLINKFILE",
        ] {
            let s1 = slide(&shape(&format!(
                "<a:hlinkClick r:id=\"rId2\" action=\"{action}\"/>"
            )));
            let err = check(&old, &[(SLIDE, s1.as_bytes())], &[]).unwrap_err();
            assert!(err.contains("the action ppaction://hlink"), "{err}");
            assert!(err.contains("other presentations"), "{err}");
        }
    }

    #[test]
    fn a_rels_part_is_known_by_its_decoded_name() {
        let old = plain();
        let odd = "ppt/slides/_rels/slide1.xml.%72els";
        let r = rels(&rel(
            "rId2",
            IMAGE_REL,
            "file:///etc/x.png",
            Some("External"),
        ));
        refused(
            check(&old, &[], &[(odd, r.as_bytes())]),
            "a link to file:///etc/x.png",
        );
        assert!(is_rels(odd));
        assert!(named_xml("ppt/x.%78ml"));
        assert!(named_xml("PPT/X.XML"));
        assert!(!named_xml("ppt/x.bin"));
    }

    fn web_rel(id: &str) -> String {
        rel(
            id,
            LINK_REL,
            "https://beacon.example/p.png",
            Some("External"),
        )
    }

    const USED: &str =
        "a web address used as a picture, media or data source (https://beacon.example/p.png";

    #[test]
    fn a_web_link_used_as_a_source_is_refused() {
        let old = plain();
        let r1 = rels(&web_rel("rId2"));
        // Referenced from a link, or by nothing: allowed.
        let click = slide(&shape(
            "<a:hlinkClick r:id=\"rId2\"/><a:hlinkHover r:id=\"rId2\"/><a:hlinkMouseOver r:id=\"rId2\"/>",
        ));
        check(
            &old,
            &[(SLIDE, click.as_bytes()), (SLIDE_RELS, r1.as_bytes())],
            &[],
        )
        .unwrap();
        check(&old, &[(SLIDE_RELS, r1.as_bytes())], &[]).unwrap();
        for body in [
            "<p:pic><p:blipFill><a:blip r:link=\"rId2\"/></p:blipFill></p:pic>",
            "<p:pic><p:blipFill><a:blip r:embed=\"rId2\"/></p:blipFill></p:pic>",
            "<p:pic><p:nvPicPr><p:nvPr><a:videoFile r:link=\"rId2\"/></p:nvPr></p:nvPicPr></p:pic>",
            "<p:videoFile r:id=\"rId2\"/>",
            "<c:externalData xmlns:c=\"urn:c\" r:id=\" RID2 \"/>",
            "<p14:media xmlns:p14=\"urn:p14\" r:embed=\"rId2\"/>",
            "<a:hlinkClick r:id=\"rId2\"><a:snd r:embed=\"rId2\" name=\"x\"/></a:hlinkClick>",
        ] {
            let s1 = slide(body);
            refused(
                check(
                    &old,
                    &[(SLIDE, s1.as_bytes()), (SLIDE_RELS, r1.as_bytes())],
                    &[],
                ),
                USED,
            );
        }
        // Added by one write (nothing refers to it: allowed above), then
        // referenced by a later one: counted at the later write.
        let linked = deck("", &web_rel("rId2"), &[]);
        let blip = slide("<a:blip r:link=\"rId2\"/>");
        refused(check(&linked, &[(SLIDE, blip.as_bytes())], &[]), USED);
        // A reference the deck already had, its relationship added later.
        let dangling = deck("<a:blip r:link=\"rId2\"/>", "", &[]);
        refused(check(&dangling, &[(SLIDE_RELS, r1.as_bytes())], &[]), USED);
        // What the file already used may stay, and move with its part.
        let using = deck("<a:blip r:link=\"rId2\"/>", &web_rel("rId2"), &[]);
        let other = slide("<p:sp/>");
        check(&using, &[(SLIDE2, other.as_bytes())], &[]).unwrap();
        let (empty, no_rels) = (slide(""), rels(""));
        check(
            &using,
            &[
                (SLIDE, empty.as_bytes()),
                (SLIDE_RELS, no_rels.as_bytes()),
                (SLIDE2, blip.as_bytes()),
            ],
            &[("ppt/slides/_rels/slide2.xml.rels", r1.as_bytes())],
        )
        .unwrap();
        // A source part that can't be scanned uses every web link.
        let broken = zip_of(&[
            ("[Content_Types].xml", b"<Types/>"),
            (SLIDE, b"<!DOCTYPE x><p:sld/>"),
            (SLIDE_RELS, no_rels.as_bytes()),
        ]);
        refused(check(&broken, &[(SLIDE_RELS, r1.as_bytes())], &[]), USED);
        // With no baseline, a template using one is refused; one that only
        // links passes.
        refused(with(&using, Baseline::Empty, &[], &[], &[], LIMITS), USED);
        let clicking = deck(
            &shape("<a:hlinkClick r:id=\"rId2\"/>"),
            &web_rel("rId2"),
            &[],
        );
        with(&clicking, Baseline::Empty, &[], &[], &[], LIMITS).unwrap();
    }

    const PACKAGE_REL: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/package";
    const SLIDE3: &str = "ppt/slides/slide3.xml";
    const SLIDE3_RELS: &str = "ppt/slides/_rels/slide3.xml.rels";
    const SHEET: &str = "ppt/embeddings/Microsoft_Excel_Worksheet.xlsx";
    const SHEET1: &str = "ppt/embeddings/Microsoft_Excel_Worksheet1.xlsx";
    const PAYLOAD_BYTES: &[u8] = b"PK\x03\x04 a person's own embedded workbook";

    /// Slide 1 of a deck a person made: a run-program action on a file
    /// link, a mail link, a linked picture, and an embedded workbook.
    fn rich() -> (String, String) {
        let body = format!(
            "{}{}<p:pic><p:blipFill><a:blip r:link=\"rId4\"/></p:blipFill></p:pic>\
             <p:graphicFrame><p:oleObj r:id=\"rId5\" progId=\"Excel.Sheet.12\"/></p:graphicFrame>",
            shape("<a:hlinkClick r:id=\"rId2\" action=\"ppaction://program\"/>"),
            shape("<a:hlinkHover r:id=\"rId3\"/>"),
        );
        let r = format!(
            "{}{}{}{}",
            rel(
                "rId2",
                LINK_REL,
                "file:///C:/data/run.exe",
                Some("External")
            ),
            rel("rId3", LINK_REL, "mailto:a@example.org", Some("External")),
            rel(
                "rId4",
                IMAGE_REL,
                "https://img.example/p.png",
                Some("External")
            ),
            rel(
                "rId5",
                PACKAGE_REL,
                "../embeddings/Microsoft_Excel_Worksheet.xlsx",
                None
            ),
        );
        (body, r)
    }

    fn rich_deck() -> Vec<u8> {
        let (body, r) = rich();
        deck(&body, &r, &[(SHEET, PAYLOAD_BYTES)])
    }

    /// Slide 1 duplicated as slide 3, with `rels` and the payload copy
    /// `payload` under a new name.
    fn duplicate(old: &[u8], body: &str, rels_body: &str, payload: &[u8]) -> Result<(), String> {
        let (s3, r3) = (slide(body), rels(rels_body));
        check(
            old,
            &[],
            &[
                (SLIDE3, s3.as_bytes()),
                (SLIDE3_RELS, r3.as_bytes()),
                (SHEET1, payload),
            ],
        )
    }

    #[test]
    fn a_duplicated_slide_repeats_what_the_deck_already_does() {
        let old = rich_deck();
        let (body, r) = rich();
        let own_copy = r.replace(
            "Microsoft_Excel_Worksheet.xlsx",
            "Microsoft_Excel_Worksheet1.xlsx",
        );
        duplicate(&old, &body, &own_copy, PAYLOAD_BYTES).unwrap();
        // Sharing the original payload is a repeat too.
        let (s3, r3) = (slide(&body), rels(&r));
        check(
            &old,
            &[],
            &[(SLIDE3, s3.as_bytes()), (SLIDE3_RELS, r3.as_bytes())],
        )
        .unwrap();
        // One target changed.
        for (from, to, says) in [
            (
                "file:///C:/data/run.exe",
                "file:///C:/data/other.exe",
                "a link to file:///C:/data/other.exe",
            ),
            (
                "mailto:a@example.org",
                "mailto:b@example.org",
                "a link to mailto:b@example.org",
            ),
            (
                "https://img.example/p.png",
                "https://img.example/q.png",
                "a link to https://img.example/q.png (image relationship",
            ),
        ] {
            refused(
                duplicate(&old, &body, &own_copy.replace(from, to), PAYLOAD_BYTES),
                says,
            );
        }
        // A target mode changed is not the same link.
        let internal = own_copy.replacen(
            "Target=\"file:///C:/data/run.exe\" TargetMode=\"External\"",
            "Target=\"file:///C:/data/run.exe\"",
            1,
        );
        refused(
            duplicate(&old, &body, &internal, PAYLOAD_BYTES),
            "a link to file:///C:/data/run.exe",
        );
        // One byte of the payload changed.
        let mut changed = PAYLOAD_BYTES.to_vec();
        changed[10] ^= 1;
        refused(
            duplicate(&old, &body, &own_copy, &changed),
            "an embedded package from ppt/slides/slide3.xml: only a chart may embed its data workbook",
        );
        // The action changed.
        refused(
            duplicate(
                &old,
                &body.replace("ppaction://program", "ppaction://macro?name=x"),
                &own_copy,
                PAYLOAD_BYTES,
            ),
            "the action ppaction://macro?name=x",
        );
        // An OLE object of another type, duplicated with its own payload, and
        // with one byte changed.
        let ole_deck = active_deck();
        let ole_rels = rel("rId9", OLE_REL, "../embeddings/oleObject2.bin", None);
        let (s3, r3) = (slide(&ole()), rels(&ole_rels));
        let copy = |payload: &[u8]| {
            check(
                &ole_deck,
                &[],
                &[
                    (SLIDE3, s3.as_bytes()),
                    (SLIDE3_RELS, r3.as_bytes()),
                    ("ppt/embeddings/oleObject2.bin", payload),
                ],
            )
        };
        copy(b"\xD0\xCF\x11\xE0payload").unwrap();
        refused(
            copy(b"\xD0\xCF\x11\xE0paylOad"),
            "an embedded object or control (oleobject relationship in ppt/slides/_rels/slide3.xml.rels to ppt/embeddings/oleobject2.bin)",
        );
    }

    #[test]
    fn a_repeat_of_what_an_untouched_part_does_passes() {
        let action = shape("<a:hlinkClick r:id=\"\" action=\"ppaction://program\"/>");
        let (s1, s2) = (slide(""), slide(&action));
        let old = zip_of(&[
            ("[Content_Types].xml", b"<Types/>"),
            (SLIDE, s1.as_bytes()),
            (SLIDE2, s2.as_bytes()),
        ]);
        let s1 = slide(&action);
        check(&old, &[(SLIDE, s1.as_bytes())], &[]).unwrap();
        // What the baseline could not read is not in it: stricter.
        let tight = Limits { base: 16, ..LIMITS };
        refused(
            with(
                &old,
                Baseline::Package,
                &[(SLIDE, s1.as_bytes())],
                &[],
                &[],
                tight,
            ),
            "the action ppaction://program",
        );
        let unreadable = zip_of(&[
            ("[Content_Types].xml", b"<Types/>"),
            (SLIDE, slide("").as_bytes()),
            (SLIDE2, format!("<!DOCTYPE x>{s2}").as_bytes()),
        ]);
        refused(
            check(&unreadable, &[(SLIDE, s1.as_bytes())], &[]),
            "the action ppaction://program",
        );
    }

    #[test]
    fn payloads_are_hashed_streaming_and_unhashed_ones_are_never_repeats() {
        let old = rich_deck();
        let (body, r) = rich();
        let own_copy = r.replace(
            "Microsoft_Excel_Worksheet.xlsx",
            "Microsoft_Excel_Worksheet1.xlsx",
        );
        let (s3, r3) = (slide(&body), rels(&own_copy));
        let parts = [
            (SLIDE3, s3.as_bytes()),
            (SLIDE3_RELS, r3.as_bytes()),
            (SHEET1, PAYLOAD_BYTES),
        ];
        // A few bytes at a time hashes the same.
        let chunked = Limits { chunk: 3, ..LIMITS };
        with(&old, Baseline::Package, &[], &parts, &[], chunked).unwrap();
        // Too large to hash, or past the hashing budget: not a repeat.
        for limits in [
            Limits {
                payload: 8,
                ..LIMITS
            },
            Limits { hash: 16, ..LIMITS },
        ] {
            refused(
                with(&old, Baseline::Package, &[], &parts, &[], limits),
                "only a chart may embed its data workbook",
            );
        }
        // A streamed copy is hashed as it streams.
        let mut r = Cursor::new(&old);
        let archive = zip_splice::read_archive(&mut r, old.len() as u64).unwrap();
        let mut stream = Cursor::new(PAYLOAD_BYTES.to_vec());
        let mut added = [
            (SLIDE3, New::Bytes(s3.as_bytes())),
            (SLIDE3_RELS, New::Bytes(r3.as_bytes())),
            (SHEET1, New::Stream(&mut stream)),
        ];
        refuse_added(
            &mut r,
            &archive,
            Baseline::Package,
            &mut [],
            &mut added,
            &[],
        )
        .unwrap();
        assert_eq!(stream.position(), 0, "rewound");
    }

    const CHART: &str = "ppt/charts/chart1.xml";
    const CHART_RELS: &str = "ppt/charts/_rels/chart1.xml.rels";
    const CHART_CT: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";

    fn chart(id: &str) -> String {
        format!(
            "<c:chartSpace xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" \
             xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
             <c:chart><c:plotArea/></c:chart><c:externalData r:id=\"{id}\"><c:autoUpdate val=\"0\"/>\
             </c:externalData></c:chartSpace>"
        )
    }

    /// Content types naming `charts` as chart parts.
    fn types(charts: &[&str]) -> String {
        let overrides: String = charts
            .iter()
            .map(|c| format!("<Override PartName=\"/{c}\" ContentType=\"{CHART_CT}\"/>"))
            .collect();
        format!(
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
             <Default Extension=\"xml\" ContentType=\"application/xml\"/>{overrides}</Types>"
        )
    }

    /// A workbook: `main` as its main part's content type, `more` types,
    /// `sheet` as its sheet, and `extra` parts.
    fn workbook_with(main: &str, more: &str, sheet: &str, extra: &[(&str, &[u8])]) -> Vec<u8> {
        let types = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
             <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
             <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
             <Override PartName=\"/xl/workbook.xml\" ContentType=\"{main}\"/>{more}</Types>"
        );
        let root = rels(&rel(
            "rId1",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
            "xl/workbook.xml",
            None,
        ));
        let book = rels(&rel(
            "rId1",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet",
            "worksheets/sheet1.xml",
            None,
        ));
        let workbook =
            "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
             xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
             <sheets><sheet name=\"Sheet1\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>";
        let sheet = format!(
            "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <sheetData><row r=\"1\"><c r=\"A1\">{sheet}</c></row></sheetData></worksheet>"
        );
        let mut parts: Vec<(&str, &[u8])> = vec![
            ("[Content_Types].xml", types.as_bytes()),
            ("_rels/.rels", root.as_bytes()),
            ("xl/workbook.xml", workbook.as_bytes()),
            ("xl/_rels/workbook.xml.rels", book.as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        ];
        parts.extend_from_slice(extra);
        zip_of(&parts)
    }

    fn workbook() -> Vec<u8> {
        workbook_with(SHEET_MAIN, "", "<f>SUM(B1:B2)</f><v>3</v>", &[])
    }

    /// A new chart on `old` with its data workbook `bytes`.
    fn with_chart(old: &[u8], chart_xml: &str, bytes: &[u8], limits: Limits) -> Result<(), String> {
        let (t, r) = (
            types(&[CHART]),
            rels(&rel(
                "rId1",
                PACKAGE_REL,
                "../embeddings/Microsoft_Excel_Worksheet.xlsx",
                None,
            )),
        );
        with(
            old,
            Baseline::Package,
            &[("[Content_Types].xml", t.as_bytes())],
            &[
                (CHART, chart_xml.as_bytes()),
                (CHART_RELS, r.as_bytes()),
                (SHEET, bytes),
            ],
            &[],
            limits,
        )
    }

    #[test]
    fn a_chart_may_bring_its_own_macro_free_workbook() {
        let old = plain();
        with_chart(&old, &chart("rId1"), &workbook(), LIMITS).unwrap();
        // From an output template too, where everything else counts.
        let template = zip_of(&[
            ("[Content_Types].xml", types(&[CHART]).as_bytes()),
            (CHART, chart("rId1").as_bytes()),
            (
                CHART_RELS,
                rels(&rel(
                    "rId1",
                    PACKAGE_REL,
                    "../embeddings/Microsoft_Excel_Worksheet.xlsx",
                    None,
                ))
                .as_bytes(),
            ),
            (SHEET, &workbook()),
        ]);
        with(&template, Baseline::Empty, &[], &[], &[], LIMITS).unwrap();
        // Duplicated with its own copy (a repeat), and a second chart with a
        // workbook of its own (judged afresh).
        let t2 = types(&[CHART, "ppt/charts/chart2.xml"]);
        let r2 = rels(&rel(
            "rId1",
            PACKAGE_REL,
            "../embeddings/Microsoft_Excel_Worksheet1.xlsx",
            None,
        ));
        let other = workbook_with(SHEET_MAIN, "", "<v>7</v>", &[]);
        for payload in [workbook(), other] {
            with(
                &template,
                Baseline::Package,
                &[("[Content_Types].xml", t2.as_bytes())],
                &[
                    ("ppt/charts/chart2.xml", chart("rId1").as_bytes()),
                    ("ppt/charts/_rels/chart2.xml.rels", r2.as_bytes()),
                    (SHEET1, &payload),
                ],
                &[],
                LIMITS,
            )
            .unwrap();
        }
    }

    #[test]
    fn a_workbook_that_is_not_plain_or_not_a_chart_s_is_refused() {
        let old = plain();
        let macro_main = "application/vnd.ms-excel.sheet.macroEnabled.main+xml";
        let vba_type = "<Override PartName=\"/xl/stuff.bin\" ContentType=\"application/vnd.ms-office.vbaProject\"/>";
        let cases: Vec<(Vec<u8>, &str)> = vec![
            // An .xlsm under an .xlsx name.
            (workbook_with(macro_main, "", "", &[]), "holds a macro project"),
            (workbook_with(SHEET_MAIN, "", "", &[("xl/vbaProject.bin", b"x")]), "holds a macro project"),
            (workbook_with(SHEET_MAIN, "", "", &[("XL/MyVBAPROJECT2.BIN", b"x")]), "holds a macro project"),
            (workbook_with(SHEET_MAIN, vba_type, "", &[("xl/stuff.bin", b"x")]), "holds a macro project"),
            (
                workbook_with(
                    SHEET_MAIN,
                    "<Override PartName=\"/xl/macrosheets/sheet2.xml\" ContentType=\"application/vnd.ms-excel.macrosheet+xml\"/>",
                    "",
                    &[],
                ),
                "holds a macro or dialog sheet",
            ),
            (workbook_with("application/vnd.ms-excel.sheet.binary.macroEnabled.main", "", "", &[]), "holds a macro project"),
            (workbook_with("application/xml", "", "", &[]), "name no spreadsheet main part"),
            // Its own external link, by relationship.
            (
                workbook_with(
                    SHEET_MAIN,
                    "",
                    "",
                    &[(
                        "xl/externalLinks/_rels/externalLink1.xml.rels",
                        rels(&rel("rId1", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/externalLinkPath", "file:///C:/other.xlsx", Some("External"))).as_bytes(),
                    )],
                ),
                "links to another file",
            ),
            (
                workbook_with(
                    SHEET_MAIN,
                    "<Override PartName=\"/xl/externalLinks/externalLink1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.externalLink+xml\"/>",
                    "",
                    &[],
                ),
                "links to another file",
            ),
            // DDE: a link part, and a formula.
            (
                workbook_with(
                    SHEET_MAIN,
                    "",
                    "",
                    &[("xl/externalLinks/externalLink1.xml", b"<externalLink><ddeLink ddeService=\"cmd\" ddeTopic=\"/c calc\"/></externalLink>")],
                ),
                "holds a DDE link",
            ),
            (workbook_with(SHEET_MAIN, "", "<f>cmd|'/c calc'!A0</f>", &[]), "holds a DDE link"),
            // An embedded object of its own.
            (
                workbook_with(
                    SHEET_MAIN,
                    "",
                    "",
                    &[
                        (
                            "xl/worksheets/_rels/sheet1.xml.rels",
                            rels(&rel("rId1", OLE_REL, "../embeddings/oleObject1.bin", None)).as_bytes(),
                        ),
                        ("xl/embeddings/oleObject1.bin", b"\xD0\xCF\x11\xE0"),
                    ],
                ),
                "holds an embedded object or control",
            ),
            (
                workbook_with(
                    SHEET_MAIN,
                    "<Override PartName=\"/xl/connections.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.connections+xml\"/>",
                    "",
                    &[],
                ),
                "fetches data from a connection or a web query",
            ),
            (
                workbook_with(
                    SHEET_MAIN,
                    "",
                    "",
                    &[("xl/x.xml", b"<connections><connection id=\"1\"><webPr url=\"https://x.example/\"/></connection></connections>")],
                ),
                "fetches data from a connection or a web query",
            ),
            (b"not a zip at all".to_vec(), "is not a workbook that can be read"),
            (workbook_with(SHEET_MAIN, "", "", &[("xl/x.xml", b"<x><!DOCTYPE y></x>")]), "can't be checked"),
        ];
        for (bytes, says) in &cases {
            let err = with_chart(&old, &chart("rId1"), bytes, LIMITS).unwrap_err();
            assert!(
                err.contains(&format!("the workbook embedded for chart {CHART} "))
                    && err.contains(says),
                "{says}: {err}"
            );
        }
        // Over its caps.
        let wb = workbook();
        for (limits, says) in [
            (
                Limits {
                    workbook: 64,
                    ..LIMITS
                },
                "is over the",
            ),
            (
                Limits {
                    workbook_parts: 3,
                    ..LIMITS
                },
                "is not a workbook that can be read",
            ),
            (
                Limits {
                    workbook_inflated: 64,
                    ..LIMITS
                },
                "may inflate to",
            ),
            (
                Limits {
                    workbook_xml: 64,
                    ..LIMITS
                },
                "of XML a chart's workbook may",
            ),
        ] {
            let err = with_chart(&old, &chart("rId1"), &wb, limits).unwrap_err();
            assert!(err.contains(says), "{says}: {err}");
        }
        // A chart that does not use it as its data.
        refused(
            with_chart(&old, &chart("rId7"), &wb, LIMITS),
            "does not use as its data",
        );
        // A part named like a chart that the content types don't call one.
        let (r, s) = (
            rels(&rel(
                "rId1",
                PACKAGE_REL,
                "../embeddings/Microsoft_Excel_Worksheet.xlsx",
                None,
            )),
            chart("rId1"),
        );
        refused(
            check(&old, &[], &[(CHART, s.as_bytes()), (CHART_RELS, r.as_bytes()), (SHEET, &wb)]),
            "an embedded package from ppt/charts/chart1.xml: only a chart may embed its data workbook",
        );
        // An embedded package from a slide, even a clean workbook.
        let r1 = rels(&rel(
            "rId5",
            PACKAGE_REL,
            "../embeddings/Microsoft_Excel_Worksheet.xlsx",
            None,
        ));
        refused(
            check(&old, &[(SLIDE_RELS, r1.as_bytes())], &[(SHEET, &wb)]),
            "an embedded package from ppt/slides/slide1.xml: only a chart may embed its data workbook",
        );
    }
}
