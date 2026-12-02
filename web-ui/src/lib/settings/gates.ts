/**
 * Settings rows that only mean something while a feature is on. The Mastermind
 * is retired from the UI behind `mastermind.enabled` (default off) with its
 * code kept, so its shortcut row is hidden with it; the switch itself always
 * shows, or there would be no way to turn it back on.
 */
export function settingRowHidden(id: string, mastermindEnabled: boolean): boolean {
  return !mastermindEnabled && id === "keys.mastermind";
}
