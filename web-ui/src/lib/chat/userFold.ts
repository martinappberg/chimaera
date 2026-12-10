/**
 * A long message of the user's own folds to its first lines (`UserFold`).
 * The numbers live here so the height model (`heightModel.ts`) weighs an
 * unmounted message the way its row will draw.
 */

/** Lines a folded message shows. */
export const USER_FOLD_LINES = 10;
/** A message folds only when it runs this many lines past that: hiding two
 *  lines behind a one-line control would save nothing. */
export const USER_FOLD_SLACK = 4;

/** What `lines` of a user's message weigh once folded: the lines shown and
 *  the control under them. */
export function foldedLines(lines: number): number {
  return lines > USER_FOLD_LINES + USER_FOLD_SLACK ? USER_FOLD_LINES + 1.5 : lines;
}
