//! The tasks an `agy acp` agent scheduled with its built-in `schedule` tool
//! (PROTOCOL.md, ACP › Antigravity schedules, Pass 92): what each one sends,
//! when it runs next, and which one a new model call answers. Pure: `acp.rs`
//! feeds it the tool frames and journals what it returns.
use crate::cron::{self, Cron};
use crate::model::{truncate_label, ScheduledJob, SCHEDULE_JOBS_CAP, SCHEDULE_TEXT_MAX};
use serde_json::Value;
use std::collections::VecDeque;

/// Tool call ids remembered after their row settled: a stopped schedule
/// sends `failed` and then a stray `completed` for the same call.
const CALLS_CAP: usize = 4 * SCHEDULE_JOBS_CAP;
/// Runs walked to find when a counted job ends; past it the card names no end.
const RUNS_WALKED_MAX: u64 = 500;
const TITLE_PROMPT_MAX: usize = 120;
/// How far behind an exact slot a job's first run may be and still be read as
/// that slot's when the job was set after it. A later one stays unnamed: some
/// other background work could have reported back.
const EARLY_RUN_MAX_MS: u64 = 15 * 60_000;

/// How far back a passed run's slot is looked for.
const SLOT_SEARCH_MAX_MS: u64 = 7 * 86_400_000;
/// A learned offset holds that run's own model time, so a quicker run comes
/// this much sooner than it says.
const LEARNED_SLACK_MS: u64 = 15_000;

struct Live {
    job: ScheduledJob,
    /// `None` for a one-shot, and for an expression this host cannot time
    /// (`@every`, a `TZ=` prefix).
    cron: Option<Cron>,
    /// How late this job runs behind its exact slots: agy shifts a recurring
    /// cron by one stable offset it never reports, learned from a run.
    offset_ms: Option<u64>,
    /// The user's Stop is ending it: its `failed` is no failure.
    stopping: bool,
}

/// What resumed the agent: the task's prompt and its schedule in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Cause {
    pub prompt: String,
    pub schedule: String,
}

#[derive(Default)]
pub(super) struct Schedules {
    live: Vec<Live>,
    calls: VecDeque<String>,
    /// The task whose last run is starting: its call completes just before
    /// that run's reply.
    last_run: Option<Cause>,
}

/// A count or duration the model wrote as a number or a string.
fn count(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn duration_words(secs: u64) -> String {
    let (n, unit) = match secs {
        s if s >= 86_400 && s % 86_400 == 0 => (s / 86_400, "day"),
        s if s >= 3_600 && s % 3_600 == 0 => (s / 3_600, "hour"),
        s if s >= 60 && s % 60 == 0 => (s / 60, "minute"),
        s => (s, "second"),
    };
    format!("In {n} {unit}{}", if n == 1 { "" } else { "s" })
}

impl Schedules {
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }
    /// Whether `id` is a `schedule` call, live or settled.
    pub fn owns(&self, id: &str) -> bool {
        self.calls.iter().any(|c| c == id)
    }
    pub fn jobs(&self) -> Vec<ScheduledJob> {
        self.live.iter().map(|l| l.job.clone()).collect()
    }
    /// Registers a `schedule` call and returns its row's title: when it
    /// runs, and what it sends.
    pub fn add(&mut self, id: &str, input: &Value, now_ms: u64) -> String {
        let prompt = input["Prompt"].as_str().unwrap_or_default().trim();
        let expr = truncate_label(
            input["CronExpression"].as_str().unwrap_or_default().trim(),
            cron::CRON_EXPR_MAX,
        );
        let runs = count(&input["MaxIterations"]).filter(|n| *n > 0);
        let secs = count(&input["DurationSeconds"]);
        let parsed = cron::parse(&expr);
        let (when, schedule, next_at_ms) = if !expr.is_empty() {
            let mut words = cron::words(&expr).unwrap_or_else(|| expr.clone());
            if let Some(n) = runs {
                words.push_str(&format!(", {n} time{}", if n == 1 { "" } else { "s" }));
            }
            (
                words.clone(),
                words,
                parsed.as_ref().and_then(|c| c.next_after(now_ms)),
            )
        } else if let Some(secs) = secs {
            (
                duration_words(secs),
                "Once".to_owned(),
                Some(now_ms.saturating_add(secs.saturating_mul(1000))),
            )
        } else {
            (String::new(), String::new(), None)
        };
        let expires_at_ms = match (&parsed, runs) {
            (Some(cron), Some(n)) if n <= RUNS_WALKED_MAX => {
                (0..n).try_fold(now_ms, |at, _| cron.next_after(at))
            }
            _ => None,
        };
        if !self.owns(id) {
            if self.calls.len() >= CALLS_CAP {
                self.calls.pop_front();
            }
            self.calls.push_back(id.to_owned());
        }
        self.live.retain(|l| l.job.id != id);
        if self.live.len() < SCHEDULE_JOBS_CAP {
            self.live.push(Live {
                job: ScheduledJob {
                    id: id.to_owned(),
                    recurring: !expr.is_empty(),
                    cron: expr,
                    schedule,
                    prompt: truncate_label(prompt, SCHEDULE_TEXT_MAX),
                    next_at_ms,
                    created_at_ms: now_ms,
                    expires_at_ms,
                },
                cron: parsed,
                offset_ms: (input["ExactTiming"] == true).then_some(0),
                stopping: false,
            });
        }
        let what = truncate_label(prompt.lines().next().unwrap_or_default(), TITLE_PROMPT_MAX);
        let detail: Vec<&str> = [when.as_str(), what.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        if detail.is_empty() {
            "Schedule".into()
        } else {
            format!("Schedule: {}", detail.join(" · "))
        }
    }
    /// The call settled: the task is over. `starting` says no model call was
    /// under way, so this is its last run beginning (a task the agent killed
    /// ends inside the call that killed it). Whether anything was live.
    pub fn end(&mut self, id: &str, starting: bool) -> bool {
        let Some(at) = self.live.iter().position(|l| l.job.id == id) else {
            return false;
        };
        let gone = self.live.remove(at).job;
        if starting {
            self.last_run = Some(Cause {
                prompt: gone.prompt,
                schedule: gone.schedule,
            });
        }
        true
    }
    /// The user stopped the agent, which ends every task.
    pub fn stop(&mut self) {
        for live in &mut self.live {
            live.stopping = true;
        }
    }
    pub fn stopping(&self, id: &str) -> bool {
        self.live.iter().any(|l| l.job.id == id && l.stopping)
    }
    /// Whether a run is starting whose task has already ended.
    pub fn last_run_starting(&self) -> bool {
        self.last_run.is_some()
    }
    /// A message began a turn: a run waiting to be named is folded into it.
    pub fn superseded(&mut self) {
        self.last_run = None;
    }
    /// Moves on the run times that passed while the agent was busy: agy
    /// folds such a run into the turn it is on. Only where the job's offset
    /// is known, else a late run would look like a missed one. Whether
    /// anything moved.
    pub fn catch_up(&mut self, now_ms: u64) -> bool {
        const LATE_MS: u64 = 60_000;
        let mut moved = false;
        for live in &mut self.live {
            let (Some(cron), Some(offset)) = (live.cron, live.offset_ms) else {
                continue;
            };
            if live
                .job
                .next_at_ms
                .is_some_and(|next| next.saturating_add(LATE_MS) < now_ms)
            {
                live.job.next_at_ms = cron.next_run_ms(now_ms, offset);
                moved = true;
            }
        }
        moved
    }
    /// A model call began while other work was still out: whether a task was
    /// due, so the call may be its run. Moves such a task on. In doubt it was:
    /// taking a run for a subagent's report could cut the subagent off.
    pub fn folded(&mut self, now_ms: u64) -> bool {
        let mut due = self.last_run.take().is_some();
        for live in &mut self.live {
            let slack = live
                .offset_ms
                .map_or(0, |offset| offset.min(LEARNED_SLACK_MS));
            let Some(next) = live.job.next_at_ms.filter(|n| *n <= now_ms + slack) else {
                // The first run can come ahead of the first exact slot.
                due |= live.offset_ms.is_none()
                    && live
                        .cron
                        .is_some_and(|c| c.last_within(now_ms, EARLY_RUN_MAX_MS).is_some());
                continue;
            };
            due = true;
            if let Some(cron) = live.cron {
                live.job.next_at_ms = match live.offset_ms {
                    Some(offset) => cron.next_run_ms(now_ms.max(next), offset),
                    None => cron.next_after(now_ms),
                };
            }
        }
        due
    }
    /// A run began on its own: what it is, when only one task can be the
    /// reason, and every passed run time moved on.
    pub fn ran(&mut self, now_ms: u64) -> Option<Cause> {
        let ending = self.last_run.take();
        let sole = self.live.len() == 1 && ending.is_none();
        let mut due = Vec::new();
        // The offset counts from every slot, the one before the job was set
        // included: "every minute" set at :24 with an offset of 41 s first
        // runs at :41, ahead of its first exact slot.
        if let ([live], true) = (&mut self.live[..], sole) {
            let early = live.offset_ms.is_none() && live.job.next_at_ms.is_some_and(|n| n > now_ms);
            let slot = live
                .cron
                .filter(|_| early)
                .and_then(|cron| cron.last_within(now_ms, EARLY_RUN_MAX_MS));
            if let (Some(cron), Some(slot)) = (live.cron, slot) {
                // Every later run, the last included, is one slot earlier.
                live.job.expires_at_ms = live.job.expires_at_ms.map(|end| {
                    cron.last_within(end - 1, end.saturating_sub(slot))
                        .unwrap_or(slot)
                });
                live.job.next_at_ms = Some(slot);
            }
        }
        for (at, live) in self.live.iter_mut().enumerate() {
            let slack = live
                .offset_ms
                .map_or(0, |offset| offset.min(LEARNED_SLACK_MS));
            let Some(next) = live.job.next_at_ms.filter(|n| *n <= now_ms + slack) else {
                continue;
            };
            due.push(at);
            let Some(cron) = live.cron else { continue };
            if sole && live.offset_ms.is_none() {
                // From the slot this run is of: earlier ones may have passed
                // unseen, folded into a busy turn.
                let since = now_ms.saturating_sub(next).min(SLOT_SEARCH_MAX_MS);
                let slot = cron.last_within(now_ms, since).unwrap_or(next);
                let offset = now_ms.saturating_sub(slot);
                live.offset_ms = Some(offset);
                live.job.expires_at_ms = live.job.expires_at_ms.map(|end| end + offset);
            }
            live.job.next_at_ms = cron.next_run_ms(now_ms.max(next), live.offset_ms.unwrap_or(0));
        }
        // Well ahead of the learned time: that offset was taken from a slow
        // run, or from something else. This one is no surer, so it is not
        // named, but the next is timed by it.
        if let ([live], true, []) = (&mut self.live[..], sole, &due[..]) {
            if let (Some(cron), Some(old)) =
                (live.cron, live.offset_ms.filter(|o| *o > LEARNED_SLACK_MS))
            {
                let slot = cron.last_within(now_ms, EARLY_RUN_MAX_MS);
                if let Some(offset) = slot.map(|slot| now_ms - slot).filter(|o| *o < old) {
                    live.offset_ms = Some(offset);
                    live.job.next_at_ms = cron.next_run_ms(now_ms, offset);
                    live.job.expires_at_ms = live
                        .job
                        .expires_at_ms
                        .map(|end| end.saturating_sub(old - offset));
                }
            }
        }
        let cause = |live: &Live| Cause {
            prompt: live.job.prompt.clone(),
            schedule: live.job.schedule.clone(),
        };
        match (ending, &due[..]) {
            (Some(ending), []) => Some(ending),
            (None, [only]) => Some(cause(&self.live[*only])),
            // Nothing timed is due: only a task with no known time can be it.
            (None, []) => match &self.live[..] {
                [only] if only.job.next_at_ms.is_none() => Some(cause(only)),
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_798_700_000_000;

    #[test]
    fn a_call_is_titled_with_when_and_what() {
        let mut s = Schedules::default();
        let mut title = |input: Value| s.add("c", &input, NOW);
        assert_eq!(
            title(
                json!({"CronExpression":"15 */2 * * *","IsDaemon":false,"MaxIterations":36,"Prompt":"check the build\nthen report"})
            ),
            "Schedule: Every 2 hours at :15, 36 times · check the build"
        );
        assert_eq!(
            title(json!({"DurationSeconds":"15","Prompt":"ping"})),
            "Schedule: In 15 seconds · ping"
        );
        assert_eq!(
            title(json!({"CronExpression":"@every 90s","Prompt":"p"})),
            "Schedule: @every 90s · p"
        );
        assert_eq!(title(json!({})), "Schedule");
    }

    #[test]
    fn a_job_carries_its_next_run_and_a_counted_one_its_end() {
        let mut s = Schedules::default();
        s.add(
            "c",
            &json!({"CronExpression":"* * * * *","ExactTiming":true,"MaxIterations":"3","Prompt":"p"}),
            NOW,
        );
        let job = &s.jobs()[0];
        let next = job.next_at_ms.unwrap();
        assert!(next > NOW && next <= NOW + 60_000);
        assert_eq!(job.expires_at_ms, Some(next + 120_000));
        assert!(job.recurring);
        // A run moves it on; an open-ended one names no end.
        assert_eq!(s.ran(next + 4_000).unwrap().prompt, "p");
        assert_eq!(s.jobs()[0].next_at_ms, Some(next + 60_000));

        let mut s = Schedules::default();
        s.add("o", &json!({"DurationSeconds":15,"Prompt":"p"}), NOW);
        let job = &s.jobs()[0];
        assert_eq!(job.next_at_ms, Some(NOW + 15_000));
        assert!(!job.recurring && job.expires_at_ms.is_none());
    }

    #[test]
    fn an_unreported_offset_is_learned_from_a_run() {
        let mut s = Schedules::default();
        s.add(
            "c",
            &json!({"CronExpression":"*/10 * * * *","Prompt":"p"}),
            NOW,
        );
        let slot = s.jobs()[0].next_at_ms.unwrap();
        s.ran(slot + 90_000);
        assert_eq!(s.jobs()[0].next_at_ms, Some(slot + 600_000 + 90_000));
    }

    #[test]
    fn a_first_run_can_belong_to_the_slot_before_the_job_was_set() {
        // Seen live: set at :24, runs at :41 of the same minute and the two
        // after it.
        let set = NOW - NOW % 60_000 + 24_000;
        let slot = set - 24_000;
        let mut s = Schedules::default();
        s.add(
            "c",
            &json!({"CronExpression":"* * * * *","MaxIterations":3,"Prompt":"p"}),
            set,
        );
        assert_eq!(s.ran(slot + 41_000).unwrap().prompt, "p");
        assert_eq!(s.jobs()[0].next_at_ms, Some(slot + 101_000));
        assert_eq!(s.jobs()[0].expires_at_ms, Some(slot + 161_000));
        // The model answered two seconds quicker this time.
        assert_eq!(s.ran(slot + 99_000).unwrap().prompt, "p");
        assert_eq!(s.jobs()[0].next_at_ms, Some(slot + 161_000));

        // Hours from any slot, something else may have resumed the agent.
        let mut s = Schedules::default();
        s.add(
            "d",
            &json!({"CronExpression":"0 3 1 1 *","Prompt":"p"}),
            NOW,
        );
        let next = s.jobs()[0].next_at_ms;
        assert_eq!(s.ran(NOW + 60_000), None);
        assert_eq!(s.jobs()[0].next_at_ms, next);
    }

    #[test]
    fn an_offset_is_measured_from_the_run_s_own_slot() {
        let mut s = Schedules::default();
        s.add(
            "c",
            &json!({"CronExpression":"0,30 * * * *","Prompt":"p"}),
            NOW,
        );
        // The first slot's run went unseen; the second's came 41 s behind it.
        let first = s.jobs()[0].next_at_ms.unwrap();
        s.ran(first + 1_800_000 + 41_000);
        assert_eq!(s.jobs()[0].next_at_ms, Some(first + 3_600_000 + 41_000));
    }

    #[test]
    fn a_wrong_offset_is_corrected_by_an_earlier_run() {
        let mut s = Schedules::default();
        s.add(
            "c",
            &json!({"CronExpression":"*/10 * * * *","Prompt":"p"}),
            NOW,
        );
        let slot = s.jobs()[0].next_at_ms.unwrap();
        // Something else spoke five minutes in and was taken for the run.
        s.ran(slot + 300_000);
        assert_eq!(s.ran(slot + 641_000), None);
        assert_eq!(s.jobs()[0].next_at_ms, Some(slot + 1_241_000));
        assert_eq!(s.ran(slot + 1_242_000).unwrap().prompt, "p");
    }

    #[test]
    fn a_run_folded_into_a_busy_turn_moves_on() {
        let mut s = Schedules::default();
        s.add(
            "c",
            &json!({"CronExpression":"*/10 * * * *","ExactTiming":true,"Prompt":"p"}),
            NOW,
        );
        let slot = s.jobs()[0].next_at_ms.unwrap();
        assert!(!s.catch_up(slot + 5_000), "it may still be starting");
        assert!(s.catch_up(slot + 90_000));
        assert_eq!(s.jobs()[0].next_at_ms, Some(slot + 600_000));
    }

    #[test]
    fn a_run_a_little_early_still_counts_as_one() {
        let hourly =
            |exact: bool| json!({"CronExpression":"0 * * * *","ExactTiming":exact,"Prompt":"p"});
        // Its offset unknown, the first run may precede the first slot.
        let mut s = Schedules::default();
        s.add("c", &hourly(false), NOW);
        let slot = s.jobs()[0].next_at_ms.unwrap();
        assert!(s.folded(slot - 3_600_000 + 41_000));
        assert!(!s.folded(slot - 60_000), "far from any slot");
        // Learned: a run some seconds quicker than the last.
        s.ran(slot + 41_000);
        assert!(s.folded(slot + 3_600_000 + 35_000));
        assert_eq!(s.jobs()[0].next_at_ms, Some(slot + 7_200_000 + 41_000));
        // An exact task runs on its slot and not before.
        let mut s = Schedules::default();
        s.add("c", &hourly(true), NOW);
        assert!(!s.folded(slot - 1_000));
    }

    #[test]
    fn the_cause_is_named_only_when_it_is_certain() {
        let mut s = Schedules::default();
        let cron = |p: &str| json!({"CronExpression":"* * * * *","ExactTiming":true,"Prompt":p});
        s.add("a", &cron("a"), NOW);
        s.add("b", &cron("b"), NOW);
        assert_eq!(s.ran(NOW + 61_000), None, "both were due");
        // A task's last run: its call completes first.
        assert!(s.end("a", true));
        assert_eq!(s.ran(NOW + 61_500).unwrap().prompt, "a");
        // The agent killed it: no run follows.
        assert!(s.end("b", false));
        assert_eq!(s.ran(NOW + 62_000), None);
        assert!(!s.end("b", true), "the stray second settle");
        assert!(s.owns("b"));
    }

    #[test]
    fn live_tasks_and_remembered_calls_are_bounded() {
        let mut s = Schedules::default();
        for i in 0..2 * CALLS_CAP {
            s.add(&i.to_string(), &json!({"DurationSeconds":1}), NOW);
        }
        assert_eq!(s.jobs().len(), SCHEDULE_JOBS_CAP);
        assert_eq!(s.calls.len(), CALLS_CAP);
    }
}
