import { get } from "svelte/store";
import { describe, expect, it } from "vitest";

import {
  linkReferences,
  ReferenceChips,
  referenceHoverTarget,
  referenceMatcher,
  referenceSources,
  registerReferenceSource,
  relinkNeeded,
  unboundedPerAlternative,
  type LinkResult,
  type RefSource,
  type RefTarget,
} from "./references";

function source(patterns: string[]): RefSource {
  return {
    id: "t",
    root: "/ws",
    shapes: patterns.map((pattern) => ({ kind: "finding", pattern })),
    lookup: () => [],
  };
}

describe("referenceMatcher", () => {
  it("matches ids bounded by non-word, non-dash edges", () => {
    const m = referenceMatcher(new Map([["t", source(["F-\\d{1,4}"])]]))!;
    const hits = (s: string): string[] => [...s.matchAll(m.re)].map((x) => x[0]);
    expect(hits("see F-228, and (F-12).")).toEqual(["F-228", "F-12"]);
    expect(hits("xF-228 F-228x F-2281234 COVID-19")).toEqual([]);
  });

  it("skips shapes that aren't a plain bounded regex", () => {
    expect(referenceMatcher(new Map([["t", source(["(a)+", "["])]]))).toBeNull();
    const m = referenceMatcher(new Map([["t", source(["(x)", "D-\\d+"])]]))!;
    expect(m.groups).toHaveLength(1);
  });

  it("skips shapes that can match nothing (the scan would never advance)", () => {
    expect(referenceMatcher(new Map([["t", source(["\\d*", "F-\\d?"])]]))!.groups).toHaveLength(1);
    expect(referenceMatcher(new Map([["t", source(["x?"])]]))).toBeNull();
  });

  it("skips shapes whose repeats would backtrack over a long word", () => {
    expect(unboundedPerAlternative("T-\\d*[A-Za-z][A-Za-z0-9]*")).toBe(2);
    expect(unboundedPerAlternative("sec:[a-z0-9-]+|fig:[a-z0-9-]+")).toBe(1);
    expect(unboundedPerAlternative("F-\\d{1,4}|[*+]x")).toBe(0);
    expect(unboundedPerAlternative("a{2,}b\\+c+")).toBe(2);
    const m = referenceMatcher(new Map([["t", source(["\\w*\\w*\\w*Z", "T-\\d*[A-Za-z][A-Za-z0-9]*"])]]))!;
    expect(m.groups).toHaveLength(1);
    const started = performance.now();
    expect([..."A".repeat(20_000).matchAll(m.re)]).toHaveLength(0);
    expect(performance.now() - started).toBeLessThan(500);
  });

  it("is null with no sources", () => {
    expect(referenceMatcher(new Map())).toBeNull();
  });
});

describe("referenceHoverTarget", () => {
  const open = (): void => {};

  it("previews a relative span's lines under its base", () => {
    const t = referenceHoverTarget([
      { key: "k", kind: "finding", title: "t", span: { path: "a/b.md", line: 4, end_line: 9 }, base: "/ws", note: "F-1", open },
    ]);
    expect(t?.target.kind).toBe("file");
    expect(t?.target.kind === "file" ? t.target.fragment : null).toBe("L4-L9");
    expect(t?.note).toBe("F-1");
  });

  it("shows nothing for a one-line span or without a base", () => {
    expect(
      referenceHoverTarget([{ key: "k", kind: "todo", title: "t", span: { path: "a.md", line: 3, end_line: 3 }, base: "/ws", open }]),
    ).toBeNull();
    expect(referenceHoverTarget([{ key: "k", kind: "x", title: "t", span: { path: "a.md", line: 1, end_line: 5 }, open }])).toBeNull();
  });

  it("says when an id names several entries", () => {
    const span = { path: "/abs.md", line: 1, end_line: 3 };
    const t = referenceHoverTarget([
      { key: "a", kind: "finding", title: "one", span, note: "F-2", open },
      { key: "b", kind: "finding", title: "two", span, note: "F-2", open },
    ]);
    expect(t?.note).toBe("F-2 · 2 entries use this id");
  });
});

// ---- linking, over a minimal DOM (the suite runs without jsdom) -------------

/** Just enough of the DOM for `linkReferences`: elements, text, fragments,
 *  `closest`/`querySelector` by tag or class, and a spec-shaped TreeWalker
 *  (the root is never filtered; REJECT skips a subtree, SKIP descends). */
abstract class FNode {
  parent: FEl | null = null;
  get parentElement(): FEl | null {
    return this.parent instanceof FEl && !(this.parent instanceof FFrag) ? this.parent : null;
  }
  get parentNode(): FEl | null {
    return this.parent;
  }
  abstract get textContent(): string;
  replaceWith(...nodes: (FNode | string)[]): void {
    const p = this.parent;
    if (p === null) return;
    const at = p.children.indexOf(this);
    const flat = p.adopt(nodes);
    p.children.splice(at, 1, ...flat);
    this.parent = null;
  }
}
class FText extends FNode {
  readonly nodeType = 3;
  constructor(public data: string) {
    super();
  }
  get textContent(): string {
    return this.data;
  }
}
class FEl extends FNode {
  readonly nodeType: number = 1;
  children: FNode[] = [];
  attrs = new Map<string, string>();
  readonly classList = {
    add: (...c: string[]) => this.setClasses([...this.classes(), ...c]),
    contains: (c: string) => this.classes().includes(c),
  };
  constructor(public tagName: string) {
    super();
  }
  private classes(): string[] {
    return (this.attrs.get("class") ?? "").split(/\s+/).filter(Boolean);
  }
  private setClasses(c: string[]): void {
    this.attrs.set("class", [...new Set(c)].join(" "));
  }
  set className(v: string) {
    this.attrs.set("class", v);
  }
  set tabIndex(v: number) {
    this.attrs.set("tabindex", String(v));
  }
  set title(v: string) {
    this.attrs.set("title", v);
  }
  set textContent(v: string) {
    this.children = [];
    this.append(v);
  }
  get textContent(): string {
    return this.children.map((c) => c.textContent).join("");
  }
  setAttribute(k: string, v: string): void {
    this.attrs.set(k, v);
  }
  adopt(nodes: (FNode | string)[]): FNode[] {
    const out: FNode[] = [];
    for (const n of nodes) {
      const node = typeof n === "string" ? new FText(n) : n;
      if (node instanceof FFrag) {
        const kids = node.children;
        node.children = [];
        for (const k of kids) out.push(k);
      } else {
        node.parent?.children.splice(node.parent.children.indexOf(node), 1);
        out.push(node);
      }
    }
    for (const n of out) n.parent = this;
    return out;
  }
  append(...nodes: (FNode | string)[]): void {
    this.children.push(...this.adopt(nodes));
  }
  matches(sel: string): boolean {
    return sel.startsWith(".") ? this.classList.contains(sel.slice(1)) : this.tagName === sel.toUpperCase();
  }
  closest(sel: string): FEl | null {
    for (let e: FEl | null = this; e !== null; e = e.parentElement) if (e.matches(sel)) return e;
    return null;
  }
  querySelector(sel: string): FEl | null {
    for (const c of this.children) {
      if (!(c instanceof FEl)) continue;
      if (c.matches(sel)) return c;
      const deep = c.querySelector(sel);
      if (deep !== null) return deep;
    }
    return null;
  }
  contains(n: FNode | null): boolean {
    for (let p: FNode | null = n; p !== null; p = p.parent) if (p === this) return true;
    return false;
  }
}
class FFrag extends FEl {
  readonly nodeType = 11;
  constructor() {
    super("#fragment");
  }
}

const NF = { SHOW_ELEMENT: 1, SHOW_TEXT: 4, FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3 };

function fakeDocument() {
  let walked = 0;
  return {
    get walked() {
      return walked;
    },
    createElement: (tag: string) => new FEl(tag.toUpperCase()),
    createElementNS: (_ns: string, tag: string) => new FEl(tag),
    createDocumentFragment: () => new FFrag(),
    createTreeWalker(root: FEl, show: number, filter: { acceptNode(n: FNode): number }) {
      // Pre-order with subtree skipping, as the spec walks.
      const order: FNode[] = [];
      const visit = (n: FNode): void => {
        for (const c of n instanceof FEl ? n.children : []) {
          const shown = (c instanceof FText ? NF.SHOW_TEXT : NF.SHOW_ELEMENT) & show;
          if (!shown) {
            visit(c);
            continue;
          }
          walked++;
          const verdict = filter.acceptNode(c);
          if (verdict === NF.FILTER_ACCEPT) order.push(c);
          if (verdict !== NF.FILTER_REJECT) visit(c);
        }
      };
      visit(root);
      let i = 0;
      return { nextNode: () => order[i++] ?? null };
    },
  };
}

/** Well-formed snippets only: `<tag a="b">`, `</tag>`, text. */
function parse(html: string): FEl {
  const root = new FEl("DIV");
  const stack: FEl[] = [root];
  for (const m of html.matchAll(/<\/([a-z]+)>|<([a-z]+)((?:\s+[a-z-]+="[^"]*")*)>|([^<]+)/gi)) {
    const top = stack[stack.length - 1];
    if (m[1] !== undefined) stack.pop();
    else if (m[2] !== undefined) {
      const el = new FEl(m[2] === "svg" || m[2] === "text" ? m[2] : m[2].toUpperCase());
      for (const a of m[3].matchAll(/([a-z-]+)="([^"]*)"/gi)) el.setAttribute(a[1], a[2]);
      top.append(el);
      stack.push(el);
    } else top.append(m[4]);
  }
  return root;
}

function html(n: FNode): string {
  if (n instanceof FText) return n.data;
  const el = n as FEl;
  const inner = el.children.map(html).join("");
  if (el instanceof FFrag) return inner;
  const tag = el.tagName.toLowerCase();
  const attrs = [...el.attrs].map(([k, v]) => ` ${k}="${v}"`).join("");
  return `<${tag}${attrs}>${inner}</${tag}>`;
}

const g = globalThis as Record<string, unknown>;

function withDom<T>(run: (doc: ReturnType<typeof fakeDocument>) => T): T {
  const saved = { document: g.document, NodeFilter: g.NodeFilter };
  const doc = fakeDocument();
  g.document = doc;
  g.NodeFilter = NF;
  try {
    return run(doc);
  } finally {
    g.document = saved.document;
    g.NodeFilter = saved.NodeFilter;
  }
}

const target = (key: string, extra: Partial<RefTarget> = {}): RefTarget => ({ key, kind: "k", title: key, open: () => {}, ...extra });

/** Knowledge-like: F-ids, resolving only the ones it has. */
const findings = (have: string[]): RefSource => ({
  id: "knowledge",
  root: "/ws",
  shapes: [{ kind: "finding", pattern: "F-\\d{1,4}" }],
  lookup: (id) => (have.includes(id) ? [target(id)] : []),
});

/** Agents-like: a session id reads as the agent's name (a tag), never inside a path. */
const agentsSource: RefSource = {
  id: "agents",
  root: null,
  shapes: [
    { kind: "agent", pattern: "@agent:s-[0-9a-f]{8}" },
    { kind: "agent", pattern: "s-[0-9a-f]{8}" },
  ],
  lookup: (id, _kind, _near, at) => {
    const sid = id.replace("@agent:", "");
    if (sid !== "s-1a2b3c4d") return [];
    if (!id.startsWith("@") && at !== undefined) {
      const before = at.text[at.index - 1] ?? "";
      const after = at.text.slice(at.index + id.length, at.index + id.length + 2);
      if (before === "/" || after.startsWith("/") || /^\.\w/.test(after)) return [];
    }
    return [target(sid, { label: "analyst", icon: { d: "M1 1h2", stroke: 1.5 } })];
  },
};

function link(src: string, sources: RefSource[]): { out: string; result: LinkResult; walked: number } {
  return withDom((doc) => {
    const root = parse(src);
    const m = referenceMatcher(new Map(sources.map((s) => [s.id, s])))!;
    const result = linkReferences(root as unknown as HTMLElement, m, new ReferenceChips());
    return { out: root.children.map(html).join(""), result, walked: doc.walked };
  });
}

const chip = (id: string) => `<span class="kchip" role="link" tabindex="0">${id}</span>`;
const tagAs = (written: string) =>
  `<span class="kchip ktag" role="link" tabindex="0" title="${written}"><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M1 1h2" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"></path></svg>analyst</span>`;
const tag = tagAs("s-1a2b3c4d");

describe("linkReferences", () => {
  it("chips the ids a source resolves, at word edges, and leaves the rest as text", () => {
    const { out, result } = link("<p>See F-228, and (F-12). Not xF-228, F-9 or COVID-19.</p>", [findings(["F-228", "F-12"])]);
    expect(out).toBe(`<p>See ${chip("F-228")}, and (${chip("F-12")}). Not xF-228, F-9 or COVID-19.</p>`);
    expect(result).toEqual({ made: 2, unresolved: 1 });
  });

  it("leaves links, code blocks, controls, equations and chips alone, at any depth", () => {
    const src =
      '<p><a href="x">F-1</a> <pre><code>F-2</code></pre> <button>F-3</button> <span class="katex"><em>F-4</em></span> ' +
      '<span class="kchip">F-5</span> <textarea>F-6</textarea> <em>F-7 <strong>F-8</strong></em> <code>F-9</code></p>';
    const { out, result } = link(src, [findings(["F-1", "F-2", "F-3", "F-4", "F-5", "F-6", "F-7", "F-8", "F-9"])]);
    expect(out).toBe(
      '<p><a href="x">F-1</a> <pre><code>F-2</code></pre> <button>F-3</button> <span class="katex"><em>F-4</em></span> ' +
        `<span class="kchip">F-5</span> <textarea>F-6</textarea> <em>${chip("F-7")} <strong>${chip("F-8")}</strong></em> <code>${chip("F-9")}</code></p>`,
    );
    expect(result.made).toBe(3);
  });

  it("does nothing under a root that is itself excluded", () => {
    expect(link("F-1 here", [findings(["F-1"])]).out).toBe(`${chip("F-1")} here`);
    withDom(() => {
      const pre = parse("<pre>F-1</pre>").children[0] as FEl;
      const m = referenceMatcher(new Map([["knowledge", findings(["F-1"])]]))!;
      expect(linkReferences(pre as unknown as HTMLElement, m, new ReferenceChips())).toEqual({ made: 0, unresolved: 0 });
      expect(html(pre)).toBe("<pre>F-1</pre>");
    });
  });

  it("makes an agent's id its tag, but not inside a command or a path", () => {
    const src =
      "<p>ask s-1a2b3c4d or @agent:s-1a2b3c4d, <code>s-1a2b3c4d</code>, <code>message_agent to=s-1a2b3c4d</code>, " +
      "uploads/s-1a2b3c4d/x.png and s-1a2b3c4d-settings.json? s-ffffffff</p>";
    const { out, result } = link(src, [findings([]), agentsSource]);
    expect(out).toBe(
      `<p>ask ${tag} or ${tagAs("@agent:s-1a2b3c4d")}, ${tag}, <code>message_agent to=s-1a2b3c4d</code>, ` +
        "uploads/s-1a2b3c4d/x.png and s-1a2b3c4d-settings.json? s-ffffffff</p>",
    );
    // The command's id, the path's id and s-ffffffff found no agent.
    expect(result).toEqual({ made: 3, unresolved: 3 });
  });

  it("a second pass over linked content changes nothing", () => {
    withDom(() => {
      const root = parse("<p>F-1 and F-2 and s-1a2b3c4d</p>");
      const m = referenceMatcher(new Map([["knowledge", findings(["F-1"])], ["agents", agentsSource]]))!;
      const chips = new ReferenceChips();
      linkReferences(root as unknown as HTMLElement, m, chips);
      const once = html(root);
      expect(linkReferences(root as unknown as HTMLElement, m, chips)).toEqual({ made: 0, unresolved: 1 });
      expect(html(root)).toBe(once);
    });
  });

  it("never walks into an excluded subtree", () => {
    const fence = `<pre><code>${"<span>x</span>".repeat(200)}</code></pre>`;
    const { walked } = link(`<p>F-1</p>${fence}`, [findings(["F-1"])]);
    expect(walked).toBeLessThan(10);
  });
});

describe("the registry", () => {
  const ks = (stamp: unknown, pattern = "F-\\d{1,4}"): RefSource => ({
    id: "test-src",
    root: "/ws",
    shapes: [{ kind: "finding", pattern }],
    lookup: () => [],
    stamp,
  });

  it("keeps its map when a source registers again unchanged", () => {
    const seen: ReadonlyMap<string, RefSource>[] = [];
    const stop = referenceSources.subscribe((m) => seen.push(m));
    const first = registerReferenceSource(ks("v1"));
    const before = seen.length;
    const again = registerReferenceSource(ks("v1"));
    expect(seen.length).toBe(before);
    // The first registration no longer owns it; the second removes it.
    first();
    expect(get(referenceSources).has("test-src")).toBe(true);
    again();
    expect(get(referenceSources).has("test-src")).toBe(false);
    stop();
  });

  it("publishes a source whose answers or shapes changed, or that has no stamp", () => {
    const a = registerReferenceSource(ks("v1"));
    const m1 = get(referenceSources);
    registerReferenceSource(ks("v2"));
    const m2 = get(referenceSources);
    expect(m2).not.toBe(m1);
    registerReferenceSource(ks("v2", "G-\\d+"));
    const m3 = get(referenceSources);
    expect(m3).not.toBe(m2);
    const last = registerReferenceSource(ks(undefined, "G-\\d+"));
    expect(get(referenceSources)).not.toBe(m3);
    a();
    last();
    expect(get(referenceSources).has("test-src")).toBe(false);
  });

  it("shares one matcher per registry state, and one regex per pattern set", () => {
    const s1 = new Map([["k", findings(["F-1"])]]);
    expect(referenceMatcher(s1)).toBe(referenceMatcher(s1));
    const s2 = new Map([["k", findings(["F-1", "F-2"])]]);
    const m1 = referenceMatcher(s1)!;
    const m2 = referenceMatcher(s2)!;
    expect(m2).not.toBe(m1);
    expect(m2.re).toBe(m1.re);
    expect(m2.groups[0].source).toBe(s2.get("k"));
    const m3 = referenceMatcher(new Map([["k", findings([])], ["agents", agentsSource]]))!;
    expect(m3.re).not.toBe(m1.re);
  });

  it("asks a message to re-link only when the change can add a chip", () => {
    const m1 = referenceMatcher(new Map([["k", findings(["F-1"])]]))!;
    const sameRe = referenceMatcher(new Map([["k", findings(["F-1", "F-2"])]]))!;
    const newRe = referenceMatcher(new Map([["k", findings([])], ["agents", agentsSource]]))!;
    expect(relinkNeeded(m1, 0, m1)).toBe(false);
    expect(relinkNeeded(m1, 0, sameRe)).toBe(false);
    expect(relinkNeeded(m1, 2, sameRe)).toBe(true);
    expect(relinkNeeded(m1, 0, newRe)).toBe(true);
  });
});
