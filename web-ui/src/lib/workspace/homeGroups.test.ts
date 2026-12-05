import { describe, expect, it } from "vitest";

import type { ClusterHostInfo, HostStatus } from "../net/native";
import { isSchedulerRow, splitHosts, splitWorkspaces, type LiveCount } from "./homeGroups";

describe("splitWorkspaces", () => {
  const ws = ["a", "b", "c", "d"].map((id) => ({ id }));

  it("puts live and needs-you workspaces first, keeping order within each group", () => {
    const live = new Map<string, LiveCount>([
      ["b", { live: 1, attn: 1 }],
      ["d", { live: 2, attn: 0 }],
      ["c", { live: 0, attn: 0 }],
    ]);
    const { active, idle } = splitWorkspaces(ws, live);
    expect(active.map((w) => w.id)).toEqual(["b", "d"]);
    expect(idle.map((w) => w.id)).toEqual(["a", "c"]);
  });

  it("counts an approval alone as active", () => {
    const { active } = splitWorkspaces(ws, new Map([["a", { live: 0, attn: 1 }]]));
    expect(active.map((w) => w.id)).toEqual(["a"]);
  });

  it("leaves everything idle with no live sessions", () => {
    const { active, idle } = splitWorkspaces(ws, new Map());
    expect(active).toEqual([]);
    expect(idle).toHaveLength(4);
  });
});

describe("splitHosts", () => {
  const sched = (login_serve = false): ClusterHostInfo => ({
    scheduler: "slurm",
    login_serve,
    login_daemon: null,
  });
  const host = (alias: string, status: HostStatus, cluster: ClusterHostInfo | null = null) => ({
    alias,
    status,
    cluster,
  });
  const none = () => false;

  it("splits by connection, keeping the saved order", () => {
    const hosts = [
      host("a", "disconnected"),
      host("b", "connected"),
      host("c", "error"),
      host("d", "connecting"),
    ];
    const { up, down } = splitHosts(hosts, none, none);
    expect(up.map((h) => h.alias)).toEqual(["b", "d"]);
    expect(down.map((h) => h.alias)).toEqual(["a", "c"]);
  });

  it("counts a connect flow in flight as up", () => {
    const { up } = splitHosts([host("a", "disconnected")], (a) => a === "a", none);
    expect(up.map((h) => h.alias)).toEqual(["a"]);
  });

  it("puts a scheduler cluster up only while a job runs", () => {
    const hosts = [host("s1", "cluster", sched()), host("s2", "cluster", sched())];
    const { up, down } = splitHosts(hosts, none, (a) => a === "s2");
    expect(up.map((h) => h.alias)).toEqual(["s2"]);
    expect(down.map((h) => h.alias)).toEqual(["s1"]);
  });

  it("ignores running jobs on a login-node cluster: its tunnel decides", () => {
    const login = host("l", "disconnected", sched(true));
    expect(isSchedulerRow(login)).toBe(false);
    const { down } = splitHosts([login], none, () => true);
    expect(down.map((h) => h.alias)).toEqual(["l"]);
  });

  it("treats a bare cluster status as a scheduler row", () => {
    expect(isSchedulerRow(host("x", "cluster"))).toBe(true);
    expect(isSchedulerRow(host("x", "disconnected"))).toBe(false);
  });
});
