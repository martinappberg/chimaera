//! The probe routes' answers: stale-while-revalidate, one probe per answer,
//! and partial answers that fill in as agents finish.
//!
//! Every answer an agent gives lives in [`ProbeState`]'s cache under its own
//! key (per workspace and agent). A reader takes it whatever its age (up to
//! [`STALE_MAX`]); one that is past [`CACHE_TTL`], or from before the user's
//! re-check (an older generation), or missing, starts a probe — ONE per key
//! ([`ProbeState::flights`]), joined by every other reader, never stacked.
//! The probe runs detached, so a reader that stops waiting never strands it,
//! and its answer lands in the cache (every answer, errors included: a
//! failure is asked again only once it is stale, never in a loop). A real
//! change ([`ProbeState::invalidate`]) drops every answer and makes any
//! probe in flight unable to land.
//!
//! A route [`settle`]s: it waits on [`ProbeState::landed`] until it can
//! answer —
//! - `partial=true`: as soon as some agent has an answer the caller's `have`
//!   (`agent:seq,…`) doesn't name, or nothing more is coming; each agent is
//!   marked `pending` (no answer yet) or `refreshing` (a newer one coming),
//!   and the caller asks again while anything is. Bounded by
//!   [`PARTIAL_BUDGET`] per ask.
//! - otherwise (an older UI): when every agent has an answer — a current one
//!   after `refresh=true` — or [`ROUTE_BUDGET`] passes, as before.

use std::collections::HashMap;

use futures::future::BoxFuture;
use futures::FutureExt;

use super::*;

/// What one partial ask waits at most. Well inside the client's abort
/// (`AGENT_PROBE_TIMEOUT_MS`): an ask that times out here answers with what
/// is in, and the client asks again.
const PARTIAL_BUDGET: Duration = Duration::from_secs(25);
/// Agents named in a `have` (there are five).
const HAVE_MAX: usize = 16;

static FLIGHT_IDS: AtomicU64 = AtomicU64::new(0);

/// The probe running for one key, under the generation it started in.
pub(crate) struct Flight {
    generation: u64,
    id: u64,
}

#[derive(serde::Deserialize, Default)]
pub(crate) struct ProbeQuery {
    #[serde(default)]
    pub(crate) refresh: bool,
    /// Answer as agents finish (see the module doc).
    #[serde(default)]
    pub(crate) partial: bool,
    /// `agent:seq,…`: the answers the caller already shows.
    #[serde(default)]
    pub(crate) have: Option<String>,
}

impl ProbeQuery {
    fn have(&self) -> HashMap<String, u64> {
        self.have
            .as_deref()
            .unwrap_or("")
            .split(',')
            .filter_map(|pair| {
                let (agent, seq) = pair.split_once(':')?;
                Some((agent.trim().to_string(), seq.trim().parse().ok()?))
            })
            .take(HAVE_MAX)
            .collect()
    }
}

/// A probe's hand on its own key: an answer it has before it is done (the
/// claude plugin list ahead of its details) lands at once.
#[derive(Clone)]
pub(super) struct Lander {
    state: Arc<AppState>,
    key: String,
    /// The cache generation the probe's answer belongs to; `None` for a
    /// probe whose caller takes the answer itself ([`Lander::unkept`]).
    generation: Option<u64>,
}

impl Lander {
    fn kept(state: &Arc<AppState>, key: String, generation: u64) -> Self {
        Lander {
            state: Arc::clone(state),
            key,
            generation: Some(generation),
        }
    }

    /// A hand for a probe run outside the cache (a sign-in's own check):
    /// its caller reads the returned answer directly, so a re-check, an
    /// install or another sign-in's `invalidate` elsewhere must never stop
    /// it — it is never superseded, and it lands nothing. It still queues
    /// at, takes and releases the gate like any probe.
    pub(super) fn unkept(state: &Arc<AppState>) -> Self {
        Lander {
            state: Arc::clone(state),
            key: String::new(),
            generation: None,
        }
    }

    /// The truth moved on since this probe began (a re-check, an install):
    /// nothing it finds can land. A probe looks right after it gets the
    /// gate and before each further CLI, and stops — releasing the gate and
    /// its flight — instead of running CLIs nobody will see. Never true for
    /// an unkept probe.
    pub(super) fn superseded(&self) -> bool {
        self.generation
            .is_some_and(|g| self.state.probes.generation.load(Ordering::Relaxed) != g)
    }

    /// What a superseded probe returns: it never lands (its generation is
    /// gone), so its shape is never read.
    pub(super) fn abandoned(&self) -> Value {
        tracing::debug!(key = %self.key, "agent probe superseded; stopped");
        json!({"superseded": true})
    }

    /// An answer ahead of the probe's own end (provisional); an unkept
    /// probe has no key to land under.
    pub(super) fn put(&self, value: Value) {
        if let Some(generation) = self.generation {
            self.state.probes.land(&self.key, value, generation, true);
        }
    }
}

/// One cached answer a route is built from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    /// `claude plugin list` (+ details), per workspace.
    Claude,
    /// codex's `skills/list` + `hooks/list` + `plugin/installed`, per root.
    CodexRaw,
    /// Antigravity's, Grok's or Cursor's native inventory, per workspace.
    Inventory(AgentKind),
    /// An agent's connections, per workspace.
    Connections(AgentKind),
}

impl Part {
    fn key(self, ws: &str, root: &Path) -> String {
        match self {
            Part::Claude => format!("{CLAUDE_KEY}{ws}"),
            Part::CodexRaw => format!("codex:{}", root.display()),
            Part::Inventory(kind) => format!("extensions:{}:{ws}", kind.as_str()),
            Part::Connections(kind) => format!("connections:{}:{ws}", kind.as_str()),
        }
    }

    fn probe(
        self,
        state: Arc<AppState>,
        ws: String,
        root: PathBuf,
        land: Lander,
    ) -> BoxFuture<'static, Value> {
        async move {
            match self {
                Part::Claude => super::claude_state(&state, &ws, &root, &land).await,
                Part::CodexRaw => super::codex_raw(&state, &ws, &root, &land).await,
                Part::Inventory(kind) => {
                    extensions::inventory(&state, &ws, &root, kind, &land).await
                }
                Part::Connections(kind) => {
                    connections::probe(&state, &ws, &root, kind, &land).await
                }
            }
        }
        .boxed()
    }
}

/// One part as a reader finds it.
#[derive(Clone, Debug)]
pub(super) struct Slot {
    pub(super) value: Option<Value>,
    seq: u64,
    age: Duration,
    /// From the current generation (not from before a re-check).
    current: bool,
    /// A probe for it is running.
    busy: bool,
    /// The answer is one its running probe landed ahead of its end.
    provisional: bool,
}

/// Removes its flight however the probe ends (a panic included), so a key
/// is never left busy forever, and wakes the waiting routes.
struct FlightGuard {
    state: Arc<AppState>,
    key: String,
    id: u64,
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        {
            let mut flights = crate::lock(&self.state.probes.flights);
            if flights.get(&self.key).is_some_and(|f| f.id == self.id) {
                flights.remove(&self.key);
            }
        }
        self.state.probes.landed.notify_waiters();
    }
}

/// `part`'s answer as it stands, starting its probe when it is missing,
/// stale or from before a re-check and none is running in this generation.
fn slot(state: &Arc<AppState>, ws: &str, root: &Path, part: Part) -> Slot {
    let probes = &state.probes;
    let key = part.key(ws, root);
    let generation = probes.generation.load(Ordering::Relaxed);
    let found = crate::lock(&probes.cache)
        .get(&key)
        .filter(|e| e.at.elapsed() < STALE_MAX)
        .map(|e| {
            (
                e.value.clone(),
                e.seq,
                e.at.elapsed(),
                e.generation == generation,
                e.provisional,
            )
        });
    let needs = found
        .as_ref()
        .is_none_or(|(_, _, age, current, _)| !current || *age >= CACHE_TTL);
    let busy = {
        let mut flights = crate::lock(&probes.flights);
        let running = flights
            .get(&key)
            .is_some_and(|f| f.generation == generation);
        if needs && !running {
            let id = FLIGHT_IDS.fetch_add(1, Ordering::Relaxed) + 1;
            flights.insert(key.clone(), Flight { generation, id });
            let guard = FlightGuard {
                state: Arc::clone(state),
                key: key.clone(),
                id,
            };
            let land = Lander::kept(state, key.clone(), generation);
            let probe = part.probe(
                Arc::clone(state),
                ws.to_string(),
                root.to_path_buf(),
                land.clone(),
            );
            tokio::spawn(async move {
                let started = Instant::now();
                let value = probe.await;
                // The answer lands and the flight ends in one step (flights
                // before cache, the one lock order): a reader sees the old
                // answer with its probe running, or the new one without.
                let landed = {
                    let probes = &land.state.probes;
                    let mut flights = crate::lock(&probes.flights);
                    let landed = probes.put(&land.key, value, generation);
                    if flights.get(&land.key).is_some_and(|f| f.id == id) {
                        flights.remove(&land.key);
                    }
                    landed
                };
                tracing::debug!(
                    key = %guard.key,
                    ms = started.elapsed().as_millis() as u64,
                    landed,
                    "agent probe answered"
                );
                drop(guard);
            });
            true
        } else {
            running
        }
    };
    match found {
        Some((value, seq, age, current, provisional)) => Slot {
            value: Some(value),
            seq,
            age,
            current,
            busy,
            provisional,
        },
        None => Slot {
            value: None,
            seq: 0,
            age: Duration::ZERO,
            current: false,
            busy,
            provisional: false,
        },
    }
}

/// `part`'s answer as it stands, whatever its age up to [`STALE_MAX`] and
/// whichever generation, without starting anything: no probe, no flight,
/// no gate (the `cached` read).
fn peek(state: &AppState, ws: &str, root: &Path, part: Part) -> Slot {
    let probes = &state.probes;
    let key = part.key(ws, root);
    let generation = probes.generation.load(Ordering::Relaxed);
    let busy = crate::lock(&probes.flights)
        .get(&key)
        .is_some_and(|f| f.generation == generation);
    match crate::lock(&probes.cache)
        .get(&key)
        .filter(|e| e.at.elapsed() < STALE_MAX)
    {
        Some(e) => Slot {
            value: Some(e.value.clone()),
            seq: e.seq,
            age: e.at.elapsed(),
            current: e.generation == generation,
            busy,
            provisional: e.provisional,
        },
        None => Slot {
            value: None,
            seq: 0,
            age: Duration::ZERO,
            current: false,
            busy,
            provisional: false,
        },
    }
}

/// Each agent's parts as the cache holds them now, in `plan` order —
/// never starting a probe (see [`peek`]).
pub(super) fn cached(
    state: &AppState,
    ws: &str,
    root: &Path,
    plan: &[(AgentKind, &[Part])],
) -> Vec<AgentView> {
    plan.iter()
        .map(|(kind, parts)| AgentView {
            kind: *kind,
            parts: parts.iter().map(|p| peek(state, ws, root, *p)).collect(),
        })
        .collect()
}

/// One agent's parts in a route.
#[derive(Debug)]
pub(super) struct AgentView {
    pub(super) kind: AgentKind,
    pub(super) parts: Vec<Slot>,
}

impl AgentView {
    fn ready(&self) -> bool {
        self.parts.iter().all(|p| p.value.is_some())
    }

    /// Ready, and no part is an answer its probe is still finishing: what a
    /// full (non-partial) reader waits for.
    fn complete(&self) -> bool {
        self.parts
            .iter()
            .all(|p| p.value.is_some() && !(p.provisional && p.busy))
    }

    /// Changes whenever any part's answer does (seqs only grow).
    fn seq(&self) -> u64 {
        self.parts.iter().map(|p| p.seq).sum()
    }

    fn busy(&self) -> bool {
        self.parts.iter().any(|p| p.busy)
    }

    fn current(&self) -> bool {
        self.parts.iter().all(|p| p.current)
    }

    pub(super) fn value(&self, i: usize) -> Option<&Value> {
        self.parts.get(i).and_then(|p| p.value.as_ref())
    }

    /// The fields a partial reader follows, added to the agent's section:
    /// `seq` (what to name in `have`), `age_ms`, and `pending` (no answer
    /// yet) or `refreshing` (an answer, and a newer one coming), each only
    /// when true.
    pub(super) fn mark(&self, section: &mut Value) {
        let Some(section) = section.as_object_mut() else {
            return;
        };
        section.insert("seq".into(), json!(self.seq()));
        let age = self.parts.iter().map(|p| p.age).max().unwrap_or_default();
        section.insert("age_ms".into(), json!(age.as_millis() as u64));
        if !self.ready() {
            section.insert("pending".into(), json!(true));
        } else if self.busy() {
            section.insert("refreshing".into(), json!(true));
        }
    }
}

fn views(
    state: &Arc<AppState>,
    ws: &str,
    root: &Path,
    plan: &[(AgentKind, &[Part])],
) -> Vec<AgentView> {
    plan.iter()
        .map(|(kind, parts)| AgentView {
            kind: *kind,
            parts: parts.iter().map(|p| slot(state, ws, root, *p)).collect(),
        })
        .collect()
}

/// Whether a route can answer now (see the module doc).
fn answerable(views: &[AgentView], query: &ProbeQuery, have: &HashMap<String, u64>) -> bool {
    if query.partial {
        let news = views
            .iter()
            .any(|v| v.ready() && have.get(v.kind.as_str()) != Some(&v.seq()));
        let settled = views.iter().all(|v| v.ready() && !v.busy());
        news || settled
    } else if query.refresh {
        views.iter().all(|v| v.complete() && v.current())
    } else {
        views.iter().all(AgentView::complete)
    }
}

/// Wait until the route can answer (or its budget passes) and return each
/// agent's parts, in `plan` order.
pub(super) async fn settle(
    state: &Arc<AppState>,
    ws: &str,
    root: &Path,
    plan: &[(AgentKind, &[Part])],
    query: &ProbeQuery,
) -> Vec<AgentView> {
    let started = tokio::time::Instant::now();
    let deadline = started
        + if query.partial {
            PARTIAL_BUDGET
        } else {
            ROUTE_BUDGET
        };
    let have = query.have();
    loop {
        // Registered before looking, so an answer landing in between wakes us.
        let notified = state.probes.landed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let found = views(state, ws, root, plan);
        let done = answerable(&found, query, &have);
        if done || tokio::time::Instant::now() >= deadline {
            tracing::debug!(
                ms = started.elapsed().as_millis() as u64,
                partial = query.partial,
                complete = done,
                pending = found.iter().filter(|v| !v.ready()).count(),
                refreshing = found.iter().filter(|v| v.ready() && v.busy()).count(),
                "agent probe route answered"
            );
            return found;
        }
        tokio::select! {
            () = &mut notified => {}
            () = tokio::time::sleep_until(deadline) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(
        kind: AgentKind,
        value: Option<Value>,
        seq: u64,
        busy: bool,
        current: bool,
    ) -> AgentView {
        AgentView {
            kind,
            parts: vec![Slot {
                value,
                seq,
                age: Duration::ZERO,
                current,
                busy,
                provisional: false,
            }],
        }
    }

    #[test]
    fn have_parses_agent_seq_pairs_and_ignores_junk() {
        let q = ProbeQuery {
            have: Some("claude:4, codex:x,grok,cursor:9".into()),
            ..ProbeQuery::default()
        };
        let have = q.have();
        assert_eq!(have.get("claude"), Some(&4));
        assert_eq!(have.get("cursor"), Some(&9));
        assert_eq!(have.len(), 2);
    }

    /// A partial ask answers on news or when nothing more is coming; a full
    /// one waits for every agent (a current answer after a re-check).
    #[test]
    fn a_route_answers_on_news_or_when_settled() {
        let partial = ProbeQuery {
            partial: true,
            have: Some("claude:3".into()),
            ..ProbeQuery::default()
        };
        let have = partial.have();
        let shown = view(AgentKind::Claude, Some(json!(1)), 3, false, true);
        let coming = view(AgentKind::Codex, None, 0, true, false);
        assert!(
            !answerable(&[shown, coming], &partial, &have),
            "nothing new yet"
        );
        let shown = view(AgentKind::Claude, Some(json!(1)), 3, false, true);
        let landed = view(AgentKind::Codex, Some(json!(2)), 5, false, true);
        assert!(
            answerable(&[shown, landed], &partial, &have),
            "codex is news"
        );
        let refreshed = view(AgentKind::Claude, Some(json!(1)), 7, false, true);
        assert!(
            answerable(&[refreshed], &partial, &have),
            "a newer claude answer"
        );
        let all_shown = view(AgentKind::Claude, Some(json!(1)), 3, false, true);
        assert!(
            answerable(&[all_shown], &partial, &have),
            "settled: stop asking"
        );
        let revalidating = view(AgentKind::Claude, Some(json!(1)), 3, true, false);
        assert!(
            !answerable(&[revalidating], &partial, &have),
            "wait for the newer one"
        );

        let full = ProbeQuery::default();
        let stale = view(AgentKind::Claude, Some(json!(1)), 3, true, false);
        assert!(
            answerable(&[stale], &full, &HashMap::new()),
            "a stale answer serves"
        );
        let refresh = ProbeQuery {
            refresh: true,
            ..ProbeQuery::default()
        };
        let stale = view(AgentKind::Claude, Some(json!(1)), 3, true, false);
        assert!(
            !answerable(&[stale], &refresh, &HashMap::new()),
            "a re-check waits"
        );
    }

    /// claude's list ahead of its details: a partial reader shows it, a
    /// full one waits for the probe's own end (or for a probe that died).
    #[test]
    fn a_provisional_answer_is_news_but_not_complete() {
        let mut early = view(AgentKind::Claude, Some(json!(1)), 2, true, true);
        early.parts[0].provisional = true;
        let partial = ProbeQuery {
            partial: true,
            ..ProbeQuery::default()
        };
        assert!(answerable(
            std::slice::from_ref(&early),
            &partial,
            &HashMap::new()
        ));
        assert!(!answerable(
            std::slice::from_ref(&early),
            &ProbeQuery::default(),
            &HashMap::new()
        ));
        early.parts[0].busy = false;
        assert!(answerable(
            &[early],
            &ProbeQuery::default(),
            &HashMap::new()
        ));
    }

    #[test]
    fn marks_say_pending_or_refreshing() {
        let mut section = json!({"agent": "codex"});
        view(AgentKind::Codex, None, 0, true, false).mark(&mut section);
        assert_eq!(section["pending"], true);
        assert!(section.get("refreshing").is_none());
        let mut section = json!({"agent": "codex"});
        view(AgentKind::Codex, Some(json!(1)), 4, true, false).mark(&mut section);
        assert_eq!(section["refreshing"], true);
        assert_eq!(section["seq"], 4);
        assert!(section.get("pending").is_none());
        let mut section = json!({"agent": "codex"});
        view(AgentKind::Codex, Some(json!(1)), 4, false, true).mark(&mut section);
        assert!(section.get("pending").is_none() && section.get("refreshing").is_none());
    }
}
