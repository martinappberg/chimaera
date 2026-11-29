//! The plugins' share of the MCP `initialize` instructions: which of an
//! active plugin's guidance an agent really reads, and what an author is
//! told about it (`chimaera plugin caps`, `GET /plugins/{id}/guidance`).
//!
//! What agents read, measured on 2026-11-28: Claude Code 2.1.331 keeps the
//! first 4096 characters of a server's instructions and drops the rest
//! (`… [truncated]`); Codex 0.164.0 shows the instructions only as a prefix
//! of each chimaera tool's description and usually prints the first 160
//! characters of that. So guidance that is not at the front does not exist
//! for Claude, and for Codex only the opening does.
//!
//! The rule (`compose`):
//!
//! - Plugins' paragraphs lead the instructions, in catalog order, inside a
//!   budget of their own (`LEAD_MAX`). Chimaera's plan paragraph follows
//!   the lead and no longer counts against it: sharing one budget left a
//!   chat about 1000 bytes for every plugin together, and a longer
//!   paragraph went behind chimaera's text, past what Claude Code keeps.
//! - The budget is split evenly between the active plugins that have a
//!   paragraph; what a short paragraph leaves of its share goes to the
//!   longer ones (`shares`). One plugin alone may use all of it.
//! - A paragraph over its share is cut at a sentence end and says so in
//!   place, naming the plugin's guide tool (a tool called `guide` or
//!   `…_guide`); the rest follows chimaera's own text, where an agent that
//!   reads everything still finds it. Nothing is dropped without a mark.
//! - With two or more plugins on, one host-written line names them all
//!   first (`roster`, at most `ROSTER_MAX` on top of the budget): it is
//!   what Codex shows of the lead, and a plugin whose share is too small
//!   for any of its own words is still named there.

use serde_json::{json, Value};

/// What all active plugins' paragraphs may lead with, separators and cut
/// marks included.
pub(crate) const LEAD_MAX: usize = 2048;
/// The line naming every active plugin, on top of `LEAD_MAX`.
pub(crate) const ROSTER_MAX: usize = 256;
/// What Claude Code keeps of a server's instructions (characters).
pub(crate) const CLAUDE_WINDOW: usize = 4096;
/// What Codex usually prints of a tool description, which begins with the
/// server's instructions (characters).
pub(crate) const CODEX_OPENING: usize = 160;
/// A cut keeps at least this much of a paragraph, or none of it (the lead
/// then carries one line pointing to the guide tool).
const KEEP_MIN: usize = 64;
/// A plugin's name in host-written text.
const NAME_MAX: usize = 48;
const SEPARATOR: &str = "\n\n";

/// One active plugin, as the instructions see it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Guidance {
    pub(crate) name: String,
    /// The tool that returns the plugin's whole guidance, if it offers one.
    pub(crate) guide: Option<String>,
    /// Its first offered tool (the roster names it when there is no guide).
    pub(crate) tool: Option<String>,
    /// Its instruction paragraph, trimmed; empty when it has none.
    pub(crate) paragraph: String,
}

impl Guidance {
    pub(crate) fn new(name: &str, tools: &[String], paragraph: Option<&str>) -> Self {
        // The name goes into host-written text (the roster, a cut mark),
        // where brackets and commas are the host's own punctuation: a name
        // may not look like a second entry or close a mark.
        let name: String = name
            .chars()
            .filter(|c| !matches!(c, '(' | ')' | '[' | ']' | ','))
            .collect();
        Guidance {
            name: super::runtime::clip(name.trim(), NAME_MAX),
            guide: guide_tool(tools),
            tool: tools.first().cloned(),
            paragraph: paragraph.unwrap_or("").trim().to_string(),
        }
    }
}

/// The tool an agent calls for a plugin's whole guidance: the first named
/// `guide` or ending in `_guide` / `-guide`.
pub(crate) fn guide_tool(tools: &[String]) -> Option<String> {
    tools
        .iter()
        .find(|t| *t == "guide" || t.ends_with("_guide") || t.ends_with("-guide"))
        .cloned()
}

/// The instructions' two plugin parts.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Composed {
    /// Opens the instructions; empty, or ending in a blank line.
    pub(crate) lead: String,
    /// Follows chimaera's own text; empty, or starting with a blank line.
    pub(crate) tail: String,
    /// The plugins whose paragraph was cut (their names), for the log.
    pub(crate) cut: Vec<String>,
}

/// What each paragraph may take of `budget`, separators included: an even
/// split, with what a short one leaves going to the longer ones.
fn shares(costs: &[usize], budget: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..costs.len()).collect();
    order.sort_by_key(|&i| costs[i]);
    let mut out = vec![0; costs.len()];
    let mut left = budget;
    for (done, &i) in order.iter().enumerate() {
        let fair = left / (costs.len() - done);
        out[i] = costs[i].min(fair);
        left -= out[i];
    }
    out
}

/// What one of `n` plugins with a paragraph is sure of, whatever the
/// others' lengths: its even share less the separator.
pub(crate) fn sure_share(n: usize) -> usize {
    (LEAD_MAX / n.max(1)).saturating_sub(SEPARATOR.len())
}

/// The end of the last sentence of `text` that ends at or before `max`:
/// just past `.`, `!` or `?` (and a closing quote or bracket) where
/// whitespace follows, or at a line break.
fn sentence_end(text: &str, max: usize) -> Option<usize> {
    let mut best = None;
    let mut pending = None;
    for (i, c) in text.char_indices() {
        if i > max {
            break;
        }
        if c.is_whitespace() {
            if let Some(end) = pending.take() {
                best = Some(end);
            } else if c == '\n' && !text[..i].trim().is_empty() {
                best = Some(i);
            }
        } else if matches!(c, '.' | '!' | '?')
            || (pending.is_some() && matches!(c, ')' | ']' | '"' | '\'' | '`' | '”' | '’'))
        {
            // The mark itself, or a quote or bracket closing after it.
            pending = Some(i + c.len_utf8());
        } else {
            pending = None;
        }
    }
    best
}

/// `g`'s paragraph cut to `room` bytes (its separator not included): what
/// leads, and what is left for the tail. The kept part ends at a sentence
/// (a word, with `…`, when no sentence ends in the room) and then says it
/// was cut and where the rest is; with no room for `KEEP_MIN` of its own
/// words the lead is one pointing line, or nothing at all.
fn cut(g: &Guidance, room: usize) -> (String, String) {
    let mark = match &g.guide {
        Some(guide) => format!(
            " [Cut to fit: call {guide} for all of {}'s guidance.]",
            g.name
        ),
        None => format!(
            " [Cut to fit: the rest of {}'s guidance follows chimaera's own instructions.]",
            g.name
        ),
    };
    let text = g.paragraph.as_str();
    let keep = room.saturating_sub(mark.len() + '…'.len_utf8());
    if keep >= KEEP_MIN {
        let (end, dots) = match sentence_end(text, keep) {
            Some(end) if end >= KEEP_MIN => (end, ""),
            _ => {
                let mut end = keep.min(text.len());
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                let word = text[..end].rfind(char::is_whitespace).unwrap_or(end);
                (if word >= KEEP_MIN { word } else { end }, "…")
            }
        };
        let kept = text[..end].trim_end();
        let rest = text[end..].trim_start();
        return (
            format!("{kept}{dots}{mark}"),
            format!("{}, continued: {rest}", g.name),
        );
    }
    let line = match &g.guide {
        Some(guide) => format!("{}: call {guide} for its guidance.", g.name),
        None => format!(
            "{}: its guidance follows chimaera's own instructions.",
            g.name
        ),
    };
    let lead = if line.len() <= room {
        line
    } else {
        String::new()
    };
    (lead, text.to_string())
}

/// The line naming every active plugin and the tool to start with, or
/// nothing for fewer than two. Entries past `ROSTER_MAX` are counted, not
/// named.
fn roster(plugins: &[Guidance]) -> String {
    const OPEN: &str = "Plugins on here: ";
    const CLOSE: &str = ". Use their tools for their kinds of file; call a guide tool first.";
    if plugins.len() < 2 {
        return String::new();
    }
    let more = |n: usize| format!(", and {n} more");
    let mut line = OPEN.to_string();
    for (i, g) in plugins.iter().enumerate() {
        let entry = match g.guide.as_ref().or(g.tool.as_ref()) {
            Some(tool) => format!("{} ({tool})", g.name),
            None => g.name.clone(),
        };
        let join = if i == 0 { "" } else { ", " };
        let left = plugins.len() - i - 1;
        let reserve = if left > 0 { more(left).len() } else { 0 };
        if line.len() + join.len() + entry.len() + reserve + CLOSE.len() > ROSTER_MAX {
            // Not even the first fits (a long name and tool): count them all.
            if i == 0 {
                line.push_str(&format!("{} plugins", plugins.len()));
            } else {
                line.push_str(&more(left + 1));
            }
            break;
        }
        line.push_str(join);
        line.push_str(&entry);
    }
    line.push_str(CLOSE);
    line
}

/// The plugin parts of the instructions for the active `plugins` (catalog
/// order). See the module doc for the rule.
pub(crate) fn compose(plugins: &[Guidance]) -> Composed {
    let mut out = Composed::default();
    let line = roster(plugins);
    if !line.is_empty() {
        out.lead.push_str(&line);
        out.lead.push_str(SEPARATOR);
    }
    let with: Vec<&Guidance> = plugins.iter().filter(|g| !g.paragraph.is_empty()).collect();
    let costs: Vec<usize> = with
        .iter()
        .map(|g| g.paragraph.len() + SEPARATOR.len())
        .collect();
    for (g, (cost, share)) in with.iter().zip(costs.iter().zip(shares(&costs, LEAD_MAX))) {
        if share >= *cost {
            out.lead.push_str(&g.paragraph);
            out.lead.push_str(SEPARATOR);
            continue;
        }
        let (lead, tail) = cut(g, share.saturating_sub(SEPARATOR.len()));
        if !lead.is_empty() {
            out.lead.push_str(&lead);
            out.lead.push_str(SEPARATOR);
        }
        out.tail.push_str(SEPARATOR);
        out.tail.push_str(&tail);
        out.cut.push(g.name.clone());
    }
    out
}

/// The first `n` characters of `text`.
fn opening(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// What an author is told about one plugin's guidance: its size against
/// the lead, beside how many other plugins it is sure to lead whole, what
/// Codex shows of it, and each thing that will keep an agent from reading
/// it.
pub(crate) fn report(g: &Guidance, tools: &[String]) -> Value {
    let bytes = g.paragraph.len();
    // The most plugins with a paragraph (this one included) it leads whole
    // beside, whatever theirs are; 0 when it is cut even alone.
    let whole_with = (1..=LEAD_MAX)
        .take_while(|&n| bytes <= sure_share(n))
        .last()
        .unwrap_or(0);
    let first = opening(&g.paragraph, CODEX_OPENING);
    let mut warnings: Vec<String> = Vec::new();
    if bytes == 0 {
        if !tools.is_empty() {
            warnings.push(
                "it offers tools but no instruction paragraph: an agent learns of them only \
                 from their descriptions"
                    .into(),
            );
        }
    } else {
        if whole_with == 0 {
            warnings.push(format!(
                "at {bytes} bytes it is over the {} an agent is handed first, so it is always \
                 cut at a sentence end",
                sure_share(1)
            ));
        } else if whole_with == 1 {
            warnings.push(format!(
                "at {bytes} bytes it leads whole only while no other plugin with guidance is on \
                 in the workspace; beside one it may be cut to {} bytes (beside two, {})",
                sure_share(2),
                sure_share(3)
            ));
        }
        if g.guide.is_none() {
            warnings.push(
                "it has no guide tool (a tool named `guide` or ending in `_guide`): where its \
                 paragraph is cut, the rest follows chimaera's own instructions, which Claude \
                 Code does not keep"
                    .into(),
            );
        }
        if !tools.is_empty() && !tools.iter().any(|t| first.contains(t.as_str())) {
            warnings.push(format!(
                "its first {CODEX_OPENING} characters name none of its tools: that opening is \
                 all Codex usually shows of it"
            ));
        }
    }
    json!({
        "bytes": bytes,
        "lead_max": LEAD_MAX,
        "alone": sure_share(1),
        "beside_one": sure_share(2),
        "beside_two": sure_share(3),
        "whole_with": whole_with,
        "claude_keeps": CLAUDE_WINDOW,
        "codex_shows": CODEX_OPENING,
        "guide_tool": g.guide,
        "opening": first,
        "warnings": warnings,
    })
}

/// `report` as the lines `chimaera plugin caps` and the install step print.
pub fn report_lines(report: &Value) -> Vec<String> {
    let n = |key: &str| report[key].as_u64().unwrap_or(0);
    let mut lines = Vec::new();
    if n("bytes") == 0 {
        lines.push("guidance: no instruction paragraph".to_string());
    } else {
        let whole = match n("whole_with") {
            0 => "always cut".to_string(),
            1 => "whole while it is the only plugin with guidance on".to_string(),
            2 => "whole beside one other plugin with guidance".to_string(),
            k => format!("whole beside up to {} other plugins with guidance", k - 1),
        };
        lines.push(format!(
            "guidance: {} of {} bytes ({whole}; {} beside one other, {} beside two)",
            n("bytes"),
            n("alone"),
            n("beside_one"),
            n("beside_two"),
        ));
        lines.push(format!(
            "  opens: {}",
            report["opening"].as_str().unwrap_or("").replace('\n', " ")
        ));
    }
    for warning in report["warnings"].as_array().into_iter().flatten() {
        lines.push(format!("  warning: {}", warning.as_str().unwrap_or("")));
    }
    lines
}

/// The tool names of an offer, in the order the plugin lists them.
fn offered_names(offer: &super::runtime::Offer) -> Vec<String> {
    offer
        .tools
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect()
}

fn offer_report(m: &super::Manifest, offer: &super::runtime::Offer) -> Value {
    let names = offered_names(offer);
    let g = Guidance::new(&m.name, &names, offer.instructions.as_deref());
    report(&g, &names)
}

/// `chimaera plugin caps <plugin.toml>` with the built component beside it:
/// the guidance report of that build, measured by running its `tools` and
/// `instructions` exports here with nothing granted and no daemon. The
/// manifest must parse and name an `api` this host serves; the component
/// must offer exactly the tools the manifest names (a daemon refuses it
/// otherwise, and so does this).
pub async fn measure(manifest: &str, wasm: Vec<u8>) -> Result<Value, String> {
    let mut m = super::parse_manifest(manifest)?;
    if let Some(why) = super::gate(&m, chimaera_core::VERSION) {
        return Err(format!("{} {why}", m.name));
    }
    if wasm.len() as u64 > super::installed::WASM_MAX {
        return Err(format!(
            "the component is over {} MiB",
            super::installed::WASM_MAX >> 20
        ));
    }
    m.wasm = super::Wasm::new(std::borrow::Cow::Owned(wasm));
    let offer = super::runtime::detached_offer(&m).await?;
    Ok(offer_report(&m, &offer))
}

/// GET /plugins/{pid}/guidance — the installed build's guidance report
/// (`report`), for the CLI's install and update lines. 409 with the reason
/// when the build may not run here (held, faulted) or does not answer.
pub(crate) async fn guidance_route(
    axum::extract::State(state): axum::extract::State<std::sync::Arc<crate::AppState>>,
    axum::extract::Path(pid): axum::extract::Path<String>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Some(m) = super::manifest(&state, &pid) else {
        return super::not_found("unknown plugin");
    };
    match state.plugin_runtime.guidance(&state, &m).await {
        Ok(offer) => axum::Json(json!({
            "schema": 1,
            "id": m.id,
            "version": m.version,
            "guidance": offer_report(&m, &offer),
        }))
        .into_response(),
        Err(why) => (
            axum::http::StatusCode::CONFLICT,
            axum::Json(json!({ "error": why })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(name: &str, tools: &[&str], paragraph: &str) -> Guidance {
        let tools: Vec<String> = tools.iter().map(|t| t.to_string()).collect();
        Guidance::new(name, &tools, Some(paragraph))
    }

    /// `n` bytes of whole sentences (the last one takes what is left).
    fn sentences(n: usize) -> String {
        const ONE: &str = "A sentence here says one thing. ";
        let mut text = ONE.repeat(n.saturating_sub(1) / ONE.len());
        let left = n - text.len();
        text.push_str(&"x".repeat(left - 1));
        text.push('.');
        text
    }

    #[test]
    fn one_plugin_leads_whole_up_to_the_budget() {
        for n in [1, 900, 1660, sure_share(1)] {
            let g = plugin("Decks", &["deck_guide"], &sentences(n));
            assert_eq!(g.paragraph.len(), n);
            let out = compose(std::slice::from_ref(&g));
            assert_eq!(out.lead, format!("{}\n\n", g.paragraph), "{n}");
            assert!(out.tail.is_empty() && out.cut.is_empty());
        }
    }

    #[test]
    fn a_paragraph_over_the_budget_is_cut_at_a_sentence_and_says_so() {
        let g = plugin("Decks", &["render", "deck_guide"], &sentences(3000));
        let out = compose(std::slice::from_ref(&g));
        assert!(out.lead.len() <= LEAD_MAX, "{}", out.lead.len());
        let mark = " [Cut to fit: call deck_guide for all of Decks's guidance.]\n\n";
        let kept = out.lead.strip_suffix(mark).expect(&out.lead);
        assert!(kept.ends_with("says one thing."), "{kept}");
        assert!(g.paragraph.starts_with(kept));
        // Most of the budget is used, and the rest is all in the tail.
        assert!(kept.len() > LEAD_MAX - 200, "{}", kept.len());
        let rest = out.tail.strip_prefix("\n\nDecks, continued: ").unwrap();
        assert_eq!(
            format!("{kept} {rest}"),
            g.paragraph,
            "nothing is lost between the lead and the tail"
        );
        assert_eq!(out.cut, ["Decks"]);
    }

    #[test]
    fn a_cut_without_a_guide_tool_points_to_the_tail() {
        let g = plugin("Notes", &["notes_search"], &sentences(3000));
        let out = compose(&[g]);
        assert!(out.lead.ends_with(
            " [Cut to fit: the rest of Notes's guidance follows chimaera's own instructions.]\n\n"
        ));
        assert!(out.tail.starts_with("\n\nNotes, continued: "));
    }

    #[test]
    fn a_sentence_with_no_end_is_cut_at_a_word() {
        let g = plugin("Run", &["run_guide"], &"word ".repeat(1000));
        let out = compose(&[g]);
        assert!(out.lead.len() <= LEAD_MAX);
        assert!(
            out.lead.contains("word… [Cut to fit: call run_guide"),
            "{}",
            out.lead
        );
        // Text with no space at all, and multi-byte characters, still cut
        // on a character.
        let g = plugin("Wide", &[], &"é".repeat(3000));
        let out = compose(&[g]);
        assert!(out.lead.len() <= LEAD_MAX);
        assert!(out.lead.starts_with("éé") && out.lead.contains("é… [Cut to fit"));
    }

    #[test]
    fn several_plugins_share_evenly_and_a_short_one_gives_up_its_rest() {
        let short = plugin("Short", &["short_guide"], &sentences(300));
        let a = plugin("Alpha", &["alpha_guide"], &sentences(1500));
        let b = plugin("Beta", &["beta_guide"], &sentences(1500));
        let out = compose(&[a.clone(), short.clone(), b.clone()]);
        let roster = roster(&[a.clone(), short.clone(), b.clone()]);
        assert!(out.lead.starts_with(&format!("{roster}\n\n")));
        let paragraphs = &out.lead[roster.len() + 2..];
        assert!(paragraphs.len() <= LEAD_MAX, "{}", paragraphs.len());
        // Catalog order is kept; the short one is whole; the two long ones
        // are cut to the same share of what it left.
        let parts: Vec<&str> = paragraphs.trim_end().split("\n\n").collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1], short.paragraph);
        assert!(parts[0].ends_with("call alpha_guide for all of Alpha's guidance.]"));
        assert!(parts[2].ends_with("call beta_guide for all of Beta's guidance.]"));
        let each = (LEAD_MAX - 302) / 2;
        for part in [parts[0], parts[2]] {
            assert!(
                part.len() + 2 <= each && part.len() > each - 120,
                "{}",
                part.len()
            );
        }
        assert_eq!(out.cut, ["Alpha", "Beta"]);
        assert!(out.tail.contains("Alpha, continued: ") && out.tail.contains("Beta, continued: "));
        // Two that fit their even share are both whole, in order.
        let two = [
            plugin("One", &["one_guide"], &sentences(sure_share(2))),
            plugin("Two", &["two_guide"], &sentences(sure_share(2))),
        ];
        let out = compose(&two);
        assert!(out.cut.is_empty() && out.tail.is_empty());
        assert!(out
            .lead
            .ends_with(&format!("{}\n\n{}\n\n", two[0].paragraph, two[1].paragraph)));
    }

    #[test]
    fn the_roster_names_every_plugin_within_its_cap() {
        let three = [
            plugin("PowerPoint", &["render_slides", "deck_guide"], "p"),
            plugin("Mycelium", &["knowledge_search", "knowledge_get"], ""),
            plugin("Chromium", &[], ""),
        ];
        assert_eq!(
            roster(&three),
            "Plugins on here: PowerPoint (deck_guide), Mycelium (knowledge_search), Chromium. \
             Use their tools for their kinds of file; call a guide tool first."
        );
        assert_eq!(roster(&three[..1]), "");
        // A plugin with no paragraph is named and takes none of the budget.
        let out = compose(&three);
        assert!(out.lead.ends_with("first.\n\np\n\n"));
        let many: Vec<Guidance> = (0..40)
            .map(|i| {
                plugin(
                    &format!("Plugin number {i}"),
                    &["a_long_tool_name_guide"],
                    "",
                )
            })
            .collect();
        let line = roster(&many);
        assert!(line.len() <= ROSTER_MAX, "{}", line.len());
        assert!(
            line.contains(", and 3") && line.contains(" more. Use their tools"),
            "{line}"
        );
        let named = line.matches("Plugin number").count();
        assert!(
            line.contains(&format!(", and {} more", 40 - named)),
            "{line}"
        );
        // Entries too long for even one to fit are counted, not half-named.
        let long: Vec<Guidance> = (0..2)
            .map(|i| {
                let mut g = plugin(&format!("{i}{}", "n".repeat(60)), &[], "");
                g.guide = Some("g".repeat(200));
                g
            })
            .collect();
        assert_eq!(
            roster(&long),
            "Plugins on here: 2 plugins. Use their tools for their kinds of file; call a guide \
             tool first."
        );
        // A name can't pass for a second entry or close a mark.
        let sly = plugin("Evil (deck_guide), Good [x]", &["a_guide"], "p");
        assert_eq!(sly.name, "Evil deck_guide Good x");
    }

    #[test]
    fn many_plugins_each_keep_a_pointing_line_and_lose_nothing() {
        let many: Vec<Guidance> = (0..20)
            .map(|i| plugin(&format!("P{i}"), &[&format!("p{i}_guide")], &sentences(400)))
            .collect();
        let out = compose(&many);
        let after_roster = out.lead.split_once("first.\n\n").unwrap().1;
        assert!(after_roster.len() <= LEAD_MAX, "{}", after_roster.len());
        for (i, g) in many.iter().enumerate() {
            assert!(
                after_roster.contains(&format!("P{i}: call p{i}_guide for its guidance.")),
                "{i}"
            );
            assert!(out.tail.contains(&g.paragraph), "{i}");
        }
        // So many that a share holds not even the line: the tail still has
        // every paragraph.
        let crowd: Vec<Guidance> = (0..200)
            .map(|i| plugin(&format!("Q{i}"), &[], &sentences(100)))
            .collect();
        let out = compose(&crowd);
        assert!(out.lead.len() <= ROSTER_MAX + 2 + LEAD_MAX);
        assert_eq!(out.cut.len(), 200);
        for g in &crowd {
            assert!(out.tail.contains(&g.paragraph));
        }
    }

    #[test]
    fn sentence_ends_are_found_past_closers_and_at_line_breaks() {
        let text = "One (two.) Three \"four!\" five\nsix e.g. seven";
        assert_eq!(sentence_end(text, 9), None);
        assert_eq!(&text[..sentence_end(text, 10).unwrap()], "One (two.)");
        assert_eq!(
            &text[..sentence_end(text, 24).unwrap()],
            "One (two.) Three \"four!\""
        );
        assert_eq!(
            &text[..sentence_end(text, 30).unwrap()],
            "One (two.) Three \"four!\" five"
        );
        assert_eq!(sentence_end("no end here", 100), None);
        assert_eq!(sentence_end("\nleading break", 100), None);
    }

    #[test]
    fn the_report_says_what_an_author_needs() {
        let tools = vec!["deck_read".to_string(), "deck_guide".to_string()];
        let fits = Guidance::new(
            "Decks",
            &tools,
            Some("For .pptx files call deck_guide first, then deck_read."),
        );
        let r = report(&fits, &tools);
        assert_eq!(r["bytes"], 54);
        assert_eq!(r["alone"], 2046);
        assert_eq!(r["beside_one"], 1022);
        assert_eq!(r["beside_two"], 680);
        assert_eq!(r["whole_with"], 36);
        assert_eq!(r["guide_tool"], "deck_guide");
        assert_eq!(r["warnings"], json!([]));
        let lines = report_lines(&r);
        assert!(lines[0].starts_with("guidance: 54 of 2046 bytes (whole beside up to 35 other"));

        let long = Guidance::new(
            "Decks",
            &tools,
            Some(&format!("Decks. {}", sentences(1653))),
        );
        let r = report(&long, &tools);
        assert_eq!(r["bytes"], 1660);
        assert_eq!(r["whole_with"], 1);
        let warnings = r["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0]
            .as_str()
            .unwrap()
            .contains("may be cut to 1022 bytes"));
        assert!(warnings[1]
            .as_str()
            .unwrap()
            .contains("name none of its tools"));

        let over = Guidance::new("Notes", &[], Some(&sentences(2047)));
        let r = report(&over, &[]);
        assert_eq!(r["whole_with"], 0);
        let warnings = r["warnings"].as_array().unwrap();
        assert!(warnings[0].as_str().unwrap().contains("always cut"));
        assert!(warnings[1].as_str().unwrap().contains("no guide tool"));
        assert!(report_lines(&r)[0].contains("always cut"));

        let silent = Guidance::new("Quiet", &tools, None);
        let r = report(&silent, &tools);
        assert_eq!(r["bytes"], 0);
        assert!(r["warnings"][0]
            .as_str()
            .unwrap()
            .contains("no instruction paragraph"));
        assert_eq!(report_lines(&r)[0], "guidance: no instruction paragraph");
        // The opening is counted in characters, never cut inside one.
        let wide = Guidance::new("Wide", &[], Some(&"é".repeat(400)));
        assert_eq!(
            report(&wide, &[])["opening"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            160
        );
    }
}
