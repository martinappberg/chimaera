# Active-install count (telemetry)

The desktop app sends one anonymous ping a day so the maintainer can count active installs: daily, weekly and monthly. The body is the app's version, operating system and CPU type (architecture), plus two flags marking the install's first ping of the week and of the month. It carries no identifier. The user-facing statement is [TELEMETRY.md](../../TELEMETRY.md); this page is how it is wired.

**Where it lives:** sender and state `crates/chimaera-app/src/telemetry.rs`; IPC commands in `crates/chimaera-app/src/shell/commands.rs` (`telemetry_state`, `telemetry_set_enabled`, `telemetry_answer_notice`) and their wrappers in `web-ui/src/lib/net/native.ts`; the Home notice `web-ui/src/lib/workspace/TelemetryNotice.svelte`; the Settings row `web-ui/src/lib/settings/TelemetrySetting.svelte`; the endpoint `infra/active-ping/` (a Cloudflare Worker). Maps: [chimaera-app](../../crates/chimaera-app/AGENTS.md), [settings](../../web-ui/src/lib/settings/AGENTS.md), [workspace](../../web-ui/src/lib/workspace/AGENTS.md).

## The ping

- **What & when.** `POST https://ping.chimaera.sh/v1/active` with `{"v","os","arch","week","month"}`, at most once per UTC day per install. `week` and `month` are true on the install's first successful ping of the ISO week or calendar month, so the server counts requests and needs no identifier (the module's doc comment states the reasoning).
- **How it's used.** Nothing to operate: it runs in the background of a release build from its first launch. It is opt-out: the Home notice says so and offers Turn off, and does not hold the first ping back.
- **Triggers.** Shortly after the app starts, and again every few hours while it stays open: `telemetry::spawn_schedule` (started on a fresh shell start beside `update::spawn_update_watch`) makes the first attempt 30 s in, then one every 6 hours (`PERIOD`). It is the count's own loop, not the update watch's: that loop never runs in a dev build, and the count must not depend on update settings. Turning the switch on also makes one attempt. At most one ping a day whatever the attempts.
- **Key behaviors.** `telemetry::decide` is the whole gate, in this order: an env opt-out (`DO_NOT_TRACK` set and not `0`; `CHIMAERA_TELEMETRY` = `0|false|off|no`, any case), a dev build (`chimaera_core::is_dev_build`), the switch off, already sent today. Whether the notice was answered is not part of it. `CHIMAERA_TELEMETRY_DEBUG=1` passes the dev-build gate and prints the body to stderr instead of sending. One attempt at a time (`IN_FLIGHT`); the decision is taken again (fresh state and env) on the blocking thread right before the POST, so a switch turned off in between wins; one request with a 5 s timeout, `User-Agent: chimaera-app`, no redirects; a failure is a debug log and leaves `last_ping` alone. The daemon crates have no part in it: no daemon, on any host, sends anything.
- **State.** `telemetry.json` in `chimaera_core::data_dir()`: `enabled` (default on), `notice_answered`, `last_ping` (`YYYY-MM-DD`, UTC). Small JSON, rewritten atomically (`.json.tmp` then rename), as `windows.json` is. Every read and write runs in `spawn_blocking` (the three commands are async; `tick` too), never on the main thread or the reactor.

## The notice and the switch

- **How it's used.** On the local Home screen of the app, `TelemetryNotice.svelte` shows "Chimaera counts active installs" until it is answered. It tells, it does not ask: the count already runs. OK keeps it on; Turn off turns it off; either records `notice_answered` and removes the card for good. "See what's sent" opens Settings at the row (`settings/jump.ts` `openSettingsAt("telemetry")`, which lands on the row's id `setting-telemetry`). Settings → Updates shows **Count this install as active**, a muted line, the exact JSON a ping would carry now (serialized by the shell), and Read more (TELEMETRY.md on GitHub).
- **Key behaviors.** All three commands are `LocalOnly` (`command_manifest.rs` `COMMAND_AUTHORITY`): a remote host's window is refused, so the notice and the row render nothing there, as in a plain browser. Setting the switch in Settings also answers the notice. An env opt-out shows the switch off and disabled with "Turned off by DO_NOT_TRACK" or "… by CHIMAERA_TELEMETRY". `notice_pending` is false under an env opt-out and in a dev build without the debug flag. Such a dev build (`dev_locked` in the bridge state, `telemetry::choice_locked`) shares the release app's data dir, so `set_enabled` and `answer_notice` leave the stored state untouched and return it, and the row shows the switch off and disabled with "Development builds never send". With `CHIMAERA_TELEMETRY_DEBUG` set, a dev build answers and switches as a release build does. The row is not a `schema.ts` setting: the app owns the value, not the daemon.

## The endpoint

- **What.** `infra/active-ping/src/index.js` accepts only `POST /v1/active`, checks the body strictly (exactly the five keys; a version pattern; `os` in `macos|windows|linux`; a short `arch`; booleans), caps it at 256 bytes and writes one Workers Analytics Engine data point (blobs: version, OS, arch; doubles: week, month). It never reads the IP address or the headers. Deploy steps and example queries: [infra/active-ping/README.md](../../infra/active-ping/README.md).

## How to extend it

- **A new payload field** is a public change: update `Payload`, the key-set test (`the_payload_has_exactly_these_keys`), the Worker's `KEYS` and checks, TELEMETRY.md, and announce it in the release notes before it ships.

## Acceptance checks

- `cargo test` in `crates/chimaera-app`: `telemetry::tests` (the decision table, a fresh install sending without an answer to the notice (`a_fresh_install_sends_without_an_answer`), the dev-build choice lock, week/month/year boundaries, the payload key set, the state round trip), `menu::tests`, `the_command_lockstep_holds`, `every_command_has_exactly_one_authority_and_checks_it`.
- Live: run a dev build with `CHIMAERA_TELEMETRY_DEBUG=1` on a fresh data dir; without answering the Home notice, within 30 s stderr shows `chimaera telemetry (debug): would POST …` with the body Settings shows. Set `DO_NOT_TRACK=1`: the notice is absent and the Settings switch reads "Turned off by DO_NOT_TRACK".

---

## Intent

- **Opt-out, not opt-in (verbatim, 2026-12-05).** Asked whether the count needs the notice's OK before it sends, the maintainer: "I think it should be opt out only (if it isn't already)", and of the change, "yes it is a fix". So the notice no longer gates the ping; it says the count runs and offers Turn off.

_The rest of the intent is pending: to be captured with the **capture-feature-intent** skill._
