/**
 * Live keybindings: the keys.ts action registry joined with the settings
 * store. Components call `keyHint()` for tooltip chords and App.svelte calls
 * `matchAction()` per keydown — both read the reactive settings, so a rebind
 * or modifier switch updates every surface immediately.
 */

import {
  ACTIONS,
  displayChord,
  matchChord,
  modLabel as modLabelFor,
  parseChord,
  paneMoveChord,
  type ActionId,
  type ArrowDir,
  type ModifierSetting,
  type ParsedChord,
} from "./keys";
import { getSetting, onSettingsChange } from "../settings/store.svelte";

/** The active base-modifier setting. */
export function modifierSetting(): ModifierSetting {
  return getSetting("keys.modifier");
}

/** The effective chord string for an action ("" = disabled). */
export function effectiveChord(id: ActionId): string {
  return getSetting(`keys.${id}` as "keys.closeView");
}

/** Tooltip label for an action's current chord ("" when disabled). */
export function keyHint(id: ActionId): string {
  const chord = effectiveChord(id);
  return chord === "" ? "" : displayChord(chord, modifierSetting());
}

/** Tooltip suffix like " (⌘E)" — empty when the action is unbound. */
export function keyHintSuffix(id: ActionId): string {
  const hint = keyHint(id);
  return hint === "" ? "" : ` (${hint})`;
}

/** Inline label for the base modifier ("⌘" / "Ctrl+Shift+"). */
export function activeModLabel(): string {
  return modLabelFor(modifierSetting());
}

/** Numbered pane focus uses the base modifier; carrying a tab adds its move layer. */
export function paneFocusHint(n: number): string {
  if (n < 1 || n > 9) return "";
  return displayChord(`Mod+${n}`, modifierSetting());
}

export function paneMoveHint(n: number): string {
  if (n < 1 || n > 9) return "";
  const setting = modifierSetting();
  return displayChord(paneMoveChord(n, setting), setting);
}

export interface ActionHit {
  id: ActionId;
  /** Which arrow fired, for arrow-set actions. */
  dir: ArrowDir | null;
}

interface CompiledAction {
  id: ActionId;
  parsed: ParsedChord;
}

let compiledActions: CompiledAction[] | null = null;
let hasUnmodifiedBinding = false;
onSettingsChange(() => {
  compiledActions = null;
});

function activeCompiledActions(): CompiledAction[] {
  if (compiledActions !== null) return compiledActions;
  const setting = modifierSetting();
  const list: CompiledAction[] = [];
  let unmodified = false;
  for (const action of ACTIONS) {
    const chord = effectiveChord(action.id as ActionId);
    if (chord === "") continue;
    const parsed = parseChord(chord, setting);
    if (parsed === null) continue;
    if (!parsed.meta && !parsed.ctrl && !parsed.alt) unmodified = true;
    list.push({ id: action.id as ActionId, parsed });
  }
  compiledActions = list;
  hasUnmodifiedBinding = unmodified;
  return list;
}

/**
 * Match a keydown against every bound action, registry order (first hit
 * wins on duplicate chords). Cached across keystrokes and invalidated when
 * settings change, with a fast exit for plain unmodified typing.
 */
export function matchAction(e: KeyboardEvent): ActionHit | null {
  const list = activeCompiledActions();
  if (!e.metaKey && !e.ctrlKey && !e.altKey && !hasUnmodifiedBinding) return null;
  for (const { id, parsed } of list) {
    const hit = matchChord(e, parsed);
    if (hit === null) continue;
    return { id, dir: hit === "hit" ? null : hit };
  }
  return null;
}

// --- capture handshake --------------------------------------------------------

/** True while a settings row is recording a chord — App's global handler
 *  stands down so the captured press doesn't also fire an action. */
let capturing = false;

export function setCapturing(v: boolean): void {
  capturing = v;
}

export function isCapturing(): boolean {
  return capturing;
}
