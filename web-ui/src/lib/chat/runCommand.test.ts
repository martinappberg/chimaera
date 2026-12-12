import { describe, expect, it } from "vitest";

import { commandText, isShellFence, lineClear, terminalInput } from "./runCommand";

describe("isShellFence", () => {
  it("takes the fences a shell reads, and nothing else", () => {
    for (const l of ["bash", "sh", "zsh", "console", "shell-session", "sbatch", "Shell"]) expect(isShellFence(l), l).toBe(true);
    for (const l of ["", "python", "r", "text", "powershell", "cmd", "json"]) expect(isShellFence(l), l).toBe(false);
  });

  it("takes PowerShell fences only where Run types into PowerShell", () => {
    for (const l of ["powershell", "PowerShell", "pwsh", "ps1", "ps", "posh"]) {
      expect(isShellFence(l, "powershell"), l).toBe(true);
      for (const other of ["cmd", "bash", "zsh", "fish", "sh", null] as const) expect(isShellFence(l, other), `${l} ${other}`).toBe(false);
    }
  });

  it("takes cmd fences only where Run types into cmd.exe", () => {
    for (const l of ["cmd", "bat", "batch"]) {
      expect(isShellFence(l, "cmd"), l).toBe(true);
      for (const other of ["powershell", "bash", null] as const) expect(isShellFence(l, other), `${l} ${other}`).toBe(false);
    }
  });

  it("keeps generic fences runnable in every shell, Git Bash on a Windows host included", () => {
    for (const shell of ["powershell", "cmd", "bash", "zsh", "fish", "sh", null] as const) {
      for (const l of ["sh", "shell", "console"]) expect(isShellFence(l, shell), `${l} ${shell}`).toBe(true);
      for (const l of ["python", "json", ""]) expect(isShellFence(l, shell), `${l} ${shell}`).toBe(false);
    }
  });

  it("takes POSIX-shell fences in every shell", () => {
    for (const shell of ["bash", "zsh", "fish", "sh", "powershell", "cmd", null] as const) {
      expect(isShellFence("bash", shell), String(shell)).toBe(true);
    }
  });
});

describe("lineClear", () => {
  it("clears with Ctrl-U in every readline-style shell, Git Bash included", () => {
    for (const shell of ["bash", "zsh", "fish", "sh", null] as const) expect(lineClear(shell), String(shell)).toBe("\u0015");
  });

  it("clears PowerShell and cmd.exe with End then Ctrl+Home", () => {
    // PSReadLine's Windows mode binds no Ctrl-U: it would be typed in.
    expect(lineClear("powershell")).toBe("\u001b[F\u001b[1;5H");
    expect(lineClear("cmd")).toBe("\u001b[F\u001b[1;5H");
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
