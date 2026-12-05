/**
 * Settings rows that only mean something while a feature is on. The Mastermind
 * is retired from the UI behind `mastermind.enabled` (default off) with its
 * code kept: while it is off Settings shows neither its switch nor its
 * shortcut row (the maintainer, 2026-12-04: "should not be a setting"). The
 * key still works from the daemon's settings file, and a workspace that has
 * it on keeps both rows, so it can be switched off here.
 */
export function settingRowHidden(id: string, mastermindEnabled: boolean): boolean {
  return !mastermindEnabled && (id === "keys.mastermind" || id === "mastermind.enabled");
}
