//! The anonymous active-install count: at most one small ping a day, from the
//! desktop app only. What it sends and how to turn it off are in
//! `TELEMETRY.md` at the repository root.
//!
//! The question it answers is "how many people use Chimaera", and nothing
//! else, so the ping carries no identifier of any kind: no install id, no
//! device id, no hostname, path, locale or cookie. The count works without
//! one because each install decides for itself whether a ping is the first
//! of a period, and says so in the body:
//!
//! - every ping is the install's first of its UTC day (the app sends at most
//!   one a day), so the number of pings on a day is the daily actives;
//! - `week` is true on the install's first ping of the ISO week, so the
//!   number of `week` pings in a week is the weekly actives;
//! - `month` likewise counts the monthly actives for a calendar month.
//!
//! The server only counts requests; it never needs to tell two installs
//! apart, so there is nothing that could tell them apart.
//!
//! The local state is the date of the last successful ping plus the switch
//! and whether the one-time notice was answered (`telemetry.json` in the
//! data dir, rewritten atomically like `windows.json`). The count is opt-out
//! (the maintainer's call, 2026-12-05: "I think it should be opt out only"):
//! a release build sends from its first launch, and the notice on the local
//! Home screen says so and offers Turn off; it does not hold the ping back.
//! Nothing is sent from a dev build, when `DO_NOT_TRACK` or
//! `CHIMAERA_TELEMETRY` opts out, or with the switch off, and never by a
//! daemon on any host (this module lives in the app crate only).
//! `CHIMAERA_TELEMETRY_DEBUG=1` prints the exact body to stderr instead of
//! sending it, in dev builds too.
//!
//! A dev build shares the release app's data dir, so without the debug flag
//! it never records an answer either: the notice and the switch are the
//! release app's to answer (`choice_locked`).
//!
//! Every read and write of `telemetry.json` runs on a blocking thread, never
//! on the main thread or the async reactor.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

/// Where the ping goes. The Worker behind it is `infra/active-ping/`.
pub const ENDPOINT: &str = "https://ping.chimaera.sh/v1/active";
/// Fixed: the body already says which version and OS; the header adds nothing.
const USER_AGENT: &str = "chimaera-app";
/// One bounded attempt; a failure waits for the next launch or periodic tick.
const TIMEOUT: Duration = Duration::from_secs(5);
/// The first attempt waits out startup (daemon ensure, window restore).
const INITIAL_DELAY: Duration = Duration::from_secs(30);
/// Later attempts, so an app left open for days counts on each of them. An
/// attempt on a day already counted reads memory only and sends nothing.
const PERIOD: Duration = Duration::from_secs(6 * 60 * 60);

const ENV_DNT: &str = "DO_NOT_TRACK";
const ENV_SWITCH: &str = "CHIMAERA_TELEMETRY";
const ENV_DEBUG: &str = "CHIMAERA_TELEMETRY_DEBUG";

// ---------------------------------------------------------------------------
// Dates (UTC days since the epoch; no calendar dependency for three facts)

/// A UTC calendar day as days since 1970-01-01.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day(pub i64);

impl Day {
    pub fn today() -> Day {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Day(secs.div_euclid(86_400))
    }

    /// (year, month 1–12, day 1–31), Howard Hinnant's `civil_from_days`.
    pub fn civil(self) -> (i64, u32, u32) {
        let z = self.0 + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let y = yoe + era * 400 + i64::from(m <= 2);
        (y, m, d)
    }

    /// The inverse of [`Day::civil`] (`days_from_civil`).
    pub fn from_civil(y: i64, m: u32, d: u32) -> Day {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let m = i64::from(m);
        let mp = if m > 2 { m - 3 } else { m + 9 };
        let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Day(era * 146_097 + doe - 719_468)
    }

    /// ISO weeks run Monday to Sunday; 1970-01-01 was a Thursday, so shifting
    /// by three days makes every Monday start a new index. Two days share an
    /// ISO week exactly when they share this index, across year ends too.
    fn iso_week_index(self) -> i64 {
        (self.0 + 3).div_euclid(7)
    }

    fn month(self) -> (i64, u32) {
        let (y, m, _) = self.civil();
        (y, m)
    }

    pub fn to_iso(self) -> String {
        let (y, m, d) = self.civil();
        format!("{y:04}-{m:02}-{d:02}")
    }

    pub fn parse_iso(s: &str) -> Option<Day> {
        let mut parts = s.splitn(3, '-');
        let y: i64 = parts.next()?.parse().ok()?;
        let m: u32 = parts.next()?.parse().ok()?;
        let d: u32 = parts.next()?.parse().ok()?;
        if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            return None;
        }
        let day = Day::from_civil(y, m, d);
        // Reject dates that do not exist (2026-02-30) rather than roll over.
        (day.civil() == (y, m, d)).then_some(day)
    }
}

/// `(week, month)`: whether a ping today is the install's first of its ISO
/// week / calendar month. No earlier ping (or a later one, after a clock
/// change) counts as first.
pub fn period_flags(last: Option<Day>, today: Day) -> (bool, bool) {
    match last {
        Some(last) if last <= today => (
            last.iso_week_index() != today.iso_week_index(),
            last.month() != today.month(),
        ),
        _ => (true, true),
    }
}

// ---------------------------------------------------------------------------
// The payload

/// The whole body, and every field it will ever have until a release note
/// says otherwise (a test pins the key set).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Payload {
    /// The app's version.
    pub v: String,
    /// `macos`, `windows` or `linux`.
    pub os: &'static str,
    /// `aarch64`, `x86_64`, …
    pub arch: &'static str,
    /// The install's first ping of this ISO week.
    pub week: bool,
    /// The install's first ping of this calendar month.
    pub month: bool,
}

impl Payload {
    pub fn new(version: &str, last: Option<Day>, today: Day) -> Payload {
        let (week, month) = period_flags(last, today);
        Payload {
            v: version.to_string(),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            week,
            month,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// The decision

/// Which environment variable turned the count off, if one did. Env opt-outs
/// win over the setting.
pub fn env_override(dnt: Option<&str>, switch: Option<&str>) -> Option<&'static str> {
    if dnt.is_some_and(|v| !v.trim().is_empty() && v.trim() != "0") {
        return Some(ENV_DNT);
    }
    if switch.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        )
    }) {
        return Some(ENV_SWITCH);
    }
    None
}

fn debug_flag(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.trim();
        !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")
    })
}

/// Everything the decision depends on, so it is a pure function.
#[derive(Clone, Copy, Debug)]
pub struct Inputs<'a> {
    pub dev_build: bool,
    pub enabled: bool,
    pub dnt: Option<&'a str>,
    pub switch: Option<&'a str>,
    pub debug: Option<&'a str>,
    pub sent_today: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// POST the payload.
    Send,
    /// `CHIMAERA_TELEMETRY_DEBUG`: print the payload, send nothing.
    Print,
    /// Nothing happens, and why.
    Skip(Reason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    EnvOptOut(&'static str),
    DevBuild,
    Off,
    AlreadyToday,
}

/// A dev build without the debug flag never sends, and it shares the release
/// app's data dir, so it must not answer the notice or move the switch for
/// it: the choice commands then leave the stored state untouched.
pub fn choice_locked(dev_build: bool, debug: Option<&str>) -> bool {
    dev_build && !debug_flag(debug)
}

pub fn decide(i: Inputs<'_>) -> Decision {
    if let Some(var) = env_override(i.dnt, i.switch) {
        return Decision::Skip(Reason::EnvOptOut(var));
    }
    let debug = debug_flag(i.debug);
    if i.dev_build && !debug {
        return Decision::Skip(Reason::DevBuild);
    }
    if !i.enabled {
        return Decision::Skip(Reason::Off);
    }
    if debug {
        // Never records a success, so it prints on every attempt.
        return Decision::Print;
    }
    if i.sent_today {
        return Decision::Skip(Reason::AlreadyToday);
    }
    Decision::Send
}

// ---------------------------------------------------------------------------
// Local state

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The Settings switch. On by default: the count is opt-out.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// The one-time Home notice was answered (OK or Turn off), or the switch
    /// was set in Settings: the notice is not shown again. It gates nothing.
    #[serde(default)]
    pub notice_answered: bool,
    /// UTC date (`YYYY-MM-DD`) of the last successful ping.
    #[serde(default)]
    pub last_ping: Option<String>,
}

fn default_true() -> bool {
    true
}

impl Default for State {
    fn default() -> Self {
        State {
            enabled: true,
            notice_answered: false,
            last_ping: None,
        }
    }
}

impl State {
    pub fn load(path: &Path) -> State {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn last_ping_day(&self) -> Option<Day> {
        self.last_ping.as_deref().and_then(Day::parse_iso)
    }
}

fn state_path() -> PathBuf {
    chimaera_core::data_dir().join("telemetry.json")
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(|| State::load(&state_path()));
    f(state)
}

fn persist(state: &State) {
    if let Err(err) = state.save(&state_path()) {
        tracing::warn!(%err, "failed to save telemetry.json");
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

// ---------------------------------------------------------------------------
// The bridge (Settings and the Home notice)

/// What Settings and the notice read: the switch, whether the notice is
/// still owed, an env opt-out, and the exact body a ping would carry now.
#[derive(Clone, Debug, Serialize)]
pub struct View {
    pub enabled: bool,
    pub notice_pending: bool,
    pub env_override: Option<&'static str>,
    pub payload: String,
    pub endpoint: &'static str,
    pub dev_build: bool,
    /// A dev build without `CHIMAERA_TELEMETRY_DEBUG`: it never sends, and
    /// the switch is not offered (`choice_locked`).
    pub dev_locked: bool,
}

/// Blocking: may read `telemetry.json`. Callers run it off the reactor.
pub fn view(app: &AppHandle) -> View {
    let version = app.package_info().version.to_string();
    let dev_build = chimaera_core::is_dev_build();
    let env_off = env_override(env(ENV_DNT).as_deref(), env(ENV_SWITCH).as_deref());
    let dev_locked = choice_locked(dev_build, env(ENV_DEBUG).as_deref());
    with_state(|state| View {
        enabled: state.enabled,
        // Owed only where a ping could follow: a dev build shows it only
        // when the debug flow is being tested.
        notice_pending: !state.notice_answered && env_off.is_none() && !dev_locked,
        env_override: env_off,
        payload: Payload::new(&version, state.last_ping_day(), Day::today()).to_json(),
        endpoint: ENDPOINT,
        dev_build,
        dev_locked,
    })
}

/// The Settings switch. Setting it is an informed choice, so it also
/// answers the notice. In a locked dev build it changes nothing and returns
/// the current state. Blocking: callers run it off the reactor.
pub fn set_enabled(app: &AppHandle, enabled: bool) -> View {
    let dev_build = chimaera_core::is_dev_build();
    if choice_locked(dev_build, env(ENV_DEBUG).as_deref()) {
        return view(app);
    }
    with_state(|state| {
        state.enabled = enabled;
        state.notice_answered = true;
        persist(state);
    });
    if enabled {
        spawn_tick(app.clone());
    }
    view(app)
}

/// The Home notice's OK (`keep_on`) or Turn off. Either removes it for good.
pub fn answer_notice(app: &AppHandle, keep_on: bool) -> View {
    set_enabled(app, keep_on)
}

// ---------------------------------------------------------------------------
// Sending

/// The count's own schedule: shortly after startup, then every `PERIOD`.
/// Deliberately not the update watch's loop: that one never runs in a dev
/// build (so the debug flow could not be tested) and is about updates, so
/// gating it later must not silently stop the count.
pub fn spawn_schedule(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(INITIAL_DELAY).await;
        loop {
            tick(&app).await;
            tokio::time::sleep(PERIOD).await;
        }
    });
}

fn spawn_tick(app: AppHandle) {
    tauri::async_runtime::spawn(async move { tick(&app).await });
}

/// The decision and the body for an attempt now, from the stored state and
/// the environment as they are at this moment. Blocking: may read
/// `telemetry.json`.
fn current(version: &str, today: Day) -> (Decision, Payload, bool) {
    let (dnt, switch, debug) = (env(ENV_DNT), env(ENV_SWITCH), env(ENV_DEBUG));
    with_state(|state| {
        let last = state.last_ping_day();
        let decision = decide(Inputs {
            dev_build: chimaera_core::is_dev_build(),
            enabled: state.enabled,
            dnt: dnt.as_deref(),
            switch: switch.as_deref(),
            debug: debug.as_deref(),
            sent_today: last == Some(today),
        });
        (
            decision,
            Payload::new(version, last, today),
            debug_flag(debug.as_deref()),
        )
    })
}

/// One attempt: decide, then send at most once. Called by the schedule and
/// when the switch is turned on. Quiet: a failure is a debug log and leaves
/// the last-success date as it was, so the next attempt tries again. Never
/// loops on its own.
pub async fn tick(app: &AppHandle) {
    if IN_FLIGHT
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    struct Release;
    impl Drop for Release {
        fn drop(&mut self) {
            IN_FLIGHT.store(false, Ordering::SeqCst);
        }
    }
    let _release = Release;

    let today = Day::today();
    let version = app.package_info().version.to_string();
    let decided = {
        let version = version.clone();
        tauri::async_runtime::spawn_blocking(move || current(&version, today)).await
    };
    let Ok((decision, payload, debug)) = decided else {
        return;
    };
    let body = payload.to_json();
    match decision {
        Decision::Skip(reason) => {
            if debug {
                eprintln!("chimaera telemetry (debug): not sending ({reason:?})");
            }
        }
        Decision::Print => {
            eprintln!("chimaera telemetry (debug): would POST {ENDPOINT} {body}");
        }
        Decision::Send => {
            let sent = tauri::async_runtime::spawn_blocking(move || {
                // The switch or the environment may have changed since the
                // decision (Settings, a notice answer): ask again right
                // before the request goes out.
                let (again, _, _) = current(&version, today);
                if again != Decision::Send {
                    return Err(format!("no longer sending ({again:?})"));
                }
                post(&body)?;
                with_state(|state| {
                    state.last_ping = Some(today.to_iso());
                    persist(state);
                });
                Ok(())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            if let Err(err) = sent {
                tracing::debug!("active ping not sent: {err}");
            }
        }
    }
}

fn post(body: &str) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .user_agent(USER_AGENT)
        .max_redirects(0)
        .build()
        .into();
    agent
        .post(ENDPOINT)
        .header("Content-Type", "application/json")
        .send(body)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> Day {
        Day::parse_iso(s).unwrap()
    }

    fn inputs() -> Inputs<'static> {
        Inputs {
            dev_build: false,
            enabled: true,
            dnt: None,
            switch: None,
            debug: None,
            sent_today: false,
        }
    }

    #[test]
    fn dates_round_trip_and_reject_impossible_ones() {
        assert_eq!(Day(0).to_iso(), "1970-01-01");
        for s in ["2024-02-29", "2026-12-31", "2027-01-01", "2000-03-01"] {
            assert_eq!(day(s).to_iso(), s);
        }
        assert_eq!(day("2027-01-01").0 - day("2026-12-31").0, 1);
        assert_eq!(Day::parse_iso("2026-02-29"), None);
        assert_eq!(Day::parse_iso("2026-13-01"), None);
        assert_eq!(Day::parse_iso("garbage"), None);
    }

    /// `(last ping, today, (week, month))`.
    fn check(table: &[(&str, &str, (bool, bool))]) {
        for (last, today, want) in table {
            assert_eq!(
                period_flags(Some(day(last)), day(today)),
                *want,
                "{last} → {today}"
            );
        }
    }

    #[test]
    fn week_flags_follow_iso_weeks_monday_to_sunday() {
        check(&[
            // Mon 2026-12-07 to the Sunday after: one week.
            ("2026-12-07", "2026-12-13", (false, false)),
            // Sunday to Monday starts a new week.
            ("2026-12-13", "2026-12-14", (true, false)),
            ("2026-12-06", "2026-12-07", (true, false)),
            // Same weekday a week later is a new week.
            ("2026-12-07", "2026-12-14", (true, false)),
        ]);
    }

    #[test]
    fn month_flags_follow_calendar_months() {
        check(&[
            // Mon 30 Nov and Tue 1 Dec: same ISO week, new month.
            ("2026-11-30", "2026-12-01", (false, true)),
            ("2026-12-01", "2026-12-31", (true, false)),
            // Same day of the month a year apart is still a new month.
            ("2025-12-15", "2026-12-15", (true, true)),
        ]);
    }

    #[test]
    fn year_boundaries_keep_the_iso_week_but_change_the_month() {
        check(&[
            // Thu 2026-12-31 and Fri 2027-01-01 share ISO week 2026-W53.
            ("2026-12-31", "2027-01-01", (false, true)),
            // Sun 2027-01-03 ends that week; Mon 2027-01-04 starts W01.
            ("2027-01-03", "2027-01-04", (true, false)),
            // Mon 2024-12-30 is ISO 2025-W01, as is Wed 2025-01-01.
            ("2024-12-30", "2025-01-01", (false, true)),
        ]);
    }

    #[test]
    fn a_first_ping_or_a_clock_jump_back_counts_as_first() {
        let today = day("2026-12-05");
        assert_eq!(period_flags(None, today), (true, true));
        assert_eq!(period_flags(Some(day("2027-03-01")), today), (true, true));
        assert_eq!(period_flags(Some(today), today), (false, false));
    }

    #[test]
    fn the_payload_has_exactly_these_keys() {
        let p = Payload::new("1.2.3", Some(day("2026-12-04")), day("2026-12-05"));
        let value: serde_json::Value = serde_json::from_str(&p.to_json()).unwrap();
        let keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        // A new field must be a deliberate change here, in TELEMETRY.md and in
        // the release notes, never a side effect.
        // (serde_json sorts the keys; the exact string below pins the order.)
        assert_eq!(keys, ["arch", "month", "os", "v", "week"]);
        assert_eq!(value["v"], "1.2.3");
        assert_eq!(value["os"], std::env::consts::OS);
        assert_eq!(value["arch"], std::env::consts::ARCH);
        assert_eq!(value["week"], false, "Fri after Thu: same ISO week");
        assert_eq!(value["month"], false);
        assert_eq!(
            p.to_json(),
            format!(
                r#"{{"v":"1.2.3","os":"{}","arch":"{}","week":false,"month":false}}"#,
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        );
    }

    #[test]
    fn it_sends_only_when_every_condition_holds() {
        assert_eq!(decide(inputs()), Decision::Send);
        let table: &[(Inputs<'static>, Decision)] = &[
            (
                Inputs {
                    dev_build: true,
                    ..inputs()
                },
                Decision::Skip(Reason::DevBuild),
            ),
            (
                Inputs {
                    enabled: false,
                    ..inputs()
                },
                Decision::Skip(Reason::Off),
            ),
            (
                Inputs {
                    sent_today: true,
                    ..inputs()
                },
                Decision::Skip(Reason::AlreadyToday),
            ),
            (
                Inputs {
                    dnt: Some("1"),
                    ..inputs()
                },
                Decision::Skip(Reason::EnvOptOut("DO_NOT_TRACK")),
            ),
            (
                Inputs {
                    dnt: Some("true"),
                    ..inputs()
                },
                Decision::Skip(Reason::EnvOptOut("DO_NOT_TRACK")),
            ),
            (
                Inputs {
                    dnt: Some(""),
                    ..inputs()
                },
                Decision::Send,
            ),
            (
                Inputs {
                    dnt: Some("0"),
                    ..inputs()
                },
                Decision::Send,
            ),
            (
                Inputs {
                    switch: Some("OFF"),
                    ..inputs()
                },
                Decision::Skip(Reason::EnvOptOut("CHIMAERA_TELEMETRY")),
            ),
            (
                Inputs {
                    switch: Some("No"),
                    ..inputs()
                },
                Decision::Skip(Reason::EnvOptOut("CHIMAERA_TELEMETRY")),
            ),
            (
                Inputs {
                    switch: Some("0"),
                    ..inputs()
                },
                Decision::Skip(Reason::EnvOptOut("CHIMAERA_TELEMETRY")),
            ),
            (
                Inputs {
                    switch: Some("false"),
                    ..inputs()
                },
                Decision::Skip(Reason::EnvOptOut("CHIMAERA_TELEMETRY")),
            ),
            (
                Inputs {
                    switch: Some("1"),
                    ..inputs()
                },
                Decision::Send,
            ),
            // Env opt-outs win over the switch and over debug.
            (
                Inputs {
                    dnt: Some("1"),
                    debug: Some("1"),
                    ..inputs()
                },
                Decision::Skip(Reason::EnvOptOut("DO_NOT_TRACK")),
            ),
            // Debug never sends, and lets a dev build run the flow.
            (
                Inputs {
                    debug: Some("1"),
                    ..inputs()
                },
                Decision::Print,
            ),
            (
                Inputs {
                    debug: Some("1"),
                    dev_build: true,
                    ..inputs()
                },
                Decision::Print,
            ),
            (
                Inputs {
                    debug: Some("1"),
                    sent_today: true,
                    ..inputs()
                },
                Decision::Print,
            ),
            (
                Inputs {
                    debug: Some("1"),
                    enabled: false,
                    ..inputs()
                },
                Decision::Skip(Reason::Off),
            ),
            (
                Inputs {
                    debug: Some("0"),
                    dev_build: true,
                    ..inputs()
                },
                Decision::Skip(Reason::DevBuild),
            ),
        ];
        for (i, want) in table {
            assert_eq!(decide(*i), *want, "{i:?}");
        }
    }

    #[test]
    fn a_dev_build_records_a_choice_only_under_the_debug_flag() {
        // A release build always may; a dev build shares the release app's
        // data dir, so only the debug flow may answer for it.
        assert!(!choice_locked(false, None));
        assert!(!choice_locked(false, Some("1")));
        assert!(choice_locked(true, None));
        assert!(choice_locked(true, Some("")));
        assert!(choice_locked(true, Some("0")));
        assert!(choice_locked(true, Some("false")));
        assert!(!choice_locked(true, Some("1")));
        assert!(!choice_locked(true, Some("yes")));
        // Locked is exactly where the decision skips for the dev build.
        for debug in [None, Some("0"), Some("1")] {
            let skipped = decide(Inputs {
                dev_build: true,
                debug,
                ..inputs()
            }) == Decision::Skip(Reason::DevBuild);
            assert_eq!(skipped, choice_locked(true, debug), "{debug:?}");
        }
    }

    /// Opt-out: an install with no `telemetry.json` yet (and so no answer
    /// to the Home notice) sends on its first attempt, read through the same
    /// state the real attempt reads.
    #[test]
    fn a_fresh_install_sends_without_an_answer() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-telemetry-fresh-{}",
            std::process::id()
        ));
        let fresh = State::load(&dir.join("telemetry.json"));
        assert!(!fresh.notice_answered);
        let today = day("2026-12-07");
        assert_eq!(
            decide(Inputs {
                enabled: fresh.enabled,
                sent_today: fresh.last_ping_day() == Some(today),
                ..inputs()
            }),
            Decision::Send
        );
    }

    #[test]
    fn state_round_trips_and_defaults_to_on_but_unanswered() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-telemetry-state-{}",
            std::process::id()
        ));
        let path = dir.join("telemetry.json");
        assert_eq!(State::load(&path), State::default(), "missing file");
        assert!(State::default().enabled && !State::default().notice_answered);

        let state = State {
            enabled: false,
            notice_answered: true,
            last_ping: Some("2026-12-05".into()),
        };
        state.save(&path).unwrap();
        assert!(!path.with_extension("json.tmp").exists(), "atomic rename");
        let loaded = State::load(&path);
        assert_eq!(loaded, state);
        assert_eq!(loaded.last_ping_day(), Some(day("2026-12-05")));

        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(State::load(&path), State::default(), "corrupt file");
        std::fs::write(&path, b"{}").unwrap();
        assert_eq!(State::load(&path), State::default(), "older file");
    }
}
