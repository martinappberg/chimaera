import { describe, expect, it } from "vitest";
import { buildIndex, gitInstallAdvice, repoForPath, type GitEntry, type GitEnv, type GitRepo, type GitStatus } from "./git";

function entry(path: string): GitEntry {
  return {
    path,
    rel: path,
    orig: null,
    orig_rel: null,
    x: " ",
    y: "M",
    staged: false,
    unstaged: true,
    untracked: false,
    conflicted: false,
  } as GitEntry;
}

function status(toplevel: string, paths: string[]): GitStatus {
  return { repo: true, toplevel, entries: paths.map(entry) } as unknown as GitStatus;
}

function repo(path: string, kind: GitRepo["kind"] = "nested"): GitRepo {
  return { path, rel: null, kind, submodule: false, parent: null, branch: null } as GitRepo;
}

describe("git folder rollup", () => {
  it("marks every ancestor up to the repository, never the filesystem root (Unix)", () => {
    const idx = buildIndex(status("/w", ["/w/a/b/c.txt"]), new Map(), []);
    expect([...idx.dirs.keys()].sort()).toEqual(["/w", "/w/a", "/w/a/b"]);
  });

  it("does the same on a Windows daemon's drive paths, never naming the drive", () => {
    const idx = buildIndex(status("C:/w", ["C:/w/a/b/c.txt"]), new Map(), []);
    expect([...idx.dirs.keys()].sort()).toEqual(["C:/w", "C:/w/a", "C:/w/a/b"]);
    const top = buildIndex(status("C:/", ["C:/a/b.txt"]), new Map(), []);
    expect([...top.dirs.keys()]).toEqual(["C:/a"]);
  });
});

describe("repoForPath", () => {
  const repos = [repo("/w", "root"), repo("/w/sub"), repo("C:/w", "root"), repo("C:/w/sub")];

  it("picks the innermost repository holding the path", () => {
    expect(repoForPath(repos, "/w/sub/x.rs")?.path).toBe("/w/sub");
    expect(repoForPath(repos, "/w/subway/x.rs")?.path).toBe("/w");
    expect(repoForPath(repos, "C:/w/sub/x.rs")?.path).toBe("C:/w/sub");
    expect(repoForPath(repos, "C:/w/subway/x.rs")?.path).toBe("C:/w");
    expect(repoForPath(repos, "D:/w/x.rs")).toBeNull();
    expect(repoForPath(repos, "C:/w")?.path).toBe("C:/w");
  });
});

describe("gitInstallAdvice", () => {
  const env = (extra: Partial<GitEnv>): GitEnv => ({
    ok: false,
    path: "git",
    source: "path",
    version: null,
    raw: null,
    min: "2.15",
    ...extra,
  });

  it("follows the daemon's host", () => {
    const mac = gitInstallAdvice(
      env({ install: { host: "macos", command: "xcode-select --install", url: "https://git-scm.com/downloads/mac", clt_missing: true, modules: false } }),
    );
    expect(mac).toEqual({ host: "macos", command: "xcode-select --install", url: "https://git-scm.com/downloads/mac", cltMissing: true, modules: false });
    const linux = gitInstallAdvice(env({ install: { host: "linux", command: null, url: "https://git-scm.com/downloads/linux", modules: true } }));
    expect(linux.command).toBeNull();
    expect(linux.modules).toBe(true);
    expect(linux.cltMissing).toBe(false);
  });

  it("drops a link that isn't https", () => {
    expect(gitInstallAdvice(env({ install: { host: "linux", url: "javascript:alert(1)" } })).url).toBeNull();
  });

  it("keeps an older daemon's advice", () => {
    expect(gitInstallAdvice(env({ windows: true })).command).toBe("winget install --id Git.Git -e");
    expect(gitInstallAdvice(env({ windows: false }))).toMatchObject({ host: "unknown", modules: true, command: null });
    expect(gitInstallAdvice(null).host).toBe("unknown");
  });
});
