import { describe, expect, it } from "vitest";

import { commandText, isShellFence, lineClear, runShellAt, terminalInput } from "./runCommand";

describe("isShellFence", () => {
  it("takes the fences a shell reads, and nothing else", () => {
    for (const l of ["bash", "sh", "zsh", "console", "shell-session", "sbatch", "Shell"]) expect(isShellFence(l), l).toBe(true);
    for (const l of ["", "python", "r", "text", "powershell", "cmd", "json"]) expect(isShellFence(l), l).toBe(false);
  });

  it("takes PowerShell and cmd fences only where Run types into a Windows shell", () => {
    for (const l of ["powershell", "PowerShell", "pwsh", "ps1", "ps", "cmd", "bat", "batch"]) {
      expect(isShellFence(l, "windows"), l).toBe(true);
      expect(isShellFence(l, "posix"), l).toBe(false);
    }
    for (const l of ["bash", "sh", "console"]) expect(isShellFence(l, "windows"), l).toBe(true);
    for (const l of ["python", "json", ""]) expect(isShellFence(l, "windows"), l).toBe(false);
  });
});

describe("runShellAt / lineClear", () => {
  it("reads a drive or UNC root as a Windows host", () => {
    expect(runShellAt("C:/Users/me/proj")).toBe("windows");
    expect(runShellAt("//srv/share/proj")).toBe("windows");
    expect(runShellAt("/home/me/proj")).toBe("posix");
    expect(runShellAt("")).toBe("posix");
  });

  it("clears a POSIX line with Ctrl-U and a Windows one with End then Ctrl+Home", () => {
    expect(lineClear("posix")).toBe("\u0015");
    // PSReadLine's Windows mode binds no Ctrl-U: it would be typed in.
    expect(lineClear("windows")).toBe("\u001b[F\u001b[1;5H");
  });
});

describe("commandText", () => {
  it("keeps a plain block as written, trimmed", () => {
    expect(commandText("\ncd ~/proj\nsnakemake -n\n\n")).toBe("cd ~/proj\nsnakemake -n");
  });

  it("keeps only the prompted lines of a transcript, with their continuations", () => {
    const block = ["$ ls data", "a.fq b.fq", "$ sbatch --time=1:00:00 \\", "    run.sbatch", "Submitted batch job 42"].join("\n");
    expect(commandText(block)).toBe("ls data\nsbatch --time=1:00:00 \\\n    run.sbatch");
  });

  it("drops control characters and turns tabs into spaces", () => {
    expect(commandText("echo\thi\u001b[31m\u0007\r\n")).toBe("echo  hi[31m");
    expect(commandText("a\u0000b\u009bc")).toBe("abc");
  });

  it("yields nothing for an empty block", () => {
    expect(commandText("  \n ")).toBe("");
  });

  it("runs nothing from a console block that holds only output", () => {
    expect(commandText("error: no such file\nexit 1", "console")).toBe("");
    expect(commandText("$ ls\nfile", "console")).toBe("ls");
    // The same lines in a bash fence are commands.
    expect(commandText("make\nmake install", "bash")).toBe("make\nmake install");
  });

  it("drops the continuation prompt a pasted transcript keeps", () => {
    // `> b` typed as is would redirect into a file named b.
    expect(commandText("$ echo a \\\n> b\na b")).toBe("echo a \\\nb");
  });

  it("keeps a heredoc body, without its prompts, through its end marker", () => {
    const block = ["$ cat <<EOF > notes.txt", "> one", "heredoc> two", "> EOF", "$ wc -l notes.txt", "2 notes.txt"].join("\n");
    expect(commandText(block)).toBe("cat <<EOF > notes.txt\none\ntwo\nEOF\nwc -l notes.txt");
    // Arithmetic is not a heredoc: the output line after it stays out.
    expect(commandText("$ echo $((1<<x))\n2")).toBe("echo $((1<<x))");
  });

  it("refuses a block with bidi controls and drops zero-width characters", () => {
    expect(commandText("echo safe \u202e;fr- mr\u202c")).toBe("");
    expect(commandText("ec\u200bho ok\ufeff")).toBe("echo ok");
  });
});

describe("terminalInput", () => {
  it("types each line with Enter after it", () => {
    expect(terminalInput("ls")).toBe("ls\r");
    expect(terminalInput("cd x\nmake")).toBe("cd x\rmake\r");
    expect(terminalInput("")).toBe("");
  });
});
