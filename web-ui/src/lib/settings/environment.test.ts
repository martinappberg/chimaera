import { describe, expect, it, vi } from "vitest";

const api = vi.hoisted(() => vi.fn());
vi.mock("../net/api", () => ({ api, ApiError: class extends Error {} }));

import { baselinesAfterSave, getEnvironment, patchEnvironment, planEnvironmentSave } from "./environment";

const saved = { host: "ml bcftools", workspace: "micromamba activate env" };

describe("planEnvironmentSave", () => {
  it("leaves an unchanged scope out so another window's save survives", () => {
    const plan = planEnvironmentSave({ ...saved, workspace: "export FOO=bar" }, saved, "ws1");
    expect(plan?.patch).toEqual({ workspaces: { ws1: { text: "export FOO=bar" } } });
    expect(plan?.patch).not.toHaveProperty("host");
  });

  it("sends an emptied scope as null, deleting it", () => {
    const plan = planEnvironmentSave({ ...saved, host: "  \n" }, saved, "ws1");
    expect(plan?.patch).toEqual({ host: null });
  });

  it("sends both scopes when both changed", () => {
    const plan = planEnvironmentSave({ host: "a", workspace: "" }, saved, "ws1");
    expect(plan?.patch).toEqual({ host: { text: "a" }, workspaces: { ws1: null } });
  });

  it("plans no request when nothing changed", () => {
    expect(planEnvironmentSave(saved, saved, "ws1")).toBeNull();
  });

  it("ignores the workspace editor in a window without a workspace", () => {
    expect(planEnvironmentSave({ ...saved, workspace: "x" }, saved, null)).toBeNull();
  });

  it("keeps edits typed while the save was pending unsaved", () => {
    const plan = planEnvironmentSave({ ...saved, host: "ml samtools" }, saved, "ws1");
    expect(plan).not.toBeNull();
    // The editor moved on before the PATCH answered.
    const editors = { ...saved, host: "ml samtools\nml htslib" };
    const after = baselinesAfterSave(saved, plan!);
    expect(after).toEqual({ ...saved, host: "ml samtools" });
    expect(planEnvironmentSave(editors, after, "ws1")?.patch).toEqual({
      host: { text: "ml samtools\nml htslib" },
    });
  });
});

describe("patchEnvironment", () => {
  it("PATCHes the scoped body as-is, null deletions included", async () => {
    api.mockResolvedValue(new Response(null, { status: 204 }));
    await patchEnvironment({ workspaces: { ws1: null } });
    expect(api).toHaveBeenCalledWith(
      "/environment",
      expect.objectContaining({ method: "PATCH", body: '{"workspaces":{"ws1":null}}' }),
    );
  });
});

describe("getEnvironment", () => {
  it("reads the map and the shell the daemon runs it as", async () => {
    api.mockResolvedValue(
      Response.json({ host: { text: "$env:A = 1" }, workspaces: { w: { text: "conda activate x" } }, shell: "powershell" }),
    );
    expect(await getEnvironment()).toEqual({
      map: { host: { text: "$env:A = 1" }, workspaces: { w: { text: "conda activate x" } } },
      shell: "powershell",
    });
  });

  it("takes a daemon that names no shell for POSIX", async () => {
    api.mockResolvedValue(Response.json({ host: { text: "ml git" } }));
    expect(await getEnvironment()).toEqual({ map: { host: { text: "ml git" } }, shell: "posix" });
    api.mockResolvedValue(Response.json({ shell: "fish" }));
    const plain = await getEnvironment();
    expect(plain.shell).toBe("posix");
    expect(plain.notRun).toBeUndefined();
  });

  it("carries the daemon's reason when no prelude runs on its host", async () => {
    const reason = "This computer's PowerShell policy allows only signed scripts, so the environment setup was not run.";
    api.mockResolvedValue(Response.json({ shell: "powershell", not_run: reason }));
    expect(await getEnvironment()).toEqual({ map: {}, shell: "powershell", notRun: reason });
  });
});
