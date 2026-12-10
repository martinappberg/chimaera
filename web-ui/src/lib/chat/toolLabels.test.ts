import { describe, expect, it } from "vitest";
import {
  activitySpanMs,
  commsCall,
  commsTitle,
  toolChangeSize,
  readableToolTitle,
  toolTitleParts,
  setAgentNames,
  spanLabel,
  stepLabel,
  toolDescription,
  toolGroupTitle,
  toolSpanMs,
  toolRunHealth,
  type HealthTool,
  type LabelledTool,
} from "./toolLabels";

function tool(kind: string, over: Partial<LabelledTool> = {}): LabelledTool {
  return { tool: kind, status: "completed", locations: [], summary: null, ...over };
}

describe("toolGroupTitle", () => {
  it("reads plain counts in the past tense, finished work only", () => {
    expect(toolGroupTitle([tool("execute")])).toBe("Ran a command");
    expect(toolGroupTitle([tool("execute"), tool("execute"), tool("read")])).toBe(
      "Ran 2 commands, read a file",
    );
    expect(toolGroupTitle([tool("think"), tool("agent")])).toBe("Ran an agent, used a tool");
  });

  it("counts edits by distinct file", () => {
    expect(
      toolGroupTitle([
        tool("edit", { locations: ["/a.rs"] }),
        tool("edit", { locations: ["/a.rs"] }),
        tool("edit", { locations: ["/b.rs"] }),
      ]),
    ).toBe("Edited 2 files");
  });

  it("says still-running calls in the present tense, after the finished ones", () => {
    expect(
      toolGroupTitle([tool("execute"), tool("execute", { status: "in_progress" })]),
    ).toBe("Ran a command, running a command");
  });

  it("names a lone agent", () => {
    expect(
      toolGroupTitle([tool("agent", { status: "in_progress", title: "Agent: Measure file sizes" })]),
    ).toBe("Running agent “Measure file sizes”");
    expect(toolGroupTitle([tool("agent", { title: "Agent: a" }), tool("agent")])).toBe(
      "Ran 2 agents",
    );
  });

  it("prefers the agent's own batch labels, deduped, in order", () => {
    expect(
      toolGroupTitle([
        tool("execute", { summary: "Listed files" }),
        tool("read", { summary: "Listed files" }),
        tool("agent", { summary: "Measured file sizes" }),
      ]),
    ).toBe("Listed files · Measured file sizes");
  });

  it("keeps counting the newest batch until its label lands", () => {
    expect(
      toolGroupTitle([
        tool("execute", { summary: "Listed files" }),
        tool("execute", { status: "in_progress" }),
      ]),
    ).toBe("Listed files · running a command");
  });
});

describe("toolRunHealth", () => {
  function call(over: Partial<HealthTool> = {}): HealthTool {
    return { tool: "edit", title: "Edit a.rs", status: "completed", locations: [], denied: false, ...over };
  }

  it("is clean when nothing failed", () => {
    expect(toolRunHealth([call(), call({ status: "in_progress" })])).toBeNull();
  });

  it("recovers a failure a later same-target call completed", () => {
    expect(
      toolRunHealth([
        call({ status: "failed", locations: ["/a.rs"] }),
        call({ locations: ["/a.rs"] }),
      ]),
    ).toBe("recovered");
    expect(toolRunHealth([call({ status: "failed" }), call()])).toBe("recovered");
  });

  it("stays failed when the retry hit another target or came first", () => {
    expect(
      toolRunHealth([
        call({ status: "failed", locations: ["/a.rs"] }),
        call({ locations: ["/b.rs"] }),
      ]),
    ).toBe("failed");
    expect(toolRunHealth([call(), call({ status: "failed" })])).toBe("failed");
  });

  it("never recovers a denial", () => {
    expect(toolRunHealth([call({ denied: true, status: "failed" }), call()])).toBe("failed");
  });

  it("recovers a failed command with any later completed command", () => {
    const cmd = (command: string, over: Partial<HealthTool> = {}) =>
      call({ tool: "execute", title: command, command, ...over });
    const failed = cmd("cargo build", { status: "failed" });
    expect(toolRunHealth([failed, cmd("cargo build 2>&1 | tail")])).toBe("recovered");
    expect(toolRunHealth([failed, cmd("cargo build", { status: "in_progress" })])).toBe("failed");
    expect(toolRunHealth([failed, call({ title: "cargo build" })])).toBe("failed");
  });

  it("doesn't let a call that ran no command recover one", () => {
    const failed = call({ tool: "execute", title: "cargo test", command: "cargo test", status: "failed" });
    const kill = call({ tool: "execute", title: "KillShell: bg-1", command: null });
    expect(toolRunHealth([failed, kill])).toBe("failed");
    // A pre-field journal row still recovers the old way: the same title.
    const ls = (over: Partial<HealthTool> = {}) => call({ tool: "execute", title: "ls", ...over });
    expect(toolRunHealth([ls({ status: "failed" }), ls()])).toBe("recovered");
  });

  it("looks past the run into the rest of its turn", () => {
    const failedEdit = call({ status: "failed", locations: ["/a.rs"] });
    const retry = call({ locations: ["/a.rs"] });
    const other = call({ locations: ["/b.rs"] });
    expect(toolRunHealth([failedEdit], { tools: [failedEdit, other, retry], from: 1 })).toBe("recovered");
    expect(toolRunHealth([failedEdit], { tools: [failedEdit, other], from: 1 })).toBe("failed");
    // Calls before `from` belong to the run (or precede it) and don't count.
    expect(toolRunHealth([failedEdit], { tools: [retry, failedEdit], from: 2 })).toBe("failed");
  });
});

describe("agent-communication tools", () => {
  it("names a session id by the agent's name when the app knows it", () => {
    setAgentNames((id) => (id === "s-10197809" ? "analyst" : null));
    try {
      expect(commsTitle(commsCall("chimaera.message_agent → s-10197809")!)).toBe("Message to analyst");
      expect(commsTitle(commsCall("read_agent (chimaera) → s-deadbeef")!)).toBe("Read s-deadbeef's work");
      expect(commsTitle(commsCall("message_agent (chimaera) → everyone")!)).toBe("Message to everyone");
    } finally {
      setAgentNames(() => null);
    }
  });

  it("recognizes every driver's MCP naming", () => {
    // claude titles `tool (server)`; codex `server.tool` (an item) or
    // `server · tool` (an approval); the raw CLI name too.
    for (const title of [
      "message_agent (chimaera)",
      "chimaera.message_agent",
      "chimaera · message_agent",
      "mcp__chimaera__message_agent",
    ]) {
      expect(commsCall(title)).toEqual({ verb: "message_agent", target: null });
    }
    expect(commsCall("read_messages (chimaera)")).toEqual({ verb: "read_messages", target: null });
    expect(commsCall("chimaera.workspace_agents")).toEqual({ verb: "workspace_agents", target: null });
  });

  it("leaves other servers and other chimaera tools alone", () => {
    expect(commsCall("search_memory (goldfish)")).toBeNull();
    expect(commsCall("goldfish.message_agent")).toBeNull();
    expect(commsCall("workspace_status (chimaera)")).toBeNull();
    expect(commsCall("SendMessage → teammate: hi")).toBeNull();
  });

  it("takes the target from the input, else from the title", () => {
    expect(commsCall("mcp__chimaera__message_agent", { to: "loader refactor", text: "x" })).toEqual({
      verb: "message_agent",
      target: "loader refactor",
    });
    expect(commsCall("mcp__chimaera__read_agent", { agent: "s-1a2b" })?.target).toBe("s-1a2b");
    expect(commsCall("message_agent (chimaera) → fix CI: the loader changed")?.target).toBe("fix CI");
    expect(commsCall("chimaera.read_agent: s-9f")?.target).toBe("s-9f");
  });

  it("titles each call in words", () => {
    expect(commsTitle({ verb: "message_agent", target: "loader refactor" })).toBe("Message to loader refactor");
    expect(commsTitle({ verb: "message_agent", target: "mastermind" })).toBe("Message to the Mastermind");
    expect(commsTitle({ verb: "message_agent", target: "everyone" })).toBe("Message to everyone");
    expect(commsTitle({ verb: "message_agent", target: null })).toBe("Sent a message");
    expect(commsTitle({ verb: "read_messages", target: null })).toBe("Checked messages");
    expect(commsTitle({ verb: "workspace_agents", target: null })).toBe("Listed agents");
    expect(commsTitle({ verb: "read_agent", target: "fix CI" })).toBe("Read fix CI's work");
    expect(readableToolTitle({ tool: "other", title: "chimaera.workspace_agents" })).toBe("Listed agents");
    // Only MCP-kind rows are renamed; everything else keeps the driver's title.
    expect(readableToolTitle({ tool: "execute", title: "chimaera.workspace_agents" })).toBe("chimaera.workspace_agents");
    expect(readableToolTitle({ tool: "other", title: "search_memory (goldfish)" })).toBe(
      "search_memory (goldfish)",
    );
  });

  it("says what a group did instead of 'used a tool'", () => {
    expect(toolGroupTitle([tool("other", { title: "workspace_agents (chimaera)" })])).toBe("Listed agents");
    expect(
      toolGroupTitle([
        tool("other", { title: "read_agent (chimaera) → fix CI" }),
        tool("other", { title: "message_agent (chimaera) → fix CI" }),
        tool("other", { title: "search_memory (goldfish)" }),
      ]),
    ).toBe("Messaged fix CI, read fix CI's work, used a tool");
    expect(
      toolGroupTitle([
        tool("other", { title: "chimaera.message_agent" }),
        tool("other", { title: "chimaera.message_agent" }),
        tool("other", { title: "chimaera.read_messages", status: "in_progress" }),
      ]),
    ).toBe("Sent 2 messages, checking messages");
  });
});

describe("open_items", () => {
  it("reads in words under every driver title, and counts as one phrase", () => {
    for (const title of ["open_items (chimaera)", "mcp__chimaera__open_items", "chimaera.open_items", "chimaera · open_items"]) {
      expect(readableToolTitle({ tool: "other", title, status: "completed" })).toBe("Noted open items");
    }
    expect(readableToolTitle({ tool: "other", title: "open_items (chimaera)", status: "in_progress" })).toBe("Noting open items");
    const note = () => tool("other", { title: "mcp__chimaera__open_items" });
    expect(toolGroupTitle([tool("execute"), note(), note()])).toBe("Ran a command, noted open items");
  });
});

describe("open_browser", () => {
  const ok = (url: string) => ({
    kind: "output",
    text: `Requested a browser pane for ${url}: a window showing this session, and any other visible window on this workspace, opens it beside your session.`,
  });

  it("names the address from claude's input, under every driver title", () => {
    for (const title of ["open_browser (chimaera)", "mcp__chimaera__open_browser", "chimaera.open_browser"]) {
      expect(
        readableToolTitle({ tool: "other", title, status: "completed", nativeInput: { url: "http://localhost:8000/" } }),
      ).toBe("Showed localhost:8000 in a browser pane");
    }
  });

  it("reads codex's address from the result, and leaves a token-bearing query off", () => {
    expect(
      readableToolTitle({
        tool: "other",
        title: "chimaera.open_browser",
        status: "completed",
        content: ok("http://127.0.0.1:8888/lab?token=secret"),
      }),
    ).toBe("Showed 127.0.0.1:8888/lab in a browser pane");
  });

  it("says a running call in the present and a refusal as not opened", () => {
    expect(readableToolTitle({ tool: "other", title: "open_browser (chimaera)", status: "in_progress" })).toBe(
      "Showing a page in a browser pane",
    );
    expect(
      readableToolTitle({
        tool: "other",
        title: "open_browser (chimaera)",
        status: "failed",
        nativeInput: { url: "http://example.org:8080/" },
        content: { kind: "output", text: "Not opened: example.org is not this host…" },
      }),
    ).toBe("Didn't open example.org:8080 in a browser pane");
    // No window connected: the call succeeded, but nothing opened.
    expect(
      readableToolTitle({
        tool: "other",
        title: "chimaera.open_browser",
        status: "completed",
        content: {
          kind: "output",
          text: "Not opened: no Chimaera window is connected right now. Tell the user the URL (http://localhost:5173/) so they can open it themselves.",
        },
      }),
    ).toBe("Didn't open localhost:5173 in a browser pane");
  });

  it("counts in words, never as 'used a tool'", () => {
    const open = (url: string, over: Partial<LabelledTool> = {}) =>
      tool("other", { title: "open_browser (chimaera)", nativeInput: { url }, ...over });
    expect(toolGroupTitle([tool("execute"), open("http://localhost:8000/")])).toBe(
      "Ran a command, showed localhost:8000 in a browser pane",
    );
    expect(toolGroupTitle([open("http://localhost:1/"), open("http://localhost:2/")])).toBe(
      "Showed 2 pages in browser panes",
    );
    expect(toolGroupTitle([open("http://localhost:1/", { status: "failed" })])).toBe(
      "Didn't open localhost:1 in a browser pane",
    );
    expect(toolGroupTitle([open("http://localhost:1/", { status: "in_progress" })])).toBe(
      "Showing localhost:1 in a browser pane",
    );
  });

  it("leaves other tools alone", () => {
    expect(readableToolTitle({ tool: "other", title: "open_browser_v2 (chimaera)" })).toBe(
      "open_browser_v2 (chimaera)",
    );
    expect(readableToolTitle({ tool: "fetch", title: "open_browser (chimaera)" })).toBe("open_browser (chimaera)");
  });
});

describe("described tool lines", () => {
  const bash = (description: string, over: Partial<LabelledTool> = {}) =>
    tool("execute", { title: "du -sh *.bam", nativeInput: { command: "du -sh *.bam", description }, ...over });

  it("a running call leads with what it says it is doing", () => {
    expect(toolGroupTitle([bash("Sum the BAM sizes", { status: "in_progress" })])).toBe("Sum the BAM sizes");
    // The newest described running call speaks for a mixed group.
    expect(
      toolGroupTitle([tool("read"), bash("Locate the notify code", { status: "in_progress" })]),
    ).toBe("Locate the notify code");
  });

  it("settled, the agent's batch label still wins; a lone call keeps its words", () => {
    expect(toolGroupTitle([bash("Sum the BAM sizes")])).toBe("Sum the BAM sizes");
    expect(toolGroupTitle([bash("Sum the BAM sizes", { summary: "Measured the BAMs" })])).toBe(
      "Measured the BAMs",
    );
    expect(toolGroupTitle([bash("a"), bash("b")])).toBe("Ran 2 commands");
  });

  it("rows with no description on the wire (codex, ACP) read as before", () => {
    expect(toolDescription({ tool: "execute" })).toBeNull();
    expect(toolDescription({ tool: "execute", nativeInput: { description: "  " } })).toBeNull();
    // Agent spawns are named as agents by the count phrase.
    expect(toolDescription({ tool: "agent", nativeInput: { description: "Audit" } })).toBeNull();
    // Other tools' `description` arguments are not what the call is doing.
    const artifact = tool("other", {
      title: "Artifact: report.html",
      status: "in_progress",
      nativeInput: { file_path: "report.html", description: "Quarterly figures for the team" },
    });
    expect(toolDescription(artifact)).toBeNull();
    expect(toolGroupTitle([artifact])).toBe("Using a tool");
    expect(toolGroupTitle([{ ...artifact, status: "completed" }])).toBe("Used a tool");
    expect(toolDescription({ tool: "execute", nativeInput: { description: "two\nlines" } })).toBe("two lines");
    expect(toolGroupTitle([tool("execute", { status: "in_progress" })])).toBe("Running a command");
  });
});

describe("a run's elapsed", () => {
  it("counts from the first start: to now while live, to the last end once settled", () => {
    const live = [
      { status: "completed", startedAtMs: 1_000, endedAtMs: 3_000 },
      { status: "in_progress", startedAtMs: 2_000 },
    ];
    expect(toolSpanMs(live, 83_000)).toBe(82_000);
    expect(spanLabel(toolSpanMs(live, 83_000))).toBe("1m 22s");
    const settled = [
      { status: "completed", startedAtMs: 1_000, endedAtMs: 3_000 },
      { status: "failed", startedAtMs: 2_000, endedAtMs: 7_500 },
    ];
    expect(spanLabel(toolSpanMs(settled, 99_999))).toBe("6s");
  });

  it("says nothing it cannot know, or that would be noise", () => {
    expect(toolSpanMs([{ status: "completed" }], 5_000)).toBeNull(); // old journal
    expect(toolSpanMs([{ status: "completed", startedAtMs: 1 }], 5_000)).toBeNull(); // reconciled
    expect(spanLabel(400)).toBeNull();
    expect(spanLabel(null)).toBeNull();
  });
});

describe("toolTitleParts", () => {
  const parts = (tool: string, title: string, nativeName?: string) => toolTitleParts({ tool, title, nativeName }, title);

  it("draws a named call as its name and what it acted on", () => {
    expect(parts("read", "Read: calc.py", "Read")).toEqual({ name: "Read", detail: "calc.py", mono: true });
    expect(parts("search", "Grep: def test_", "Grep")).toEqual({ name: "Grep", detail: "def test_", mono: true });
    // Antigravity's rows are titled by the daemon, not by the call's own name.
    expect(parts("edit", "Edit: calc.py", "replace_file_content")).toEqual({ name: "Edit", detail: "calc.py", mono: true });
    expect(parts("agent", "Agent: Reviewer", "Task")).toEqual({ name: "Agent", detail: "Reviewer", mono: false });
  });

  it("shows a command without its tool's name", () => {
    expect(parts("execute", "Bash: git status --short", "Bash")).toEqual({
      name: null,
      detail: "git status --short",
      mono: true,
    });
    expect(parts("execute", "cargo test -p core")).toEqual({ name: null, detail: "cargo test -p core", mono: true });
  });

  it("leaves a command that only contains a colon whole", () => {
    expect(parts("execute", "echo a: b")).toEqual({ name: null, detail: "echo a: b", mono: true });
    expect(parts("execute", "git commit -m 'fix: x'")).toEqual({ name: null, detail: "git commit -m 'fix: x'", mono: true });
  });

  it("splits a command only on its own tool's name or a known shell tool's", () => {
    // A raw command (Codex, ACP) that starts with a capitalised word.
    expect(parts("execute", "Note: foo")).toEqual({ name: null, detail: "Note: foo", mono: true });
    expect(parts("execute", "Note: foo", "run_command")).toEqual({ name: null, detail: "Note: foo", mono: true });
    // Claude's title, from a row that predates its native name.
    expect(parts("execute", "PowerShell: Get-ChildItem")).toEqual({ name: null, detail: "Get-ChildItem", mono: true });
    expect(parts("execute", "Bash: ls", "run_command")).toEqual({ name: null, detail: "Bash: ls", mono: true });
  });

  it("keeps an unnamed title as one line, in prose unless it is a command", () => {
    expect(parts("other", "list_issues (github)")).toEqual({ name: null, detail: "list_issues (github)", mono: false });
    expect(toolTitleParts({ tool: "other", title: "chimaera.workspace_agents" }, "Listed agents")).toEqual({
      name: null,
      detail: "Listed agents",
      mono: false,
    });
  });
});

describe("toolChangeSize", () => {
  const edit = (old_text: string, new_text: string, status = "completed") => ({
    status,
    content: { kind: "diff", path: "a.ts", old_text, new_text },
  });

  it("sums the finished edits of a run, batches included", () => {
    const tools = [
      edit("a\nb\n", "a\nB\nc\n"),
      { status: "completed", content: { kind: "output", text: "ok" } },
      {
        status: "completed",
        content: {
          kind: "batch",
          diffs: [
            { kind: "diff", old_text: "", new_text: "x\ny\n" },
            { kind: "output", text: "not a diff" },
            { kind: "diff", old_text: "gone\n", new_text: "" },
          ],
        },
      },
    ];
    expect(toolChangeSize(tools)).toEqual({ added: 4, removed: 2 });
  });

  it("counts nothing a call has not done yet, failed to do, or was denied", () => {
    expect(toolChangeSize([edit("a\n", "b\n", "in_progress"), edit("a\n", "b\n", "failed")])).toBeNull();
    expect(toolChangeSize([edit("a\n", "b\n", "pending")])).toBeNull();
    // An ACP agent may report a rejected edit `completed`.
    expect(toolChangeSize([{ ...edit("a\n", "b\n"), denied: true }])).toBeNull();
  });

  it("leaves out a diff whose size it cannot know exactly", () => {
    // Cut to fit: its lines are not all there.
    const cut = { status: "completed", content: { kind: "diff", old_text: "a\n", new_text: "b\n", truncated: true } };
    // No old text: a whole-file write that may have replaced a file, or
    // hunks carried in the new text alone.
    const whole = { status: "completed", content: { kind: "diff", old_text: null, new_text: "x\ny\n" } };
    expect(toolChangeSize([cut])).toBeNull();
    expect(toolChangeSize([whole])).toBeNull();
    // Beside an exact one, the run shows the exact one alone.
    expect(toolChangeSize([cut, whole, edit("a\n", "b\n")])).toEqual({ added: 1, removed: 1 });
    const batch = { status: "completed", content: { kind: "batch", diffs: [whole.content, edit("", "n\n").content] } };
    expect(toolChangeSize([batch])).toEqual({ added: 1, removed: 0 });
  });

  it("is null without diffs or when nothing changed", () => {
    expect(toolChangeSize([])).toBeNull();
    expect(toolChangeSize([{ status: "completed", content: null }])).toBeNull();
    expect(toolChangeSize([edit("same\n", "same\n")])).toBeNull();
  });

  it("diffs a content object once", () => {
    const tool = edit("a\n", "b\n");
    const first = toolChangeSize([tool]);
    // Mutating in place is not how the reducer updates a diff; the cache
    // answers from the first read.
    tool.content.new_text = "b\nc\n";
    expect(toolChangeSize([tool])).toEqual(first);
  });
});

describe("cross-provider step labels and activity spans", () => {
  it("humanizes read/edit/search/execute/agent calls for Codex and ACP without descriptions", () => {
    expect(
      stepLabel(tool("read", { status: "in_progress", locations: ["/repo/web-ui/src/ChatView.svelte"] }), true),
    ).toBe("Reading ChatView.svelte");
    expect(
      stepLabel(tool("edit", { locations: ["/repo/a.ts", "/repo/b.ts"] }), false),
    ).toBe("Edited a.ts +1");
    expect(
      stepLabel(tool("search", { status: "in_progress", title: "Grep: foldSpans" }), true),
    ).toBe("Searching foldSpans");
    expect(
      stepLabel(tool("execute", { status: "in_progress", title: 'Bash: cd "/tmp/ws" && cargo test -p chimaera' }), true),
    ).toBe("Running cargo test -p chimaera");
    expect(
      stepLabel(tool("agent", { status: "in_progress", title: "Agent: Audit security" }), true),
    ).toBe("Running agent “Audit security”");
    // Bare driver names before enrichment must not stutter ("Reading Read").
    expect(stepLabel(tool("read", { status: "in_progress", title: "Read" }), true)).toBe("Reading a file");
    expect(stepLabel(tool("edit", { status: "in_progress", title: "Write" }), true)).toBe("Editing a file");
    expect(stepLabel(tool("search", { status: "in_progress", title: "Grep" }), true)).toBe("Searching");
    expect(stepLabel(tool("execute", { status: "in_progress", title: "Bash" }), true)).toBe("Running a command");
    expect(stepLabel(tool("agent", { status: "in_progress", title: "Agent" }), true)).toBe("Running an agent");
    expect(stepLabel(tool("fetch", { status: "in_progress", title: "Fetch" }), true)).toBe("Fetching a page");
  });

  it("prefers Claude Bash descriptions and settled summaries when present", () => {
    expect(
      stepLabel(
        tool("execute", {
          status: "in_progress",
          title: "rg foo",
          nativeInput: { description: "Locating the notify code" },
        }),
        true,
      ),
    ).toBe("Locating the notify code");
    expect(
      stepLabel(tool("read", { summary: "Read auth modules", locations: ["/repo/a.ts"] }), false),
    ).toBe("Read auth modules");
  });

  it("measures combined thought + tool spans live and settled", () => {
    const items = [
      { startedAtMs: 1_000, endedAtMs: 5_000 },
      { startedAtMs: 5_000, endedAtMs: 12_000 },
    ];
    expect(activitySpanMs(items, 50_000, false)).toBe(11_000);
    expect(activitySpanMs([{ startedAtMs: 1_000, live: true }], 9_000, true)).toBe(8_000);
  });
});
