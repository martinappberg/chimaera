/**
 * Whether a chat can take a message now: the one rule the chat's composer
 * and the dashboard's reply box share, so neither "sends" into a driver
 * that cannot read it. Blocked for a read-only (subagent) view, a session
 * that ended, degraded to its terminal or failed, and one still starting
 * while its agent's catalog says it is signed out (the first turn would be
 * a 401). A chat still starting otherwise takes a message (it queues).
 */
export function chatSendBlocked(
  store: { exited: unknown; degraded: boolean; fatalError: string | null; initialized: boolean },
  opts: { readOnly?: boolean; signInNeeded?: boolean } = {},
): boolean {
  const readOnly = opts.readOnly === true;
  const signInFirst =
    opts.signInNeeded === true && !readOnly && !store.initialized && store.exited === null && store.fatalError === null;
  return readOnly || store.exited !== null || store.degraded || store.fatalError !== null || signInFirst;
}
