/**
 * Ids as links, from any source: a source says which id shapes it answers
 * for and resolves an id to targets; surfaces (chat transcripts, the
 * Knowledge reader, markdown previews, the Timeline) turn matching text into
 * chips through this registry — never through a source's own store. A chip
 * previews its target on hover (the target's span, drawn as written) and
 * opens it on click. The Knowledge snapshot is the first source
 * (`knowledge/references.ts`); the plugin platform's `references/1`
 * publishers register the same way (docs/design/plugin-platform-plan.md).
 *
 * A candidate only becomes a chip when a source resolves it, so "COVID-19"
 * or a stray "D-1" that names nothing stays text. What a chip points at is
 * kept OFF the DOM (a WeakMap from the element this module built): agent
 * HTML can forge classes and data attributes, never an entry in this map.
 */
import { writable, get, type Readable } from "svelte/store";

import type { HostTarget } from "../previews/doc/hoverController.svelte";
import { pathTarget } from "./embed/embed";
import { isAbsolute, joinPath } from "./paths";

/** A place in a file: 1-based lines, inclusive; workspace-relative path. */
export interface RefSpan {
  path: string;
  line: number;
  end_line: number;
}

/** Where an open lands the target from: the pane the chip is in. */
export interface OpenFrom {
  paneId: string | null;
  newSplit: boolean;
}

export interface RefTarget {
  /** Unique within its source. */
  key: string;
  /** The source's own kind word ("finding", "label"). */
  kind: string;
  title: string;
  span?: RefSpan;
  /** The absolute root a relative `span.path` is under. */
  base?: string | null;
  /** One line above the preview ("F-228 · finding · 2026-09-28"). */
  note?: string;
  /** What the chip reads in place of the id as written: a name the id
   *  stands for (an agent's, for its session id). The id stays in the
   *  chip's tooltip. Absent, the chip reads the id. */
  label?: string;
  /** A 16×16 stroked mark drawn before the label (a session's glyph). */
  icon?: { d: string; stroke: number };
  open: (from: OpenFrom) => void;
}

export interface RefShape {
  kind: string;
  /** A JavaScript regex source, without anchors or groups. */
  pattern: string;
}

export interface RefSource {
  id: string;
  shapes: RefShape[];
  /** Absolute workspace root the spans are relative to. */
  root: string | null;
  /** The targets `id` names. `kind` is the shape it matched; `near` is the
   *  source's own context (Knowledge: the citing entry), for narrowing a
   *  reused id. */
  lookup: (id: string, kind: string, near?: unknown, at?: RefSite) => RefTarget[];
  /** What `lookup` answers from: a snapshot object, or a string that
   *  changes whenever its answers can. Registering a source with the same
   *  id, root, shapes and stamp as the one held changes nothing, so no
   *  surface re-links (a plugin re-publishing the same ids). Absent, every
   *  registration counts as a change. */
  stamp?: unknown;
}

/** Where in a run of text an id was found, for a source whose ids also
 *  occur inside other things (a session id as a folder name in a path):
 *  `text.slice(index, index + id.length)` is the id. Absent when the id is
 *  all there is (`resolveReference`). */
export interface RefSite {
  text: string;
  index: number;
}

const sources = writable<Map<string, RefSource>>(new Map());

/** The registered sources; a change re-links what shows them. */
export const referenceSources: Readable<Map<string, RefSource>> = { subscribe: sources.subscribe };

/** Who registered each source id last: only that registration's unregister
 *  removes it (an unchanged re-register keeps the held source object, so
 *  the object can't say whose it is). */
const owners = new Map<string, symbol>();

function sameShapes(a: readonly RefShape[], b: readonly RefShape[]): boolean {
  return a.length === b.length && a.every((s, i) => s.kind === b[i].kind && s.pattern === b[i].pattern);
}

/** `next` would answer exactly as `held` does. */
function sameSource(held: RefSource, next: RefSource): boolean {
  return (
    held === next ||
    (next.stamp !== undefined &&
      Object.is(held.stamp, next.stamp) &&
      held.root === next.root &&
      sameShapes(held.shapes, next.shapes))
  );
}

/** Register (or replace) a source; returns the unregister. Every mounted
 *  transcript message re-links on a change, so an unchanged source (see
 *  `RefSource.stamp`) leaves the registry as it was. */
export function registerReferenceSource(src: RefSource): () => void {
  const token = Symbol(src.id);
  owners.set(src.id, token);
  const held = get(sources).get(src.id);
  if (held === undefined || !sameSource(held, src)) sources.update((m) => new Map(m).set(src.id, src));
  return () => {
    if (owners.get(src.id) !== token) return;
    owners.delete(src.id);
    sources.update((m) => {
      if (!m.has(src.id)) return m;
      const next = new Map(m);
      next.delete(src.id);
      return next;
    });
  };
}

export interface RefMatcher {
  re: RegExp;
  /** Per capture group: the source and the shape's kind. */
  groups: { source: RefSource; kind: string }[];
}

/** The candidates a link pass found: chips made, and ids no source resolved
 *  (a later source change may resolve them, so only then re-link). */
export interface LinkResult {
  made: number;
  unresolved: number;
}

/** A shape is used only when it is a plain, bounded regex source that
 *  can't match nothing (an empty match would never advance the scan). */
/** The most unbounded repeats (`*`, `+`, `{n,}`) in any one `|`
 *  alternative of a regex source without groups (the daemon's references/1
 *  check, `surfaces::unbounded_per_alternative`, mirrored). */
export function unboundedPerAlternative(pattern: string): number {
  let most = 0;
  let here = 0;
  let inClass = false;
  for (let i = 0; i < pattern.length; i++) {
    const c = pattern[i];
    if (c === "\\") {
      i++;
    } else if (c === "[" && !inClass) {
      inClass = true;
    } else if (c === "]" && inClass) {
      inClass = false;
    } else if (inClass) {
      // A class's own `*` and `+` are characters.
    } else if (c === "*" || c === "+") {
      here++;
    } else if (c === "{") {
      const end = pattern.indexOf("}", i);
      if (end !== -1) {
        if (pattern.slice(i + 1, end).endsWith(",")) here++;
        i = end;
      }
    } else if (c === "|") {
      most = Math.max(most, here);
      here = 0;
    }
  }
  return Math.max(most, here);
}

/** A shape this page will scan text with: short, no groups (so no nested
 *  repeats), at most two unbounded repeats per alternative (each more one
 *  multiplies the backtracking over a long word), and never empty. */
function usable(pattern: string): boolean {
  if (pattern.length > 80 || pattern.includes("(") || unboundedPerAlternative(pattern) > 2) return false;
  try {
    return !new RegExp(`^(?:${pattern})$`).test("");
  } catch {
    return false;
  }
}

/** One matcher per registry state: every mounted message asks for it, and
 *  they must share one object (a message re-links only when it changes). */
const matchers = new WeakMap<ReadonlyMap<string, RefSource>, RefMatcher | null>();
/** The last compiled regex, by its source text: a source whose answers
 *  changed but whose shapes did not keeps the same `re`. */
let compiled: { text: string; re: RegExp } | null = null;

/** One regex over every source's shapes, bounded by non-word, non-dash
 *  edges; null when no source has a usable shape. The same registry map
 *  answers the same matcher; a matcher over the same patterns shares `re`. */
export function referenceMatcher(all: ReadonlyMap<string, RefSource> = get(sources)): RefMatcher | null {
  const known = matchers.get(all);
  if (known !== undefined) return known;
  const parts: string[] = [];
  const groups: RefMatcher["groups"] = [];
  for (const source of all.values()) {
    for (const s of source.shapes) {
      if (!usable(s.pattern)) continue;
      parts.push(`(${s.pattern})`);
      groups.push({ source, kind: s.kind });
    }
  }
  let matcher: RefMatcher | null = null;
  if (parts.length > 0) {
    const text = `(?<![\\w-])(?:${parts.join("|")})(?![\\w-])`;
    if (compiled?.text !== text) compiled = { text, re: new RegExp(text, "g") };
    matcher = { re: compiled.re, groups };
  }
  matchers.set(all, matcher);
  return matcher;
}

/** Whether content last linked with `linked` (which left `unresolved` ids
 *  unresolved) can gain chips from `next`: a new regex can match new text;
 *  the same regex over changed sources can only resolve what it already
 *  matched and left as text. */
export function relinkNeeded(linked: RefMatcher, unresolved: number, next: RefMatcher): boolean {
  if (next === linked) return false;
  return next.re.source !== linked.re.source || unresolved > 0;
}

/** What each chip a surface built points at. */
export class ReferenceChips {
  readonly #map = new WeakMap<Element, RefTarget[]>();

  set(el: Element, targets: RefTarget[]): void {
    this.#map.set(el, targets);
  }

  get(el: Element): RefTarget[] | undefined {
    return this.#map.get(el);
  }

  /** The chip `node` is (or is inside), with its targets. */
  chipAt(node: EventTarget | null): { el: Element; targets: RefTarget[] } | null {
    const el = node instanceof Element ? node.closest(".kchip") : null;
    if (el === null) return null;
    const targets = this.#map.get(el);
    return targets !== undefined && targets.length > 0 ? { el, targets } : null;
  }

  /** The hover controller's question: what a chip previews. */
  hoverTarget(el: Element): HostTarget | null {
    const targets = this.#map.get(el);
    return targets !== undefined ? referenceHoverTarget(targets) : null;
  }
}

/** A chip's preview: the first target's own lines, with its note. Null when
 *  it has nothing to show (no span, or one line of a table). */
export function referenceHoverTarget(targets: readonly RefTarget[]): HostTarget | null {
  const t = targets[0];
  const src = t?.span;
  if (t === undefined || src === undefined) return null;
  const whole = src.end_line <= 0;
  if (!whole && src.end_line <= src.line) return null;
  const path = isAbsolute(src.path) ? src.path : t.base ? joinPath(t.base, src.path) : null;
  if (path === null) return null;
  const fragment = whole ? null : `L${src.line}-L${src.end_line}`;
  const others = targets.length > 1 ? ` · ${targets.length} entries use this id` : "";
  return {
    target: { kind: "file", target: `${pathTarget(path)}${fragment !== null ? `#${fragment}` : ""}`, fragment, byName: false },
    ...(t.note !== undefined || others !== "" ? { note: `${t.note ?? t.title}${others}` } : {}),
  };
}

const SKIP = new Set(["A", "PRE", "SCRIPT", "STYLE", "TEXTAREA", "BUTTON", "INPUT", "SVG"]);

/** Text under this element never becomes a chip. */
function leftAlone(el: Element): boolean {
  return SKIP.has(el.tagName) || el.classList.contains("kchip") || el.classList.contains("katex");
}

const SVG_NS = "http://www.w3.org/2000/svg";

/** A tag chip's mark, built by hand like the chip itself (this module makes
 *  DOM for hosts that render HTML strings). Drawn in the chip's own color. */
function tagIcon(icon: { d: string; stroke: number }): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 16 16");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(SVG_NS, "path");
  path.setAttribute("d", icon.d);
  path.setAttribute("fill", "none");
  path.setAttribute("stroke", "currentColor");
  path.setAttribute("stroke-width", String(icon.stroke));
  path.setAttribute("stroke-linecap", "round");
  path.setAttribute("stroke-linejoin", "round");
  svg.append(path);
  return svg;
}

/**
 * Turn resolvable ids in `root`'s text into chips (`span.kchip`, focusable,
 * role link), registered in `chips`. Text inside links, code blocks,
 * controls, equations and existing chips is left alone. `near` is passed to
 * each source's lookup. Returns how many chips it made and how many
 * candidates no source resolved.
 */
export function linkReferences(
  root: HTMLElement,
  matcher: RefMatcher,
  chips: ReferenceChips,
  near?: unknown,
): LinkResult {
  if (leftAlone(root)) return { made: 0, unresolved: 0 };
  // An excluded element is rejected whole (a long code fence is one step),
  // rather than every text node checking each of its ancestors.
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
    acceptNode(node) {
      if (node.nodeType === 3) return NodeFilter.FILTER_ACCEPT;
      return leftAlone(node as Element) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_SKIP;
    },
  });
  const texts: Text[] = [];
  for (let n = walker.nextNode(); n !== null; n = walker.nextNode()) texts.push(n as Text);
  let made = 0;
  let unresolved = 0;
  for (const node of texts) {
    const text = node.data;
    matcher.re.lastIndex = 0;
    let m: RegExpExecArray | null;
    let last = 0;
    const frag = document.createDocumentFragment();
    // Inline code this text sits in, if any: a tag replaces what was written
    // with a name, and code is read as written.
    const code = node.parentElement?.closest("code") ?? null;
    let quoted: HTMLElement | null = null;
    while ((m = matcher.re.exec(text)) !== null) {
      const id = m[0];
      if (id === "") {
        matcher.re.lastIndex += 1;
        continue;
      }
      const g = m.slice(1).findIndex((x) => x !== undefined);
      const group = matcher.groups[g];
      if (group === undefined) continue;
      const found = group.source.lookup(id, group.kind, near, { text, index: m.index });
      if (found.length === 0) {
        unresolved++;
        continue;
      }
      if (code !== null && found[0].label !== undefined) {
        // Left alone inside code (`message_agent to=s-…` stays a command),
        // unless the id is all the code there is: an id put in backticks
        // names the thing, and reads as its tag in place of the code span.
        if (code.textContent?.trim() !== id || !root.contains(code) || code === root) {
          unresolved++;
          continue;
        }
        quoted = code;
      }
      if (m.index > last) frag.append(text.slice(last, m.index));
      const chip = document.createElement("span");
      chip.className = "kchip";
      chip.setAttribute("role", "link");
      chip.tabIndex = 0;
      const named = found[0];
      if (named.label === undefined) {
        chip.textContent = id;
      } else {
        // A tag: the name the id stands for, the id itself on hover.
        chip.classList.add("ktag");
        chip.title = id;
        if (named.icon !== undefined) chip.append(tagIcon(named.icon));
        chip.append(named.label);
      }
      chips.set(chip, found);
      frag.append(chip);
      last = m.index + id.length;
      made++;
    }
    if (last === 0) continue;
    if (quoted !== null) {
      const chip = frag.querySelector(".kchip");
      if (chip !== null) quoted.replaceWith(chip);
      continue;
    }
    if (last < text.length) frag.append(text.slice(last));
    node.replaceWith(frag);
  }
  return { made, unresolved };
}

/** The targets a bare id names, from the first source whose shape it
 *  matches whole and that resolves it (a Timeline row's "F-228"). */
export function resolveReference(id: string, all: ReadonlyMap<string, RefSource> = get(sources)): RefTarget[] {
  for (const source of all.values()) {
    for (const s of source.shapes) {
      if (!usable(s.pattern) || !new RegExp(`^(?:${s.pattern})$`).test(id)) continue;
      const found = source.lookup(id, s.kind);
      if (found.length > 0) return found;
    }
  }
  return [];
}
