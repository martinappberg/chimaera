import { describe, expect, it } from "vitest";

import type { ShellFlavor } from "../shared/shell";
import { deliverRun } from "./runCommand";
import { fenceFamily, runFit } from "./runFit";

const POSIX_SHELLS = ["bash", "zsh", "fish", "sh"] as const;

describe("fenceFamily", () => {
  it("names the interpreter a fence asks for", () => {
    expect(fenceFamily("PowerShell")).toBe("powershell");
    expect(fenceFamily("pwsh")).toBe("powershell");
    expect(fenceFamily("bat")).toBe("cmd");
    expect(fenceFamily("bash")).toBe("posix");
    expect(fenceFamily("sbatch")).toBe("posix");
    for (const l of ["sh", "shell", "console", "terminal"]) expect(fenceFamily(l), l).toBe("generic");
    for (const l of ["", "python", "json"]) expect(fenceFamily(l), l).toBeNull();
  });
});

describe("runFit", () => {
  it("runs a block in the shell it names", () => {
    expect(runFit("powershell", "powershell").ok).toBe(true);
    expect(runFit("cmd", "cmd").ok).toBe(true);
    for (const shell of POSIX_SHELLS) expect(runFit("bash", shell).ok, shell).toBe(true);
  });

  it("refuses a PowerShell block anywhere but PowerShell, an unknown shell included", () => {
    for (const shell of [...POSIX_SHELLS, "cmd", null] as const) expect(runFit("pwsh", shell).ok, String(shell)).toBe(false);
  });

  it("refuses a cmd block anywhere but cmd.exe", () => {
    for (const shell of [...POSIX_SHELLS, "powershell", null] as const) expect(runFit("bat", shell).ok, String(shell)).toBe(false);
  });

  it("runs a POSIX block in every shell, PowerShell, cmd.exe and an unknown one included", () => {
    for (const l of ["bash", "zsh", "fish", "sbatch"]) {
      // Agents on Windows write simple commands as `bash` blocks.
      expect(runFit(l, "powershell").ok, l).toBe(true);
      expect(runFit(l, "cmd").ok, l).toBe(true);
      // tcsh or nu on a Mac or Linux host: no flavor, and it ran there before.
      expect(runFit(l, null).ok, l).toBe(true);
    }
  });

  it("runs a generic block in every shell", () => {
    for (const shell of [...POSIX_SHELLS, "powershell", "cmd", null] as const) {
      for (const l of ["sh", "shell", "console"]) expect(runFit(l, shell).ok, `${l} ${shell}`).toBe(true);
    }
  });

  it("never runs a block with no language", () => {
    expect(runFit("", "bash").ok).toBe(false);
  });

  it("says what the block is and what the terminal runs", () => {
    expect(runFit("powershell", "bash", true)).toEqual({
      ok: false,
      message: "This is a PowerShell command and the terminal runs Git Bash. Nothing was run.",
    });
    expect(runFit("bat", "powershell", true)).toEqual({
      ok: false,
      message: "This is a cmd.exe command and the terminal runs PowerShell. Nothing was run.",
    });
    expect(runFit("ps1", null)).toEqual({
      ok: false,
      message: "This is a PowerShell command and the terminal's shell is not known. Nothing was run.",
    });
  });
});

/** One queued run, as App's `runOnce` hands it to the terminal it picked. */
function run(lang: string, shell: ShellFlavor | null, reuse = false) {
  const sent: string[] = [];
  const refused: string[] = [];
  const typed = deliverRun({
    lang,
    input: "Get-ChildItem\r",
    shell,
    windows: true,
    reuse,
    send: (t) => sent.push(t),
    refuse: (m) => refused.push(m),
  });
  return { typed, sent, refused };
}

describe("deliverRun", () => {
  it("a changed default: the button was drawn for PowerShell, the new terminal runs Git Bash", () => {
    // The newest live terminal was PowerShell, so the block got a Run button;
    // the default is Git Bash now, and the new terminal says so.
    expect(runFit("powershell", "powershell").ok).toBe(true);
    const r = run("powershell", "bash");
    expect(r.typed).toBe(false);
    expect(r.sent).toEqual([]);
    expect(r.refused).toEqual(["This is a PowerShell command and the terminal runs Git Bash. Nothing was run."]);
  });

  it("a busy prior terminal: the new terminal started with another shell", () => {
    // The chat's PowerShell terminal is busy, so a new one opens with cmd.exe.
    const r = run("pwsh", "cmd");
    expect(r.sent).toEqual([]);
    expect(r.refused).toHaveLength(1);
  });

  it("an unknown shell gets no PowerShell, and keeps a bash block", () => {
    expect(run("powershell", null).sent).toEqual([]);
    expect(run("bash", null).sent).toEqual(["Get-ChildItem\r"]);
  });

  it("a matching shell is typed into, a reused prompt cleared first", () => {
    const fresh = run("powershell", "powershell");
    expect(fresh.typed).toBe(true);
    expect(fresh.sent).toEqual(["Get-ChildItem\r"]);
    expect(fresh.refused).toEqual([]);
    expect(run("powershell", "powershell", true).sent).toEqual(["\x1b[F\x1b[1;5HGet-ChildItem\r"]);
    expect(run("bash", "zsh", true).sent).toEqual(["\x15Get-ChildItem\r"]);
  });

  it("sends nothing for any incompatible pair", () => {
    const shells = [...POSIX_SHELLS, "powershell", "cmd", null] as const;
    for (const lang of ["powershell", "cmd", "bash", "zsh", "fish", "sbatch", "sh", "console", ""]) {
      for (const shell of shells) {
        const r = run(lang, shell);
        if (runFit(lang, shell).ok) expect(r.sent, `${lang} ${shell}`).toHaveLength(1);
        else {
          expect(r.sent, `${lang} ${shell}`).toEqual([]);
          expect(r.refused, `${lang} ${shell}`).toHaveLength(1);
        }
      }
    }
  });
});
