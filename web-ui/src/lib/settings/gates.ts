/**
 * Settings rows that only mean something while a feature is on: with the
 * workspace assistant (`mastermind.enabled`, default on) switched off, its
 * shortcut row goes. The switch itself always shows, so it can come back.
 */
export function settingRowHidden(id: string, mastermindEnabled: boolean): boolean {
  return !mastermindEnabled && id === "keys.mastermind";
}
