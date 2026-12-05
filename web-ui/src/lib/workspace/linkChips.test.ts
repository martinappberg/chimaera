import { describe, expect, it, vi } from "vitest";
import type { LinkCtrl } from "./agentLinks";
import { changedFilesLabel, sessionLinkChips, type LinkChipContext } from "./linkChips";
import type { Session } from "./sessions";

function session(id: string, kind: "agent" | "shell", more: Partial<Session> = {}): Session {
  return { id, name: id, alive: true, workspace_id: "w", kind, ...more } as Session;
}

function ctrl(labels: Record<string, string> = {}): LinkCtrl {
  return {
    reveal: vi.fn(),
    link: vi.fn(),
    unlink: vi.fn(),
    linkBrowser: vi.fn(),
    unlinkBrowser: vi.fn(),
    revealBrowser: vi.fn(),
    browserLabel: (tab) => labels[tab] ?? null,
  };
}

function context(sessions: Session[], more: Partial<LinkChipContext> = {}): LinkChipContext {
  return {
    sessions: new Map(sessions.map((s) => [s.id, s])),
    names: new Map(),
    links: new Map(),
    browserLinks: new Map(),
    browserTitles: new Map(),
    browserDrive: new Map(),
    linkCtrl: ctrl(),
    paneId: "p1",
    ...more,
  };
}

describe("sessionLinkChips", () => {
  const agent = session("agent-1", "agent");

  it("has nothing for no session, or one that holds and is held by nothing", () => {
    expect(sessionLinkChips(null, context([]))).toEqual([]);
    expect(sessionLinkChips(agent, context([agent]))).toEqual([]);
    expect(sessionLinkChips(session("sh", "shell"), context([]))).toEqual([]);
  });

  it("lists an agent's terminals, each with what it is doing", () => {
    const sessions = [
      agent,
      session("idle", "shell", { phase: "ready" }),
      session("busy", "shell", { phase: "running" }),
      session("exec", "shell", { exec_stage: "executing" }),
      session("queued", "shell", { exec_stage: "queued" }),
      session("dead", "shell", { alive: false }),
      session("other", "shell"),
    ];
    const links = new Map([
      ["idle", agent.id],
      ["busy", agent.id],
      ["exec", agent.id],
      ["queued", agent.id],
      ["dead", agent.id],
      ["other", "agent-2"],
    ]);
    const chips = sessionLinkChips(agent, context(sessions, { links, names: new Map([["idle", "build"]]) }));
    expect(chips.map((c) => [c.label, c.kind, c.state])).toEqual([
      ["build", "terminal", "ready"],
      ["busy", "terminal", "busy"],
      ["exec", "terminal", "exec"],
      ["queued", "terminal", "queued"],
      ["dead", "terminal", "quiet"],
    ]);
    expect(new Set(chips.map((c) => c.key)).size).toBe(chips.length);
    expect(new Set(chips.map((c) => c.hue)).size).toBe(1);
  });

  it("opens and ends a terminal link through the pane's controller", () => {
    const linkCtrl = ctrl();
    const [chip] = sessionLinkChips(agent, context([agent, session("t", "shell")], { links: new Map([["t", agent.id]]), linkCtrl }));
    chip.open();
    chip.close();
    expect(linkCtrl.reveal).toHaveBeenCalledWith("t", "p1");
    expect(linkCtrl.unlink).toHaveBeenCalledWith("t");
  });

  it("lists the browser panes this window holds, by page title, and skips one held elsewhere", () => {
    const linkCtrl = ctrl({ here: "localhost:8888", untitled: "localhost:3000" });
    const chips = sessionLinkChips(agent, context([agent], {
      browserLinks: new Map([["here", agent.id], ["untitled", agent.id], ["elsewhere", agent.id], ["theirs", "agent-2"]]),
      browserTitles: new Map([["here", "JupyterLab"]]),
      browserDrive: new Map([["here", { driving: true }], ["untitled", { driving: true, paused: true }]]),
      linkCtrl,
    }));
    expect(chips.map((c) => [c.label, c.kind, c.state])).toEqual([
      ["JupyterLab", "browser", "exec"],
      ["localhost:3000", "browser", "queued"],
    ]);
    chips[0].open();
    chips[0].close();
    expect(linkCtrl.revealBrowser).toHaveBeenCalledWith("here");
    expect(linkCtrl.unlinkBrowser).toHaveBeenCalledWith("here");
  });

  it("gives a linked terminal the way back to its agent", () => {
    const shell = session("t", "shell");
    const linkCtrl = ctrl();
    const chips = sessionLinkChips(shell, context([agent, shell], { links: new Map([["t", agent.id]]), names: new Map([[agent.id, "review"]]), linkCtrl }));
    expect(chips.map((c) => [c.label, c.kind, c.state])).toEqual([["review", "agent", null]]);
    chips[0].open();
    chips[0].close();
    expect(linkCtrl.reveal).toHaveBeenCalledWith(agent.id, "p1");
    expect(linkCtrl.unlink).toHaveBeenCalledWith("t");
  });
});

describe("changedFilesLabel", () => {
  it("counts in words", () => {
    expect(changedFilesLabel(1)).toBe("1 file");
    expect(changedFilesLabel(23)).toBe("23 files");
  });
});
