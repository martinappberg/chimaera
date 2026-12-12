/** macOS shells expect Option+Left/Right to send readline's Meta-b/f.
 * xterm 6 sends CSI 1;3D/C instead, which stock remote Bash may insert as
 * literal D/C. Keep full-screen TUIs and application-cursor mode on xterm's
 * native encoding, as well as every other modifier and Option character. */
export function wordNavigationInput(
  event: Pick<KeyboardEvent, "type" | "key" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey" | "isComposing">,
  mac: boolean,
  buffer: "normal" | "alternate",
  applicationCursorKeys: boolean,
): string | null {
  if (
    !mac || event.type !== "keydown" || event.isComposing ||
    !event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
    buffer !== "normal" || applicationCursorKeys
  ) return null;
  if (event.key === "ArrowLeft") return "\x1bb";
  if (event.key === "ArrowRight") return "\x1bf";
  return null;
}

export type TerminalPlatform = "mac" | "windows" | "other";

/** Whether `event` is the terminal's paste chord on `platform`. xterm turns
 * Ctrl+V into ^V (0x16) and cancels the key, so no `paste` event fires and
 * the clipboard never reaches a TUI or `cmd.exe` (PowerShell only seemed to
 * work because PSReadLine binds ^V and reads the clipboard itself). The
 * caller lets the browser's own paste run instead, which goes through
 * xterm's paste path (bracketed paste) and the terminal's paste listeners.
 *
 * Windows: Ctrl+V and Ctrl+Shift+V, Windows Terminal's defaults. Elsewhere
 * off macOS: Ctrl+Shift+V only; bare Ctrl+V stays ^V (quoted insert), as in
 * Linux terminals. macOS: none, since Cmd+V is the browser's own paste and
 * Ctrl+V is ^V there. The key typed decides when it is a Latin letter (Dvorak
 * types "v" on another key), else the key's place, for non-Latin layouts.
 * AltGr (Ctrl+Alt) and composition never paste. */
export function pasteChord(
  event: Pick<KeyboardEvent, "type" | "key" | "code" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey" | "isComposing">,
  platform: TerminalPlatform,
): boolean {
  if (
    platform === "mac" || event.type !== "keydown" || event.isComposing ||
    !event.ctrlKey || event.altKey || event.metaKey
  ) return false;
  const v = /^[a-z]$/i.test(event.key) ? event.key.toLowerCase() === "v" : event.code === "KeyV";
  return v && (event.shiftKey || platform === "windows");
}

/** Whether `event` copies the terminal's selection on `platform`; the caller
 * acts only when there is one, so with none the keys reach the shell.
 *
 * macOS: Cmd+C. Elsewhere: Ctrl+Shift+C. Windows also takes bare Ctrl+C, as
 * Windows Terminal does: with a selection it copies (the caller then clears
 * the selection, so the next Ctrl+C interrupts); with none it stays ^C. A
 * selection is never the shell's, so no interrupt is lost to it. The letter
 * typed decides, else the key's place, as for paste. */
export function copyChord(
  event: Pick<KeyboardEvent, "type" | "key" | "code" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey" | "isComposing">,
  platform: TerminalPlatform,
): boolean {
  if (event.type !== "keydown" || event.isComposing || event.altKey) return false;
  const c = /^[a-z]$/i.test(event.key) ? event.key.toLowerCase() === "c" : event.code === "KeyC";
  if (!c) return false;
  if (platform === "mac") return event.metaKey && !event.ctrlKey;
  if (event.metaKey || !event.ctrlKey) return false;
  return event.shiftKey || platform === "windows";
}
