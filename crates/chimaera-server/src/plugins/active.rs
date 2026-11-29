//! Active content a `package-write` may not add (API 0.6): embedded (OLE)
//! objects and controls, external relationships other than web links,
//! run-program, macro and file actions, and DDE fields. Content the file
//! already had may stay; an edit that keeps it, moves it between parts or
//! removes it is written. `package.rs` calls [`refuse_added`] after the
//! edit's parts are opened and before the temp file is made, so a refusal
//! leaves nothing behind and never touches the target.
//!
//! **How it counts.** Every part the write touches is scanned twice: the old
//! version (replaced or removed) and the new one (replaced or added). Each
//! scan yields a multiset of keys; the write is refused when any key occurs
//! more often in the new versions than in the old ones. Untouched parts are
//! byte-identical in the output, so they cancel. A template from the
//! plugin's own output folder ([`Baseline::Empty`]) has no baseline: every
//! part of it counts as new. A `source` in the workspace is the baseline for
//! a write made from it, as the target is for an edit in place.
//!
//! | Kind | What counts (key) | Allowed |
//! |---|---|---|
//! | Embedded object or control | A relationship in a `.rels` part whose `Type` ends in `oleObject`, `package`, `control` or `activeXControlBinary` (key: type and resolved target); an element named `oleObj`, `control` or `OLEObject` (key: its name) | Kept, moved, removed |
//! | Embedded object's contents | An added or replaced part that an internal OLE relationship of the new package targets, whose bytes differ from the old part of that name (or that had none) | The same bytes written back |
//! | External relationship | `TargetMode` other than `Internal` (trimmed, any case), or a `Target` with a URI scheme or starting with `//` or `\` (key: type and target) | A `hyperlink` relationship to `http://` or `https://` |
//! | Web address used as a source | A reference to an external http(s) `hyperlink` relationship from any element other than `hlinkClick`, `hlinkHover` or `hlinkMouseOver`: any attribute of the relationship's source part whose value is its `Id` (key: the target) | References from those three; an `Id` nothing refers to |
//! | Action | Any attribute named `action` (`hlinkClick`, `hlinkHover`, `hlinkMouseOver`, …) not in the allowlist (key: the value, trimmed, lower case); an animation `cmd` of type `verb`, which opens an embedded object | Empty, or `ppaction://` with the verb `hlinksldjump`, `hlinkshowjump`, `customshow`, `noaction` or `media` |
//! | DDE field | A `fldSimple` `instr`, or the `instrText` runs of a field joined between its `fldChar` begin and separate (or end), whose first word is `DDE` or `DDEAUTO` (key: the instruction) | None |
//!
//! `mailto:`, `file:`, `javascript:`, UNC and drive paths are external
//! relationships like any other non-web scheme: refused when new. The
//! actions `ppaction://hlinkfile` (open a file) and `ppaction://hlinkpres`
//! (open another presentation) are counted too, whatever their relationship
//! says: a relative "internal" target can name a file beside the deck.
//!
//! **Web addresses used as sources.** An http(s) `hyperlink` relationship is
//! meant for a click. Whether PowerPoint checks a relationship's type before
//! it fetches a picture (`a:blip r:link`), media (`a:videoFile`,
//! `p14:media`) or data (`c:externalData`) through its `Id` was not
//! measured, so a web hyperlink is allowed only where every reference to its
//! `Id` in its source part (the part its `.rels` belongs to) is on a link
//! element. Each other reference is counted, in the old and new versions of
//! every source part that the write touches or whose `.rels` it touches, so
//! a relationship added by one write and referenced by a later one is
//! counted at the later write. A new source part version that can't be
//! scanned counts every web hyperlink of its `.rels` as used. `Id`s are
//! compared trimmed and in lower case, against every attribute, which counts
//! more than Office would act on.
//!
//! **How it reads.** Parsed and decoded XML only, never a byte or substring
//! scan: UTF-8 (with or without a BOM) and UTF-16 LE and BE (by BOM, or by
//! the NUL of an ASCII first character) are decoded; a declared encoding
//! that does not match the bytes, any other encoding, XML other than 1.0, a
//! NUL, a DOCTYPE, an undeclared entity or malformed XML makes a part
//! unscannable. Attribute values are read entity-decoded and normalized as
//! XML 1.0 says (`&#112;paction://program` is `ppaction://program`).
//! Elements and attributes are matched by local name, ASCII-case-
//! insensitively, whatever their prefix or namespace, and every branch of
//! `mc:AlternateContent` is walked. Part names and relationship targets are
//! percent-decoded (`\` read as `/`, `..` resolved, targets from the `.rels`
//! part's source folder) and compared in lower case, so `slide1.xml.%72els`
//! is a `.rels` part. A part is scanned when its decoded name ends in
//! `.xml`, `.rels` or `.vml`, or when its first bytes look like XML (a BOM,
//! or `<` after whitespace and NULs), since Office reads a part by its
//! declared content type, not its name.
//!
//! **Errs toward refusing.** A new part that can't be scanned is refused; an
//! old one contributes nothing (so it can only make the check stricter). An
//! untouched `.rels` part that can't be scanned refuses any write that adds
//! or replaces a part, since a payload under it could not be judged.
//! Matching by local name in any namespace, counting both branches, and
//! counting unknown actions all count more than Office would act on.
//!
//! **Bounded.** At most `PART_SCAN_MAX` bytes per scanned part and
//! `ELEMENTS_MAX` elements in it, `SCAN_TOTAL_MAX` bytes read in all for one
//! write (old and new versions, the untouched `.rels` parts, source parts
//! read for web references, payload comparisons). The scan runs inside the
//! write's blocking work, one part at a time. A key holds a value's sha256
//! (what keys are compared on, so two values never share one) and its first
//! `CLIPPED` characters (what a refusal shows), never the whole value; a
//! scan and a tally hold at most `KEYS_MAX` distinct keys each (a new part
//! or write past that is refused; an old one past it keeps what it had,
//! which only makes the check stricter). So the keys alive at once (two
//! tallies and one scan) stay under about 14 MiB even of 4-byte
//! characters, beside one part and its decoded copy.
//!
//! **What this does not catch.** It refuses the known ways to add active
//! content; it is not a proof that a deck is inert.
//!
//! - Kinds not listed above: Office add-ins (`webextension` parts, which load
//!   web content from a store id), relationship types or elements Office
//!   adds later, fields other than `DDE` / `DDEAUTO` (`INCLUDETEXT`,
//!   `INCLUDEPICTURE`, `LINK`), and a DDE field name built from a nested
//!   field's result.
//! - Changes inside active content the file already had: a kept object's
//!   `progId` or verb, a kept action moved to another shape, the bytes inside
//!   an embedded package the write does not replace.
//! - Relative to the file a write starts from: a workspace `source` is the
//!   baseline for a write made from it, so a plugin that may read files can
//!   carry active content from one deck in the workspace into a new file.
//!   "Can't add" means beyond what that file already had.
//! - Parts that do not look like XML are not read: pictures, media and fonts
//!   added as ordinary parts (a file crafted to exploit a parser), and what
//!   `[Content_Types].xml` declares a part to be (beyond the macro and Strict
//!   checks in `package.rs`).
//! - Allowed links still go somewhere: an http or https hyperlink can point
//!   anywhere, and a slide jump, a custom show or media playback stays
//!   allowed. Office follows a hyperlink only on a click. A web hyperlink in
//!   the root relationships (`_rels/.rels`, which has no source part) is not
//!   judged as a source.
//! - Office still asks before it runs or fetches any of the kinds above that
//!   a file already had.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom};

use crate::fs::zip_splice::{self, Archive};

/// Bytes of one part read to be scanned. A real slide is well under 1 MiB.
pub(super) const PART_SCAN_MAX: usize = 16 << 20;
/// Bytes read for scanning in one write, every part together.
pub(super) const SCAN_TOTAL_MAX: usize = 64 << 20;
/// Elements one scanned part may hold.
pub(super) const ELEMENTS_MAX: usize = 262_144;
/// Distinct keys one scan, and one side of a write, may hold: a real deck
/// has a handful of links, actions and objects that count.
pub(super) const KEYS_MAX: usize = 4096;
/// Bytes looked at to tell whether a part is XML.
const SNIFF: usize = 4096;
/// Added items named in a refusal.
const ITEMS_NAMED: usize = 3;
/// A value shown in a refusal, in characters.
const SHOWN_MAX: usize = 80;
/// A value kept beside its hash, in characters.
const CLIPPED: usize = 120;

#[derive(Debug, Clone, Copy)]
struct Limits {
    part: usize,
    total: usize,
    elements: usize,
    keys: usize,
}

const LIMITS: Limits = Limits {
    part: PART_SCAN_MAX,
    total: SCAN_TOTAL_MAX,
    elements: ELEMENTS_MAX,
    keys: KEYS_MAX,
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

fn digest(text: &str) -> Digest {
    use sha2::Digest as _;
    sha2::Sha256::digest(text.as_bytes()).into()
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
            hash: digest(text),
            clip: text.chars().take(CLIPPED).collect::<String>().into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    OleRelationship { ty: Val, target: Val },
    OleElement(&'static str),
    OlePayload(Val),
    External { ty: Val, target: Val },
    WebSource(Val),
    Action(Val),
    Verb(Val),
    Dde(Val),
}

/// One part's keys; the parts its internal OLE relationships target; its
/// external web hyperlinks (by `Id`); and which watched `Id`s it references
/// from elements other than links. Each holds at most `cap` entries.
#[derive(Debug, Default)]
struct Scan {
    counts: BTreeMap<Key, u32>,
    ole_targets: BTreeSet<Digest>,
    web_links: BTreeMap<Digest, Val>,
    hits: BTreeSet<Digest>,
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
        if let Some(n) = self.counts.get_mut(&key) {
            *n += 1;
        } else if self.counts.len() < self.cap {
            self.counts.insert(key, 1);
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

/// Keys over several parts, each with the first part it was seen in.
#[derive(Debug, Default)]
struct Tally {
    counts: BTreeMap<Key, (u32, usize)>,
    parts: Vec<String>,
    ole_targets: BTreeSet<Digest>,
    cap: usize,
    full: bool,
}

impl Tally {
    fn new(cap: usize) -> Tally {
        Tally {
            cap,
            ..Tally::default()
        }
    }

    fn part(&mut self, part: &str) -> usize {
        if self.parts.last().map(String::as_str) != Some(part) {
            self.parts.push(part.to_string());
        }
        self.parts.len() - 1
    }

    fn bump(&mut self, key: Key, n: u32, at: usize) {
        if let Some(entry) = self.counts.get_mut(&key) {
            entry.0 += n;
        } else if self.counts.len() < self.cap {
            self.counts.insert(key, (n, at));
        } else {
            self.full = true;
        }
    }

    fn merge(&mut self, part: &str, scan: Scan) {
        if !scan.counts.is_empty() {
            let at = self.part(part);
            for (key, n) in scan.counts {
                self.bump(key, n, at);
            }
        }
        for target in scan.ole_targets {
            if self.ole_targets.len() < self.cap {
                self.ole_targets.insert(target);
            } else {
                self.full = true;
            }
        }
    }

    fn add(&mut self, part: &str, key: Key) {
        let at = self.part(part);
        self.bump(key, 1, at);
    }
}

/// Refused in words when the package `archive` (read through `source`),
/// edited by `replaced`, `added` and `removed`, holds active content beyond
/// what `baseline` had. Streams are rewound to their start on every path.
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

/// Which package a part version is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Old,
    New,
}

/// A part's version as a pair pass reads it: `Ok(None)` when it is not
/// there or does not look like XML; an empty error is the budget spent.
type Version = Result<Option<Vec<u8>>, String>;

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
    let mut budget = Budget(limits.total);
    let names: Vec<String> = archive
        .parts()
        .map(|p| String::from_utf8_lossy(p.name).into_owned())
        .collect();
    let sizes: Vec<u64> = archive.parts().map(|p| u64::from(p.size)).collect();
    let touched: BTreeSet<usize> = replaced
        .iter()
        .map(|(n, _)| *n)
        .chain(removed.iter().map(String::as_str))
        .filter_map(|n| archive.find(n.as_bytes()))
        .collect();
    let read_old = |source: &mut R, index: usize, budget: &mut Budget| {
        old_part(
            source,
            archive,
            index,
            &names[index],
            sizes[index],
            limits,
            budget,
        )
    };

    let mut old = Tally::new(limits.keys);
    let mut new = Tally::new(limits.keys);
    match baseline {
        Baseline::Package => {
            for &index in &touched {
                // An old version that can't be read or scanned adds nothing
                // to the baseline: the check only gets stricter.
                if let Ok(Some(bytes)) = read_old(source, index, &mut budget) {
                    if let Ok(scan) = scan(&names[index], &bytes, limits, &BTreeSet::new()) {
                        old.merge(&names[index], scan);
                    }
                }
            }
        }
        Baseline::Empty => {
            for index in (0..names.len()).filter(|i| !touched.contains(i)) {
                let bytes = match read_old(source, index, &mut budget) {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => continue,
                    Err(why) if why.is_empty() => return Err(too_much(limits)),
                    Err(why) => return Err(cant(&names[index], &why)),
                };
                let scan = scan(&names[index], &bytes, limits, &BTreeSet::new())
                    .map_err(|why| cant(&names[index], &why))?;
                new.merge(&names[index], scan);
            }
        }
    }

    for (name, content) in replaced.iter_mut().chain(added.iter_mut()) {
        let (head, _) = take(content, SNIFF)?;
        if !(named_xml(name) || looks_xml(&head)) {
            continue;
        }
        let (bytes, more) = take(content, limits.part)?;
        if more {
            let why = format!("over {} MiB, too large to check", limits.part >> 20);
            return Err(cant(name, &why));
        }
        if !budget.take(bytes.len()) {
            return Err(too_much(limits));
        }
        let scan = scan(name, &bytes, limits, &BTreeSet::new()).map_err(|why| cant(name, &why))?;
        new.merge(name, scan);
    }

    // A payload swapped under an OLE relationship the file already had: the
    // relationship is unchanged, so only the bytes tell. With no baseline,
    // every OLE relationship is new already.
    if baseline == Baseline::Package && !(replaced.is_empty() && added.is_empty()) {
        let mut targets = new.ole_targets.clone();
        for index in (0..names.len()).filter(|i| !touched.contains(i) && is_rels(&names[*i])) {
            let bytes = match read_old(source, index, &mut budget) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => continue,
                Err(why) if why.is_empty() => return Err(too_much(limits)),
                Err(why) => return Err(cant(&names[index], &why)),
            };
            let scan = scan(&names[index], &bytes, limits, &BTreeSet::new())
                .map_err(|why| cant(&names[index], &why))?;
            targets.extend(scan.ole_targets);
        }
        for (name, content) in replaced.iter_mut().chain(added.iter_mut()) {
            if !targets.contains(&digest(&part_key(name))) {
                continue;
            }
            let same = match archive.find(name.as_bytes()) {
                Some(index) => same_bytes(
                    source,
                    archive,
                    index,
                    sizes[index],
                    content,
                    limits,
                    &mut budget,
                )?,
                None => false,
            };
            if !same {
                new.add(name, Key::OlePayload(Val::of(name)));
            }
        }
    }

    // Web hyperlinks referenced from elements other than links: for every
    // source part the write touches, or whose `.rels` it touches (every one,
    // with no baseline), the old pair and the new pair.
    let old_keys: BTreeMap<String, usize> =
        names
            .iter()
            .enumerate()
            .fold(BTreeMap::new(), |mut keys, (i, name)| {
                keys.entry(part_key(name)).or_insert(i);
                keys
            });
    let edited: BTreeMap<String, usize> = replaced
        .iter()
        .chain(added.iter())
        .enumerate()
        .map(|(i, (name, _))| (part_key(name), i))
        .collect();
    let gone: BTreeSet<String> = removed.iter().map(|n| part_key(n)).collect();
    let mut sources = BTreeSet::new();
    let mut note = |key: &str| {
        if is_rels_key(key) {
            sources.extend(source_of(key));
        } else {
            sources.insert(key.to_string());
        }
    };
    match baseline {
        Baseline::Package => edited.keys().chain(&gone).for_each(|k| note(k)),
        Baseline::Empty => old_keys
            .keys()
            .chain(edited.keys())
            .filter(|k| is_rels_key(k))
            .for_each(|k| note(k)),
    }
    let sides: &[Side] = match baseline {
        Baseline::Package => &[Side::Old, Side::New],
        Baseline::Empty => &[Side::New],
    };
    for part in &sources {
        let rels = rels_of(part);
        for &side in sides {
            let mut version = |key: &str| -> Version {
                if side == Side::New {
                    if let Some(&i) = edited.get(key) {
                        let content = if i < replaced.len() {
                            &mut replaced[i].1
                        } else {
                            &mut added[i - replaced.len()].1
                        };
                        let (head, _) = take(content, SNIFF)?;
                        if !(named_xml(key) || looks_xml(&head)) {
                            return Ok(None);
                        }
                        let (bytes, more) = take(content, limits.part)?;
                        if more {
                            return Err("too large to check".into());
                        }
                        if !budget.take(bytes.len()) {
                            return Err(String::new());
                        }
                        return Ok(Some(bytes.into_owned()));
                    }
                    if gone.contains(key) {
                        return Ok(None);
                    }
                }
                match old_keys.get(key) {
                    Some(&index) => read_old(source, index, &mut budget),
                    None => Ok(None),
                }
            };
            let links = match version(&rels) {
                Ok(Some(bytes)) => match scan(&rels, &bytes, limits, &BTreeSet::new()) {
                    Ok(scan) => scan.web_links,
                    // Judged as a part of its own above, or refused for any
                    // write that adds a part.
                    Err(_) => continue,
                },
                Ok(None) => continue,
                Err(why) if why.is_empty() => return Err(too_much(limits)),
                Err(_) => continue,
            };
            if links.is_empty() {
                continue;
            }
            let ids: BTreeSet<Digest> = links.keys().copied().collect();
            let hits = match version(part) {
                Ok(Some(bytes)) => scan(part, &bytes, limits, &ids).map(|s| s.hits),
                Ok(None) => Ok(BTreeSet::new()),
                Err(why) if why.is_empty() => return Err(too_much(limits)),
                Err(why) => Err(why),
            };
            let tally = if side == Side::Old {
                &mut old
            } else {
                &mut new
            };
            match hits {
                Ok(hits) => {
                    for id in hits {
                        tally.add(part, Key::WebSource(links[&id].clone()));
                    }
                }
                // A source that can't be read could use any of them.
                Err(_) if side == Side::New => {
                    for target in links.values() {
                        tally.add(part, Key::WebSource(target.clone()));
                    }
                }
                Err(_) => {}
            }
        }
    }

    if new.full {
        return Err(format!("{}; nothing was written", too_many(limits)));
    }
    let more: Vec<(&Key, u32, usize)> = new
        .counts
        .iter()
        .filter_map(|(key, (n, at))| {
            let had = old.counts.get(key).map_or(0, |(n, _)| *n);
            (*n > had).then_some((key, n - had, *at))
        })
        .collect();
    if more.is_empty() {
        return Ok(());
    }
    let mut items: Vec<String> = more
        .iter()
        .take(ITEMS_NAMED)
        .map(|(key, n, at)| describe(key, &new.parts[*at], *n))
        .collect();
    if more.len() > ITEMS_NAMED {
        items.push(format!("{} more", more.len() - ITEMS_NAMED));
    }
    Err(format!(
        "the write adds active content Office could run or open: {}. A write may change any \
         text, picture, layout or slide and add web links (http and https) and links between \
         slides; it may not add macros, embedded (OLE) objects or controls, links to files, \
         other presentations or other programs, web addresses used as a picture, media or \
         data source, run-program or macro actions, or DDE fields (active content the file \
         already had may stay); nothing was written",
        items.join("; ")
    ))
}

/// One key in words, with where it was found and how many more there are.
fn describe(key: &Key, at: &str, n: u32) -> String {
    let at = shown(at);
    let text = match key {
        Key::OleRelationship { ty, target } => format!(
            "an embedded object or control ({} relationship in {at} to {})",
            shown(last_segment(&ty.clip)),
            shown(&target.clip)
        ),
        Key::OleElement(name) => {
            format!("an embedded object or control (a {name} element in {at})")
        }
        Key::OlePayload(part) => {
            format!("new contents for the embedded object {}", shown(&part.clip))
        }
        Key::External { ty, target } => format!(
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
    };
    if n > 1 {
        format!("{text}, {n} more than before")
    } else {
        text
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

/// An old part's bytes when it looks like XML (None when it does not). An
/// error says why it can't be scanned; an empty error is the write's budget
/// spent.
fn old_part<R: Read + Seek>(
    source: &mut R,
    archive: &Archive,
    index: usize,
    name: &str,
    size: u64,
    limits: Limits,
    budget: &mut Budget,
) -> Result<Option<Vec<u8>>, String> {
    if !named_xml(name) {
        let (head, _) =
            zip_splice::read_part(source, archive, index, 0, SNIFF).map_err(|e| e.to_string())?;
        if !looks_xml(&head) {
            return Ok(None);
        }
    }
    if size > limits.part as u64 {
        return Err(format!(
            "over {} MiB, too large to check",
            limits.part >> 20
        ));
    }
    if !budget.take(size as usize) {
        return Err(String::new());
    }
    let (bytes, _) =
        zip_splice::read_part(source, archive, index, 0, limits.part).map_err(|e| e.to_string())?;
    Ok(Some(bytes))
}

/// Whether a new part holds exactly the old part's bytes. Anything too
/// large to compare within the limits counts as different.
fn same_bytes<R: Read + Seek>(
    source: &mut R,
    archive: &Archive,
    index: usize,
    size: u64,
    content: &mut New<'_>,
    limits: Limits,
    budget: &mut Budget,
) -> Result<bool, String> {
    if size > limits.part as u64 {
        return Ok(false);
    }
    let (bytes, more) = take(content, limits.part)?;
    if more || bytes.len() as u64 != size || !budget.take(2 * bytes.len()) {
        return Ok(false);
    }
    match zip_splice::read_part(source, archive, index, 0, limits.part) {
        Ok((old, _)) => Ok(old == *bytes),
        Err(_) => Ok(false),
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

/// The keys of one part (`part` names it; `.rels` parts are read for
/// relationships too), and which of the `watch`ed relationship `Id`s (hashes
/// of their trimmed, lower-case values) it references from elements other
/// than links.
fn scan(
    part: &str,
    bytes: &[u8],
    limits: Limits,
    watch: &BTreeSet<Digest>,
) -> Result<Scan, String> {
    use quick_xml::events::Event;
    let (text, encoding) = decode(bytes)?;
    let rels = is_rels(part);
    let mut reader = quick_xml::Reader::from_str(&text);
    let mut out = Scan::new(limits.keys);
    let mut fields = Fields::default();
    let (mut depth, mut elements, mut in_instr) = (0usize, 0usize, 0usize);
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
                if in_instr > 0 {
                    fields.text(&resolved);
                }
            }
            Event::Text(t) => {
                if in_instr > 0 {
                    fields.text(&t.xml10_content().map_err(|e| bad(&e))?);
                }
            }
            Event::CData(c) => {
                if in_instr > 0 {
                    fields.text(&c.decode().map_err(|e| bad(&e))?);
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
                if !watch.is_empty() && !LINK_ELEMENTS.contains(&local.as_str()) {
                    for (_, value) in &attrs {
                        let id = digest(&value.trim().to_ascii_lowercase());
                        if watch.contains(&id) {
                            out.hits.insert(id);
                        }
                    }
                }
                element(&local, &attrs, part, rels, &mut out, &mut fields);
                if start {
                    depth += 1;
                    if is_instr(&local) {
                        in_instr += 1;
                    }
                }
            }
            Event::End(e) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| bad(&"an end tag with no start"))?;
                if is_instr(&lower(e.local_name().as_ref())) {
                    in_instr = in_instr.saturating_sub(1);
                    if in_instr == 0 {
                        fields.instr_ended(&mut out);
                    }
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(bad(&"an element is not closed"));
    }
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
        out.add(Key::OleElement(*name));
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
    for ty in types {
        let ty = ty.to_ascii_lowercase();
        let ole = OLE_TYPES.iter().any(|s| ty.ends_with(s));
        for target in targets {
            let external = external_mode || looks_external(target);
            if ole {
                let target = if external {
                    target.to_string()
                } else {
                    let resolved = resolve(part, target);
                    if out.room(out.ole_targets.len()) {
                        out.ole_targets.insert(digest(&resolved));
                    }
                    resolved
                };
                out.add(Key::OleRelationship {
                    ty: Val::of(&ty),
                    target: Val::of(&target),
                });
            }
            if !external {
                continue;
            }
            if ty == HYPERLINK && is_web(target) {
                for id in ids {
                    if out.room(out.web_links.len()) {
                        out.web_links
                            .insert(digest(&id.to_ascii_lowercase()), Val::of(target));
                    }
                }
            } else {
                out.add(Key::External {
                    ty: Val::of(&ty),
                    target: Val::of(target),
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
        // The element alone, or the relationship alone, is refused too.
        refused(check(&old, &[(SLIDE, s1.as_bytes())], &[]), "oleobj");
        refused(
            check(&old, &[(SLIDE_RELS, r1.as_bytes())], &[]),
            "oleobject relationship",
        );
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
            check(&old, &[(SLIDE_RELS, ax.as_bytes())], &[]),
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
        // Duplicated: one more than the file had.
        let err = check(&old, &[(SLIDE2, moved.as_bytes())], &[]).unwrap_err();
        assert!(err.contains("the action ppaction://program"), "{err}");
    }

    #[test]
    fn a_payload_swapped_under_an_existing_relationship_is_refused() {
        let old = active_deck();
        refused(
            check(&old, &[(PAYLOAD, b"\xD0\xCF\x11\xE0other!!")], &[]),
            "new contents for the embedded object ppt/embeddings/oleObject1.bin",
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
        assert!(
            err.contains("new contents for the embedded object"),
            "{err}"
        );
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
            "new contents for the embedded object",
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
        assert!(err.contains("new contents"), "{err}");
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
}
