/**
 * The DOM half of finding a quoted passage again (`replyMarks.ts` is the
 * pure half): a transcript row's text with whitespace taken out, mapped
 * back to its text nodes, so a passage found in it becomes a `Range` the
 * CSS Custom Highlight API can paint without touching the message's DOM.
 */

import { nearest, passageNeedles, squeeze, type MarkAnchor } from "./replyMarks";

// One registry name for every mark in every chat view (the CSS names it
// statically, in `SelectionReply.svelte`); each owner adds and removes only
// its own ranges, so two split panes never clear each other's marks.
const HIGHLIGHT = "chat-reply-passage";
type RangeSet = { add(r: Range): void; delete(r: Range): boolean; size: number };

/** Paint `range` as a marked passage; the answer takes the mark off. Where
 *  the Custom Highlight API is missing, nothing is marked. */
export function markRange(range: Range): () => void {
  const registry = typeof CSS !== "undefined" ? (CSS as { highlights?: Map<string, RangeSet> }).highlights : undefined;
  const Highlight = (globalThis as { Highlight?: new (...ranges: Range[]) => RangeSet }).Highlight;
  if (registry === undefined || Highlight === undefined) return () => {};
  const shared = registry.get(HIGHLIGHT) ?? new Highlight();
  shared.add(range);
  registry.set(HIGHLIGHT, shared);
  return () => {
    shared.delete(range);
    if (shared.size === 0 && registry.get(HIGHLIGHT) === shared) registry.delete(HIGHLIGHT);
  };
}

/** The transcript row a node is in. */
export function rowOf(node: Node): HTMLElement | null {
  const el = node instanceof Element ? node : node.parentElement;
  return el?.closest<HTMLElement>("[data-block-uid]") ?? null;
}

/** Rows' text nodes in order, each with where it starts in the squeezed text. */
interface RowText {
  nodes: Text[];
  starts: number[];
  text: string;
}

function rowText(rows: readonly HTMLElement[]): RowText {
  const nodes: Text[] = [];
  const starts: number[] = [];
  let text = "";
  for (const row of rows) {
    const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
      const tag = node.parentElement?.tagName;
      if (tag === "STYLE" || tag === "SCRIPT") continue;
      const own = squeeze((node as Text).data);
      if (own === "") continue;
      nodes.push(node as Text);
      starts.push(text.length);
      text += own;
    }
  }
  return { nodes, starts, text };
}

/** The node and offset of squeezed character `pos` (`after`: just past it). */
function locate(index: RowText, pos: number, after: boolean): [Text, number] {
  let lo = 0;
  let hi = index.nodes.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (index.starts[mid] <= pos) lo = mid;
    else hi = mid - 1;
  }
  const node = index.nodes[lo];
  let seen = index.starts[lo];
  for (let i = 0; i < node.data.length; i++) {
    if (/\s/.test(node.data.charAt(i))) continue;
    if (seen === pos) return [node, after ? i + 1 : i];
    seen++;
  }
  return [node, node.data.length];
}

function rangeAt(index: RowText, start: number, end: number): Range {
  const range = document.createRange();
  range.setStart(...locate(index, start, false));
  range.setEnd(...locate(index, end - 1, true));
  return range;
}

/** Rows after `row` a passage may run into (a reply's prose around a tool row). */
const REACH = 3;

/**
 * `passage` as a range in `row`, the occurrence nearest to squeezed offset
 * `near`: the whole passage in this row, else running on into the rows
 * after it, else its first line. Null when the row does not hold it.
 */
export function passageRange(row: HTMLElement, passage: string, near: number): Range | null {
  const [whole, first] = passageNeedles(passage, squeeze);
  if (whole === undefined) return null;
  const own = rowText([row]);
  let at = nearest(own.text, whole, near);
  if (at !== -1) return rangeAt(own, at, at + whole.length);
  const rows = [row];
  for (let next = row.nextElementSibling; next !== null && rows.length <= REACH; next = next.nextElementSibling) {
    if (next instanceof HTMLElement && next.hasAttribute("data-block-uid")) rows.push(next);
  }
  if (rows.length > 1) {
    const run = rowText(rows);
    at = nearest(run.text, whole, near);
    if (at !== -1) return rangeAt(run, at, at + whole.length);
  }
  if (first === undefined) return null;
  at = nearest(own.text, first, near);
  return at !== -1 ? rangeAt(own, at, at + first.length) : null;
}

/** Where a live selection's range starts: its row and squeezed offset. */
export function anchorOf(range: Range): MarkAnchor | null {
  const row = rowOf(range.startContainer);
  const uid = Number(row?.dataset.blockUid);
  if (row === null || !Number.isFinite(uid)) return null;
  const index = rowText([row]);
  const i = index.nodes.indexOf(range.startContainer as Text);
  if (i !== -1) return { uid, at: index.starts[i] + squeeze(index.nodes[i].data.slice(0, range.startOffset)).length };
  // The range starts at an element boundary: count the text before it.
  const before = document.createRange();
  before.selectNodeContents(row);
  before.setEnd(range.startContainer, range.startOffset);
  return { uid, at: squeeze(before.toString()).length };
}
