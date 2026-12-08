/**
 * No-prompt ("Full access") permission-mode guards (#527):
 * - Identifies every agent's skip-permissions mode id so the UI warns once
 *   before entering it and never lands in it via Shift+Tab cycling.
 * - Keeps the warning text honest about whether the switch relaunches the
 *   session (launch-gated ACP agents: `agy acp`, `cursor-agent acp`).
 */

export const ACP_BYPASS_MODE = "bypass-permissions";

const NO_PROMPT_MODES = new Set([
  "full-access",
  "bypassPermissions",
  "always-approve",
  ACP_BYPASS_MODE,
]);

export function isNoPromptMode(id: string | null | undefined): boolean {
  return typeof id === "string" && NO_PROMPT_MODES.has(id);
}

export function isLaunchBypassMode(id: string | null | undefined): boolean {
  return id === ACP_BYPASS_MODE;
}

/**
 * Next mode for Shift+Tab cycling: skips no-prompt modes so keyboard cycling
 * never silently drops permission checks. When already in a no-prompt mode,
 * Shift+Tab steps back out to the first normal mode.
 */
export function nextCycledMode(
  modes: ReadonlyArray<{ id: string }>,
  currentMode: string | null,
): string | null {
  const normal = modes.filter((m) => !isNoPromptMode(m.id));
  if (normal.length === 0) return null;
  if (isNoPromptMode(currentMode)) return normal[0].id;
  const cur = normal.findIndex((m) => m.id === currentMode);
  const next = normal[(cur + 1) % normal.length];
  return next.id === currentMode ? null : next.id;
}

const STORAGE_KEY = "chimaera:confirmed-no-prompt-modes";
const memoryConfirmed = new Set<string>();

export function hasConfirmedNoPrompt(agentKind: string): boolean {
  if (memoryConfirmed.has(agentKind)) return true;
  try {
    const raw = sessionStorage.getItem(STORAGE_KEY);
    if (!raw) return false;
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) && parsed.includes(agentKind);
  } catch {
    return false;
  }
}

export function markConfirmedNoPrompt(agentKind: string): void {
  memoryConfirmed.add(agentKind);
  try {
    const raw = sessionStorage.getItem(STORAGE_KEY);
    const parsed = raw ? JSON.parse(raw) : [];
    const list: string[] = Array.isArray(parsed) ? parsed.filter((x) => typeof x === "string") : [];
    if (!list.includes(agentKind)) {
      list.push(agentKind);
      sessionStorage.setItem(STORAGE_KEY, JSON.stringify(list));
    }
  } catch {
    // Private/restricted storage falls back to memoryConfirmed.
  }
}

export function resetConfirmedNoPromptForTest(): void {
  memoryConfirmed.clear();
  try {
    sessionStorage.removeItem(STORAGE_KEY);
  } catch {
    // Ignore when unavailable.
  }
}

export interface NoPromptWarning {
  title: string;
  body: string;
  confirmLabel: string;
}

export function noPromptWarning(
  agentName: string,
  modeId: string,
  running: boolean,
): NoPromptWarning {
  const relaunches = isLaunchBypassMode(modeId);
  const parts: string[] = [
    `${agentName} will run file edits, shell commands, and tools in this chat without asking for permission.`,
  ];
  if (relaunches) {
    parts.push(
      running
        ? "This chat will relaunch with permissions skipped once the current turn ends."
        : "This chat will relaunch in place and resume this conversation.",
    );
  }
  parts.push("It applies to this chat only and is never saved as the default for new chats.");
  return {
    title: "Switch to Full access?",
    body: parts.join(" "),
    confirmLabel: "Switch to Full access",
  };
}
