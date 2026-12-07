//! The plugin host's runtime: WASM components (`chimaera:plugin`, the WIT in
//! `crates/chimaera-plugin-api/wit`) under wasmtime, one sandboxed instance
//! per (plugin, workspace). Design: docs/design/plugin-system-plan.md ("The host").
//!
//! - **One engine per process**, built on first use (Cranelift, epoch
//!   interruption, a 64 MiB virtual reservation per memory instead of 4 GiB:
//!   login nodes run under `ulimit -v`). Each component compiles once per
//!   cache lifetime, off the reactor (two builds per id, 32 ids), as a task
//!   of its own that no waiter can cancel: a caller that gives up leaves the
//!   compile running for the next one. At most `COMPILES_AT_ONCE` builds
//!   compile at once daemon-wide.
//! - **What a build offers agents never waits past an agent's patience.**
//!   The offer (tools, paragraph) is the build's, asked of a detached
//!   instance and kept in memory and on disk (`offers.rs`), found by one
//!   un-cancellable task per build; the gate is checked again after every
//!   compile and before every instance is made; a session
//!   whose build has no offer yet waits `OFFER_WAIT`, then gets a
//!   provisional one from the manifest (never kept). A call waits for its
//!   compile at most `COMPILE_WAIT` (a hook `HOOK_COMPILE_WAIT`; background
//!   events as long as it takes), then says the plugin is still starting.
//!   No compiled component is kept on disk: wasmtime's `deserialize`
//!   trusts its input, which needs its own review first.
//! - **One ticker thread** bumps the engine's epoch every 100 ms; a store's
//!   deadline callback yields to tokio on each tick and interrupts the guest
//!   once the call's wall-clock budget is spent. The deadline starts at 0, so
//!   it is armed before every call (an unarmed store traps at once).
//! - **Guest code runs on its own two threads** (`on_guest_threads`), never
//!   on the daemon's async workers: a guest is CPU in 100 ms slices for up
//!   to its whole budget, and those few workers carry every chat stream and
//!   socket. Host functions still run in the daemon's runtime context, so
//!   whatever they start belongs to it as before.
//! - **Instances** are created lazily, one call at a time each (an async
//!   mutex), at most `MAX_INSTANCES` daemon-wide (least recently used idle slot goes),
//!   and dropped after `IDLE` (swept on access — no polling task).
//! - **A build the host can't run** (it doesn't compile, or its imports
//!   don't link) is remembered per daemon so it isn't recompiled per call,
//!   reported as the plugin's fault, and forgotten when the user switches
//!   the plugin off and on or its `current` moves — the user's retry.
//! - **A trap costs the instance, never the daemon**: the store is dropped
//!   and re-created on the next call (~20 µs). `FAULT_LIMIT` traps within
//!   `FAULT_WINDOW` mark the plugin faulted in that workspace until the user
//!   switches it off and on.
//! - **Traps ride Unix signal handlers on macOS too**
//!   (`macos_use_mach_ports(false)`): wasmtime's default Mach-port thread
//!   aborts the whole daemon when a caught signal — SIGCHLD from an ending
//!   PTY shell — interrupts its `mach_msg`.
//! - Linear memory is capped per instance (`MEMORY_CAP`); WASI grants
//!   nothing (no files, env, args, network); the guest's stderr is kept
//!   (last `STDERR_CAP` bytes) only to log why a call trapped.
//! - **A build is its SHA-256**: compiled components, offers and live
//!   instances are keyed by the component's digest, so a plugin whose
//!   `current` moved (an update, a rollback) never runs the old code — even
//!   a call that raced the change re-instantiates. `forget_plugin` drops
//!   the rest at once.
//! - **Events reach only the plugins that declared them**
//!   (`provides.events`): a hook never instantiates a plugin that has no
//!   use for it.
//!
//! Every host function the guest may call is in `hostfns.rs`, bounded there.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, ResourceLimiter, Store, UpdateDeadline};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use super::offers::RawOffer;
use super::Manifest;
use crate::AppState;

/// The 0.6 world (`wit/`): what the host implements and speaks inside.
pub(crate) mod v6 {
    wasmtime::component::bindgen!({
        world: "chimaera-plugin",
        path: "../chimaera-plugin-api/wit",
        imports: { default: async },
        exports: { default: async },
    });
}

/// The 0.5 world (`wit-0.5/`), served unchanged beside 0.6: the same
/// exports, and the imports without 0.6's `tool-read`, under its own
/// package version. Its `types` interface is 0.6's word for word, so the
/// bindings reuse 0.6's Rust types (a component's values are checked by
/// shape, not by package name) and nothing is translated at the edge
/// (`hostfns::v5_host`, `invoke_v5`).
pub(crate) mod v5 {
    wasmtime::component::bindgen!({
        world: "chimaera-plugin",
        path: "../chimaera-plugin-api/wit-0.5",
        imports: { default: async },
        exports: { default: async },
        with: {
            "chimaera:plugin/types@0.5.0": super::v6::chimaera::plugin::types,
        },
    });
}

/// The 0.4 world (`wit-0.4/`), served unchanged beside 0.5: the same
/// exports, and the imports without 0.5's `package-read`, `package-write`,
/// `held` and `watch-hold`, under its own package version; its `event` has
/// no `hold-ended`. The host translates its types at the edge
/// (`hostfns::v4_host`, `invoke_v4`).
pub(crate) mod v4 {
    wasmtime::component::bindgen!({
        world: "chimaera-plugin",
        path: "../chimaera-plugin-api/wit-0.4",
        imports: { default: async },
        exports: { default: async },
    });
}

/// The 0.3 world (`wit-0.3/`), served unchanged beside 0.4: the same
/// exports, and the imports without 0.4's `web-call`, `web-call-result`
/// and `reveal`, under its own package version; the host translates its
/// types at the edge (`hostfns::v3_host`, `invoke_v3`).
pub(crate) mod v3 {
    wasmtime::component::bindgen!({
        world: "chimaera-plugin",
        path: "../chimaera-plugin-api/wit-0.3",
        imports: { default: async },
        exports: { default: async },
    });
}

/// The 0.2 world (`wit-0.2/`), served unchanged beside 0.3: the same
/// imports and exports without `web`, under its own package version; the
/// host translates its types at the edge (`hostfns::v2_host`, `invoke_v2`).
pub(crate) mod v2 {
    wasmtime::component::bindgen!({
        world: "chimaera-plugin",
        path: "../chimaera-plugin-api/wit-0.2",
        imports: { default: async },
        exports: { default: async },
    });
}

/// The 0.1 world (`wit-0.1/`), served unchanged beside 0.2: a component
/// built against it instantiates through these bindings, and the host
/// translates its few types at the edge (`v1_*` below).
pub(crate) mod v1 {
    wasmtime::component::bindgen!({
        world: "chimaera-plugin",
        path: "../chimaera-plugin-api/wit-0.1",
        imports: { default: async },
        exports: { default: async },
    });
}

pub(crate) use v6::chimaera::plugin::types as wit;

/// Wall-clock budget for `tools`, `instructions`, `call-tool`, `query` and
/// `on-event`; `knowledge` (a whole reader pass) gets `KNOWLEDGE_BUDGET`.
const CALL_BUDGET: Duration = Duration::from_secs(5);
const KNOWLEDGE_BUDGET: Duration = Duration::from_secs(30);
/// Past the budget, a call still waiting (a host function stuck on a slow
/// filesystem, where no guest code runs to be interrupted) is abandoned.
const HOST_GRACE: Duration = Duration::from_secs(2);
/// The most wall-clock time host functions may add to one call's budget
/// (`HostState::host_work`): hashing and splicing a 256 MiB package takes
/// seconds of host time, which must not count against the guest's own 5 s.
const HOST_WORK_MAX: Duration = Duration::from_secs(120);
/// The epoch tick: the resolution of every deadline, and the longest slice
/// of guest CPU between two yields.
const TICK: Duration = Duration::from_millis(100);
/// Threads that poll guest calls (`on_guest_threads`). Calls into one
/// instance are serialized anyway; more CPU-bound guests than this share
/// them a `TICK` at a time, without touching the daemon's own workers.
const GUEST_THREADS: usize = 2;
/// Linear memory per instance.
const MEMORY_CAP: usize = 64 << 20;
/// Linear memory of every instance together, daemon-wide: `MAX_INSTANCES`
/// at their own cap would be 4 GiB on a host the daemon shares.
const GUEST_MEMORY_CAP: usize = 512 << 20;
const TABLE_ELEMENTS_CAP: usize = 65_536;
const MAX_INSTANCES: usize = 64;
const IDLE: Duration = Duration::from_secs(10 * 60);
const FAULT_LIMIT: usize = 5;
/// Compiled builds kept per plugin id: the running one and the one before
/// (a rollback runs it again without a compile). Older builds are dropped.
const COMPILED_PER_ID: usize = 2;
const COMPILED_IDS: usize = 32;
const FAULT_WINDOW: Duration = Duration::from_secs(60);
/// The guest's stderr kept per instance (its tail; a panic message).
const STDERR_CAP: usize = 4 * 1024;
/// What a plugin may hand back, whatever it returns: a tool result's text,
/// the instruction paragraph, a hook line.
const RESULT_MAX: usize = 256 * 1024;
const INSTRUCTIONS_MAX: usize = 8 * 1024;
/// A tool's description and input schema, as offered to agents: they ride
/// every session's `tools/list`, beside the core tools.
const TOOL_DESCRIPTION_MAX: usize = 2 * 1024;
const TOOL_SCHEMA_MAX: usize = 16 * 1024;
/// Every tool schema of one plugin together.
const TOOL_SCHEMAS_TOTAL_MAX: usize = 256 * 1024;
const HOOK_LINE_MAX: usize = 1024;
/// A Knowledge snapshot's JSON (the view's whole data, cached per
/// workspace) and its stamp: a real `.living/` of ~300 findings, ~160
/// decisions and ~300 learnings is well under a MiB.
pub(crate) const SNAPSHOT_MAX: usize = 4 << 20;
const STAMP_MAX: usize = 1 << 20;
/// Why a provider couldn't read, in its own words: shown on the Knowledge
/// view and logged, so bounded like a hook line.
const KNOWLEDGE_ERROR_MAX: usize = 1024;
/// How long `initialize` and `tools/list` wait for a build's offer before
/// answering a provisional one from the manifest: an agent's MCP client
/// gives a server 30 s to connect (Claude Code), and both requests must
/// fit inside that.
const OFFER_WAIT: Duration = Duration::from_secs(8);
/// How long a call waits for its build to compile before answering that the
/// plugin is still starting: inside Codex's default 60 s MCP tool timeout.
const COMPILE_WAIT: Duration = Duration::from_secs(40);
/// A hook's line is optional context on the agent's own turn: a hook never
/// holds the turn longer than a call's budget for a compile.
const HOOK_COMPILE_WAIT: Duration = CALL_BUDGET;
/// `emit` frames kept for the `/ws/events` clients, and one frame's size.
const EVENTS_KEPT: usize = 256;
pub(crate) const EVENT_MAX: usize = 16 * 1024;

/// A compiled build, pre-linked for the world its manifest's `api` names.
#[derive(Clone)]
enum Pre {
    V1(v1::ChimaeraPluginPre<HostState>),
    V2(v2::ChimaeraPluginPre<HostState>),
    V3(v3::ChimaeraPluginPre<HostState>),
    V4(v4::ChimaeraPluginPre<HostState>),
    V5(v5::ChimaeraPluginPre<HostState>),
    V6(v6::ChimaeraPluginPre<HostState>),
}

/// A live instance's bindings, of the world it was built against.
enum Bindings {
    V1(v1::ChimaeraPlugin),
    V2(v2::ChimaeraPlugin),
    V3(v3::ChimaeraPlugin),
    V4(v4::ChimaeraPlugin),
    V5(v5::ChimaeraPlugin),
    V6(v6::ChimaeraPlugin),
}

/// One plugin's compiled builds by SHA-256, most recently used first. Only
/// builds that compiled: why one can't is the daemon's (`refused`).
type Builds = VecDeque<(Arc<str>, Pre)>;

/// The process-wide half: engine, linker, compiled components. A test
/// process builds many `AppState`s; they share this, as one daemon would.
struct Shared {
    engine: Engine,
    linker: Linker<HostState>,
    /// Held only to look up or record a build, never across a compile: one
    /// slow compile must not stall every other plugin's calls.
    compiled: Mutex<Compiled>,
}

/// One compile's outcome, shared by every call that asked for that build
/// while it ran. The compile is its own task: a waiter that goes away (an
/// MCP client that gave up) neither cancels it nor loses its result.
type Compiling = tokio::sync::watch::Receiver<Option<Result<Pre, String>>>;

#[derive(Default)]
struct Compiled {
    /// plugin id → its pre-instantiated builds by SHA-256, most recently
    /// used first, at most `COMPILED_PER_ID`.
    builds: VecDeque<(String, Builds)>,
    /// Builds compiling now: a second caller waits on the first's compile.
    inflight: HashMap<BuildKey, Compiling>,
}

impl Compiled {
    /// `id`'s build `sha`, made most recently used, if it is compiled.
    fn hit(&mut self, id: &str, sha: &str) -> Option<Pre> {
        let at = self.builds.iter().position(|(i, _)| i == id)?;
        let (id, mut builds) = self.builds.remove(at).expect("found above");
        let found = builds.iter().position(|(s, _)| &**s == sha).map(|at| {
            let build = builds.remove(at).expect("found above");
            let pre = build.1.clone();
            builds.push_front(build);
            pre
        });
        self.builds.push_front((id, builds));
        found
    }

    fn keep(&mut self, id: &str, sha: Arc<str>, pre: Pre) {
        let mut builds = self
            .builds
            .iter()
            .position(|(i, _)| i == id)
            .and_then(|at| self.builds.remove(at))
            .map(|(_, builds)| builds)
            .unwrap_or_default();
        builds.retain(|(s, _)| *s != sha);
        builds.push_front((sha, pre));
        builds.truncate(COMPILED_PER_ID);
        self.builds.push_front((id.to_string(), builds));
        self.builds.truncate(COMPILED_IDS);
    }
}

static SHARED: OnceLock<Result<Shared, String>> = OnceLock::new();

fn shared() -> Result<&'static Shared, String> {
    SHARED
        .get_or_init(|| build_shared().map_err(|e| format!("the plugin engine failed: {e:#}")))
        .as_ref()
        .map_err(Clone::clone)
}

fn build_shared() -> wasmtime::Result<Shared> {
    let mut config = Config::new();
    // `Config::async_support` is a deprecated no-op in wasmtime 49: the
    // `_async` calls and async host functions imply it.
    config.epoch_interruption(true);
    config.memory_reservation(MEMORY_CAP as u64);
    config.memory_guard_size(64 << 10);
    config.memory_reservation_for_growth(0);
    // Unix signal handlers, not wasmtime's Mach-port thread: that thread
    // aborts the whole process when a caught signal (a child's SIGCHLD,
    // which tokio handles) interrupts its mach_msg. No-op off macOS.
    config.macos_use_mach_ports(false);
    let engine = Engine::new(&config)?;
    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
    // Every world in one linker: their imports are versioned
    // (`chimaera:plugin/host@0.1.0`, … `…@0.6.0`), so they never collide.
    v1::ChimaeraPlugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)?;
    v2::ChimaeraPlugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)?;
    v3::ChimaeraPlugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)?;
    v4::ChimaeraPlugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)?;
    v5::ChimaeraPlugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)?;
    v6::ChimaeraPlugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)?;
    // The daemon's one ticker: it only bumps an atomic, 10 times a second,
    // and only once a plugin has been used.
    let ticking = engine.clone();
    std::thread::Builder::new()
        .name("plugin-epoch".into())
        .spawn(move || loop {
            std::thread::sleep(TICK);
            ticking.increment_epoch();
        })?;
    Ok(Shared {
        engine,
        linker,
        compiled: Mutex::new(Compiled::default()),
    })
}

/// The runtime whose threads poll guest calls, built on first use and never
/// shut down. None when its threads could not be started (a host at its
/// thread limit): calls then run on the caller's task, as they once did.
fn guest_runtime() -> Option<&'static tokio::runtime::Runtime> {
    static GUEST: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    GUEST
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(GUEST_THREADS)
                // Host work goes to the daemon's blocking pool (`InHome`);
                // this one only catches a stray drop.
                .max_blocking_threads(GUEST_THREADS)
                .thread_name("plugin-guest")
                .enable_all()
                .build()
                .map_err(|e| {
                    tracing::warn!(error = %e, "plugin guest threads did not start; guests run on the daemon's workers")
                })
                .ok()
        })
        .as_ref()
}

/// `fut` run to its end on the guest threads, awaited by the caller.
///
/// A guest call is CPU-bound between its epoch yields (a `TICK`) for up to
/// its whole budget: polled on the daemon's async workers, a busy plugin
/// would hold one of them for 100 ms at a time while chat streams and
/// sockets wait behind it. Here only the polling moves: `InHome` keeps the
/// caller's runtime as the current one, so what host functions start
/// (`tokio::spawn` of a job or a package write, timers, sockets,
/// `spawn_blocking`) is the daemon's, as before.
///
/// A caller that goes away aborts the task (`AbortOnDrop`). Abort is not
/// immediate: `fut`, and the instance it owns, is dropped at the guest's
/// next yield (up to one `TICK` of guest CPU) or once the host function it
/// is inside returns to an await, while the caller is already gone. So
/// whatever must outlive the instance (the slot's lock) goes into `fut`
/// with it (`in_slot`), never stays with the caller. `Err` only when the
/// task was cancelled without that, which a runtime never shut down does
/// not do; a panic is the caller's again.
async fn on_guest_threads<F>(fut: F) -> Result<F::Output, String>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    use tracing::Instrument;
    let (Some(guest), Ok(home)) = (guest_runtime(), tokio::runtime::Handle::try_current()) else {
        return Ok(fut.await);
    };
    let fut = Box::pin(fut.in_current_span());
    let mut task = AbortOnDrop(guest.spawn(InHome {
        home,
        fut: Some(fut),
    }));
    match (&mut task.0).await {
        Ok(out) => Ok(out),
        Err(err) if err.is_panic() => std::panic::resume_unwind(err.into_panic()),
        Err(err) => Err(format!("the call was cancelled: {err}")),
    }
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A future polled, and dropped, with `home` as the current runtime,
/// whichever runtime's thread does it (`tokio_util::context::TokioContext`,
/// plus the drop).
struct InHome<F> {
    home: tokio::runtime::Handle,
    fut: Option<Pin<Box<F>>>,
}

impl<F: Future> Future for InHome<F> {
    type Output = F::Output;

    fn poll(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<F::Output> {
        let this = &mut *self;
        let _home = this.home.enter();
        let Some(fut) = this.fut.as_mut() else {
            return std::task::Poll::Pending;
        };
        let out = fut.as_mut().poll(cx);
        if out.is_ready() {
            this.fut = None;
        }
        out
    }
}

impl<F> Drop for InHome<F> {
    fn drop(&mut self) {
        if let Some(fut) = self.fut.take() {
            let _home = self.home.enter();
            drop(fut);
        }
    }
}

/// The component for `m`'s build, compiled on first use (Cranelift: tens
/// of ms of CPU, so on the blocking pool) and kept while it is one of the
/// plugin's last `COMPILED_PER_ID` builds. Calls for a build that is
/// compiling wait on that one compile; calls for any other build don't wait
/// at all. A failure isn't kept here: the caller remembers it
/// (`PluginRuntime::refused`), where a retry clears it.
async fn component(m: &Manifest) -> Result<Pre, String> {
    // A compile task that ended without an answer (its runtime shut down
    // under it) is started again, once.
    for _ in 0..2 {
        match begin_compile(m)? {
            Begun::Ready(pre) => return Ok(pre),
            Begun::Waiting(rx) => {
                if let Some(result) = compiled(rx).await {
                    return result;
                }
            }
        }
    }
    Err(format!("{}: its compile ended without an answer", m.name))
}

/// `component`, waiting at most `wait`: None when the compile is still
/// running then (it goes on; the next caller finds it done or joins it).
async fn component_within(m: &Manifest, wait: Duration) -> Option<Result<Pre, String>> {
    tokio::time::timeout(wait, component(m)).await.ok()
}

enum Begun {
    Ready(Pre),
    Waiting(Compiling),
}

/// `m`'s build if it is compiled, else the compile in flight for it,
/// started now if there is none.
fn begin_compile(m: &Manifest) -> Result<Begun, String> {
    let shared = shared()?;
    let key: BuildKey = (m.id.clone(), m.wasm.sha256.clone());
    let mut compiled = crate::lock(&shared.compiled);
    if let Some(pre) = compiled.hit(&m.id, &m.wasm.sha256) {
        return Ok(Begun::Ready(pre));
    }
    if let Some(rx) = compiled.inflight.get(&key) {
        // The task removes its entry before it answers, so an entry whose
        // task is gone (`has_changed` errs once the sender dropped) was
        // never answered: start it again rather than wait on it forever.
        if rx.has_changed().is_ok() {
            return Ok(Begun::Waiting(rx.clone()));
        }
        compiled.inflight.remove(&key);
    }
    let (tx, rx) = tokio::sync::watch::channel(None);
    compiled.inflight.insert(key.clone(), rx.clone());
    drop(compiled);
    let m = m.clone();
    let mine = rx.clone();
    tokio::spawn(async move {
        #[cfg(test)]
        if let Some(delay) = test_value(&COMPILE_DELAY, &m.id) {
            tokio::time::sleep(delay).await;
        }
        // A compile waiting its turn holds no lock: other builds' cache hits
        // and the waits bounded by `OFFER_WAIT` / `COMPILE_WAIT` go on.
        let slot = COMPILE_SLOTS.acquire().await;
        #[cfg(test)]
        let in_slot = InSlot::enter(&m.id);
        let result = compile(shared, &m).await;
        // The test count leaves before the slot does and before the answer
        // goes out: the next build never counts beside this one, and a
        // waiter the answer wakes reads the count settled.
        #[cfg(test)]
        drop(in_slot);
        drop(slot);
        // Recorded and released in one step: a caller that misses the
        // cache after this finds the build there, never a second compile.
        {
            let mut compiled = crate::lock(&shared.compiled);
            if let Ok(pre) = &result {
                if compiled.hit(&m.id, &m.wasm.sha256).is_none() {
                    compiled.keep(&m.id, m.wasm.sha256.clone(), pre.clone());
                }
            }
            if compiled
                .inflight
                .get(&key)
                .is_some_and(|c| c.same_channel(&mine))
            {
                compiled.inflight.remove(&key);
            }
        }
        // Nobody waiting is fine: the build is in the cache.
        let _ = tx.send(Some(result));
    });
    Ok(Begun::Waiting(rx))
}

/// Builds compiling at once, daemon-wide: a session that connects with
/// several plugins active asks them all together (`tools::offered`), and
/// each compile is a core of Cranelift and its memory on a host the daemon
/// may share. One compile per build is the `inflight` map's.
const COMPILES_AT_ONCE: usize = 2;
static COMPILE_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(COMPILES_AT_ONCE);

/// The compile's answer; None when its task ended without one.
async fn compiled(mut rx: Compiling) -> Option<Result<Pre, String>> {
    match rx.wait_for(Option::is_some).await {
        Ok(done) => (*done).clone(),
        Err(_) => None,
    }
}

/// Tests only: drop `id`'s compiled builds, as a restarted daemon has none.
#[cfg(test)]
pub(crate) fn forget_compiled_for_tests(id: &str) {
    if let Ok(shared) = shared() {
        crate::lock(&shared.compiled)
            .builds
            .retain(|(i, _)| i != id);
    }
}

/// Tests only: per-plugin-id hooks (tests run in parallel, so each keys
/// its own ids).
#[cfg(test)]
type TestHook<T> = Mutex<Vec<(String, T)>>;

#[cfg(test)]
fn test_value<T: Copy>(hook: &TestHook<T>, id: &str) -> Option<T> {
    crate::lock(hook)
        .iter()
        .find(|(i, _)| i == id)
        .map(|(_, v)| *v)
}

#[cfg(test)]
fn set_test_value<T>(hook: &TestHook<T>, id: &str, value: Option<T>) {
    let mut hook = crate::lock(hook);
    hook.retain(|(i, _)| i != id);
    if let Some(value) = value {
        hook.push((id.to_string(), value));
    }
}

/// Tests only: a compile of these ids is slow this long before it takes a
/// compile slot (a large component on a slow login node, without holding a
/// slot every other test's compile would wait for).
#[cfg(test)]
static COMPILE_DELAY: TestHook<Duration> = Mutex::new(Vec::new());
/// Tests only: a compile of these ids holds its slot this long.
#[cfg(test)]
static COMPILE_HOLD: TestHook<Duration> = Mutex::new(Vec::new());
/// Tests only: a compile of these ids fails.
#[cfg(test)]
static COMPILE_FAIL: TestHook<()> = Mutex::new(Vec::new());
/// Tests only: a detached `tools` / `instructions` ask of these ids fails,
/// as a trap would.
#[cfg(test)]
static ASK_FAIL: TestHook<()> = Mutex::new(Vec::new());
/// Tests only: a detached ask of these ids runs out of its budget.
#[cfg(test)]
static ASK_SLOW: TestHook<()> = Mutex::new(Vec::new());
/// Tests only: compiles started, per plugin id.
#[cfg(test)]
static COMPILES: TestHook<usize> = Mutex::new(Vec::new());
/// Tests only: instances made, per (plugin id, build).
#[cfg(test)]
static INSTANCES: TestHook<usize> = Mutex::new(Vec::new());
/// Tests only: tasks finding an offer alive now, per (plugin id, build),
/// in any runtime. A `reset` (a switch flipped) or `forget_plugin` lets a
/// task still asking go on beside the next caller's own, and each stores
/// what it found when it ends: a test that writes a kept file first waits
/// for none.
#[cfg(test)]
static FINDS: TestHook<usize> = Mutex::new(Vec::new());
/// Tests only: builds with a `COMPILE_HOLD` in a compile slot now, and the
/// most there were since the test reset it. Counted by the task that holds
/// the slot, and left as its compile returns (or when the task is dropped,
/// a runtime shutting down included). Only held builds count, so other
/// tests' compiles never do.
#[cfg(test)]
static IN_SLOT: Mutex<(usize, usize)> = Mutex::new((0, 0));

#[cfg(test)]
struct InSlot(bool);

#[cfg(test)]
impl InSlot {
    fn enter(id: &str) -> InSlot {
        let held = test_value(&COMPILE_HOLD, id).is_some();
        if held {
            let mut slots = crate::lock(&IN_SLOT);
            slots.0 += 1;
            slots.1 = slots.1.max(slots.0);
        }
        InSlot(held)
    }
}

#[cfg(test)]
impl Drop for InSlot {
    fn drop(&mut self) {
        if self.0 {
            crate::lock(&IN_SLOT).0 -= 1;
        }
    }
}

#[cfg(test)]
pub(crate) fn set_compile_delay_for_tests(id: &str, delay: Option<Duration>) {
    set_test_value(&COMPILE_DELAY, id, delay);
}

#[cfg(test)]
pub(crate) fn set_compile_failure_for_tests(id: &str, fail: bool) {
    set_test_value(&COMPILE_FAIL, id, fail.then_some(()));
}

#[cfg(test)]
pub(crate) fn set_ask_failure_for_tests(id: &str, fail: bool) {
    set_test_value(&ASK_FAIL, id, fail.then_some(()));
}

#[cfg(test)]
pub(crate) fn set_ask_timeout_for_tests(id: &str, slow: bool) {
    set_test_value(&ASK_SLOW, id, slow.then_some(()));
}

#[cfg(test)]
pub(crate) fn compiles_for_tests(id: &str) -> usize {
    test_value(&COMPILES, id).unwrap_or(0)
}

/// Tests only: whether `m`'s build is compiled (and kept).
#[cfg(test)]
pub(crate) fn compiled_for_tests(m: &Manifest) -> bool {
    shared().is_ok_and(|shared| {
        crate::lock(&shared.compiled)
            .hit(&m.id, &m.wasm.sha256)
            .is_some()
    })
}

/// Tests only: whether `m`'s build is compiling, or compiled already.
#[cfg(test)]
pub(crate) fn compile_begun_for_tests(m: &Manifest) -> bool {
    shared().is_ok_and(|shared| {
        let mut compiled = crate::lock(&shared.compiled);
        compiled.hit(&m.id, &m.wasm.sha256).is_some()
            || compiled
                .inflight
                .contains_key(&(m.id.clone(), m.wasm.sha256.clone()))
    })
}

/// Tests only: instances made of `m`'s build, by any path.
#[cfg(test)]
pub(crate) fn instances_for_tests(m: &Manifest) -> usize {
    test_value(&INSTANCES, &format!("{}@{}", m.id, m.wasm.sha256)).unwrap_or(0)
}

/// Tests only: tasks finding `m`'s build's offer now, in any runtime.
#[cfg(test)]
pub(crate) fn finds_for_tests(m: &Manifest) -> usize {
    test_value(&FINDS, &format!("{}@{}", m.id, m.wasm.sha256)).unwrap_or(0)
}

/// Tests only: one find task's place in `FINDS`, taken before the task is
/// spawned (a task not yet polled counts) and left when it ends.
#[cfg(test)]
struct Finding(String);

#[cfg(test)]
impl Finding {
    fn enter(m: &Manifest) -> Self {
        let key = format!("{}@{}", m.id, m.wasm.sha256);
        count(&FINDS, &key);
        Finding(key)
    }
}

#[cfg(test)]
impl Drop for Finding {
    fn drop(&mut self) {
        if let Some((_, n)) = crate::lock(&FINDS).iter_mut().find(|(k, _)| *k == self.0) {
            *n -= 1;
        }
    }
}

/// Tests only: stores alive per `plugin@workspace` now, and the most there
/// were at once.
#[cfg(test)]
static STORES: TestHook<(usize, usize)> = Mutex::new(Vec::new());

/// Tests only: one store's place in `STORES`, left when the store drops.
#[cfg(test)]
struct StoreAlive(String);

#[cfg(test)]
impl StoreAlive {
    fn enter(key: String) -> Self {
        let mut stores = crate::lock(&STORES);
        match stores.iter_mut().find(|(k, _)| *k == key) {
            Some((_, (now, peak))) => {
                *now += 1;
                *peak = (*peak).max(*now);
            }
            None => stores.push((key.clone(), (1, 1))),
        }
        StoreAlive(key)
    }
}

#[cfg(test)]
impl Drop for StoreAlive {
    fn drop(&mut self) {
        if let Some((_, (now, _))) = crate::lock(&STORES).iter_mut().find(|(k, _)| *k == self.0) {
            *now -= 1;
        }
    }
}

/// Tests only: (alive now, most at once) of `plugin`'s stores in `ws`.
#[cfg(test)]
pub(crate) fn stores_for_tests(plugin: &str, ws: &str) -> (usize, usize) {
    test_value(&STORES, &format!("{plugin}@{ws}")).unwrap_or((0, 0))
}

#[cfg(test)]
fn count(hook: &TestHook<usize>, id: &str) {
    let mut hook = crate::lock(hook);
    match hook.iter_mut().find(|(i, _)| i == id) {
        Some((_, n)) => *n += 1,
        None => hook.push((id.to_string(), 1)),
    }
}

async fn compile(shared: &Shared, m: &Manifest) -> Result<Pre, String> {
    #[cfg(test)]
    count(&COMPILES, &m.id);
    #[cfg(test)]
    let hold = test_value(&COMPILE_HOLD, &m.id);
    #[cfg(test)]
    if test_value(&COMPILE_FAIL, &m.id).is_some() {
        return Err(format!(
            "{} is not a component this host can run: a test failure",
            m.name
        ));
    }
    let bytes = m.wasm.bytes.clone();
    let engine = shared.engine.clone();
    let linker = shared.linker.clone();
    let name = m.name.clone();
    let api = m.api.clone();
    let started = Instant::now();
    let result = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if let Some(hold) = hold {
            std::thread::sleep(hold);
        }
        let component = Component::new(&engine, &**bytes)?;
        let pre = linker.instantiate_pre(&component)?;
        // The gate already refused an `api` this host doesn't serve.
        Ok::<_, wasmtime::Error>(match api.as_str() {
            "0.1" => Pre::V1(v1::ChimaeraPluginPre::new(pre)?),
            "0.2" => Pre::V2(v2::ChimaeraPluginPre::new(pre)?),
            "0.3" => Pre::V3(v3::ChimaeraPluginPre::new(pre)?),
            "0.4" => Pre::V4(v4::ChimaeraPluginPre::new(pre)?),
            "0.5" => Pre::V5(v5::ChimaeraPluginPre::new(pre)?),
            _ => Pre::V6(v6::ChimaeraPluginPre::new(pre)?),
        })
    })
    .await
    .map_err(|e| format!("{name}: compile task failed: {e}"))
    .and_then(|r| r.map_err(|e| format!("{name} is not a component this host can run: {e:#}")));
    match &result {
        Ok(_) => tracing::info!(
            plugin = %m.id,
            version = %m.version,
            ms = started.elapsed().as_millis() as u64,
            "plugin compiled"
        ),
        Err(err) => tracing::error!(plugin = %m.id, %err, "plugin refused"),
    }
    result
}

/// Compile, in the background, the builds of plugins switched on in some
/// workspace (at boot, `only` None) or the one build `only` names (an
/// install, an update, a switch-on, a trust: whether or not it is on
/// anywhere yet), so a window's first render or an agent's first tool call
/// never waits on Cranelift: seconds for a large component on a slow login
/// node. Each build's offer is asked and kept on disk too when the disk has
/// none (`PluginRuntime::prepare`), so the next daemon start answers
/// agents at once. One build at a time, after a short delay at boot (which
/// first sweeps the offers of builds no longer installed); a build already
/// compiled is a cache hit. Faulted and held plugins are skipped (they
/// never run here). A plugin that runs programs also gets the login
/// environment of each workspace it is on captured, so its first job start
/// (inside a 5 s guest call) doesn't wait on a slow login shell.
pub(crate) fn warm(state: &Arc<AppState>, only: Option<String>, delay: Duration) {
    let state = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        if only.is_none() {
            super::offers::sweep(&state).await;
        }
        let workspaces = crate::lock(&state.workspaces).list();
        let on: std::collections::HashSet<&String> =
            workspaces.iter().flat_map(|w| &w.plugins_on).collect();
        let mut envs: std::collections::BTreeSet<&str> = Default::default();
        for m in super::catalog(&state).iter() {
            let wanted = match &only {
                Some(id) => id == &m.id,
                None => on.contains(&m.id),
            };
            if !wanted || m.origin.fault.is_some() || super::trust::hold(&state, m).is_some() {
                continue;
            }
            state.plugin_runtime.prepare(&state, m).await;
            if !m.programs.is_empty() {
                envs.extend(
                    workspaces
                        .iter()
                        .filter(|w| w.plugins_on.contains(&m.id))
                        .map(|w| w.id.as_str()),
                );
            }
        }
        for ws in envs {
            super::jobs::warm_env(&state, ws).await;
        }
    });
}

/// A component can contain several core memories and tables. Account for
/// their combined allocations; wasmtime's StoreLimits caps each separately.
#[derive(Default)]
struct AllocationBudget {
    used: usize,
    pending: usize,
}

impl AllocationBudget {
    fn grow(&mut self, current: usize, desired: usize, maximum: Option<usize>, cap: usize) -> bool {
        self.pending = 0;
        let delta = desired.saturating_sub(current);
        if maximum.is_some_and(|max| desired > max) || delta > cap.saturating_sub(self.used) {
            return false;
        }
        self.used += delta;
        self.pending = delta;
        true
    }

    fn failed(&mut self) {
        self.used -= std::mem::take(&mut self.pending);
    }
}

/// Bytes of linear memory reserved across stores, against `cap`.
struct SharedMemory {
    used: std::sync::atomic::AtomicUsize,
    cap: usize,
}

static GUEST_MEMORY: SharedMemory = SharedMemory {
    used: std::sync::atomic::AtomicUsize::new(0),
    cap: GUEST_MEMORY_CAP,
};

impl SharedMemory {
    fn reserve(&self, n: usize) -> bool {
        self.used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(n).filter(|total| *total <= self.cap)
            })
            .is_ok()
    }

    fn release(&self, n: usize) {
        self.used.fetch_sub(n, Ordering::AcqRel);
    }
}

struct InstanceLimits {
    memory: AllocationBudget,
    table: AllocationBudget,
    /// The daemon-wide budget this store's memory also counts against;
    /// what it holds goes back when the store drops.
    shared: &'static SharedMemory,
}

impl Default for InstanceLimits {
    fn default() -> Self {
        InstanceLimits {
            memory: AllocationBudget::default(),
            table: AllocationBudget::default(),
            shared: &GUEST_MEMORY,
        }
    }
}

impl Drop for InstanceLimits {
    fn drop(&mut self) {
        self.shared.release(self.memory.used);
    }
}

impl ResourceLimiter for InstanceLimits {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if !self.memory.grow(current, desired, maximum, MEMORY_CAP) {
            return Ok(false);
        }
        if !self.shared.reserve(self.memory.pending) {
            self.memory.failed();
            return Ok(false);
        }
        Ok(true)
    }

    fn memory_grow_failed(&mut self, _error: wasmtime::Error) -> wasmtime::Result<()> {
        self.shared.release(self.memory.pending);
        self.memory.failed();
        Ok(())
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(self
            .table
            .grow(current, desired, maximum, TABLE_ELEMENTS_CAP))
    }

    fn table_grow_failed(&mut self, _error: wasmtime::Error) -> wasmtime::Result<()> {
        self.table.failed();
        Ok(())
    }

    fn instances(&self) -> usize {
        64
    }
    fn memories(&self) -> usize {
        16
    }
    fn tables(&self) -> usize {
        16
    }
}

/// A store's data: WASI (nothing granted), the limits, and — for the length
/// of one call only — the daemon state the host functions serve from.
pub(crate) struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: InstanceLimits,
    stderr: StderrTail,
    deadline: Instant,
    pub(super) plugin: String,
    pub(super) workspace: String,
    /// What this build's manifest lets it read through the host
    /// (`[access]`), enforced by every host function.
    pub(super) access: super::capabilities::Access,
    /// This build's manifest (its declared views and settings), for the
    /// platform imports; None only in unit tests.
    pub(super) manifest: Option<Arc<Manifest>>,
    /// Set by `begin`, cleared by `end`: an idle instance never holds the
    /// daemon's state (the store lives in that state — a cycle otherwise).
    pub(super) call: Option<CallScope>,
    /// Milliseconds host functions added to the call in flight
    /// (`host_work`), read by the abandon timer while the call runs; reset
    /// by `begin`.
    extra_ms: Arc<AtomicU64>,
    #[cfg(test)]
    _alive: StoreAlive,
}

/// What the host knows about the call in flight. The host serves from this,
/// never from the `cx` the guest passes back (a guest could forge it).
pub(super) struct CallScope {
    pub(super) app: Arc<AppState>,
    pub(super) cx: wit::Context,
    /// `log` lines this call wrote (capped per call).
    pub(super) logs: usize,
    /// What the host is calling: some imports answer only some exports
    /// (`reveal` only an agent's tool, `web-call` never a `render`).
    pub(super) kind: CallKind,
}

/// The export a call is in, as the imports that care see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CallKind {
    /// `call-tool` or `tool-resume`: an agent's own call.
    Tool,
    /// `render`: drawing a view (which the headless host itself asks for).
    Render,
    Other,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl HostState {
    fn new(plugin: &str, workspace: &str, access: super::capabilities::Access) -> Self {
        let stderr = StderrTail::default();
        let mut wasi = WasiCtxBuilder::new();
        // Nothing granted: no preopens, env or args (the builder's
        // defaults), stdin closed, stdout discarded, no sockets at all.
        wasi.stderr(stderr.clone())
            .allow_tcp(false)
            .allow_udp(false)
            .allow_ip_name_lookup(false);
        HostState {
            wasi: wasi.build(),
            table: ResourceTable::new(),
            limits: InstanceLimits::default(),
            stderr,
            deadline: Instant::now(),
            plugin: plugin.to_string(),
            workspace: workspace.to_string(),
            access,
            manifest: None,
            call: None,
            extra_ms: Arc::new(AtomicU64::new(0)),
            #[cfg(test)]
            _alive: StoreAlive::enter(format!("{plugin}@{workspace}")),
        }
    }

    fn begin(&mut self, app: &Arc<AppState>, cx: &wit::Context, budget: Duration, kind: CallKind) {
        self.deadline = Instant::now() + budget;
        self.extra_ms.store(0, Ordering::Relaxed);
        self.stderr.clear();
        self.call = Some(CallScope {
            app: app.clone(),
            cx: cx.clone(),
            logs: 0,
            kind,
        });
    }

    /// Run slow host work (`fut`: a package hash and splice, off the
    /// reactor) without spending the guest's budget on it: up to `grant` is
    /// added to the call's deadline and to its abandon timer before it
    /// starts (a 256 MiB deck takes seconds), and what it did not use is
    /// taken back after. All host work of one call together gets at most
    /// `HOST_WORK_MAX`; past that the work runs on the guest's own budget.
    /// Work that outruns its grant is abandoned with the call like any slow
    /// host function, so `fut` must leave nothing half done when dropped.
    pub(super) async fn host_work<T>(
        &mut self,
        grant: Duration,
        fut: impl Future<Output = T>,
    ) -> T {
        let used = Duration::from_millis(self.extra_ms.load(Ordering::Relaxed));
        let grant = grant.min(HOST_WORK_MAX.saturating_sub(used));
        let ms = grant.as_millis() as u64;
        self.extra_ms.fetch_add(ms, Ordering::Relaxed);
        self.deadline += grant;
        let started = Instant::now();
        let out = fut.await;
        let unused = grant.saturating_sub(started.elapsed());
        self.extra_ms
            .fetch_sub(unused.as_millis() as u64, Ordering::Relaxed);
        self.deadline -= unused;
        out
    }

    fn end(&mut self) {
        if let Some(scope) = self.call.take() {
            if scope.logs > super::hostfns::LOGS_PER_CALL {
                tracing::warn!(
                    plugin = %self.plugin,
                    dropped = scope.logs - super::hostfns::LOGS_PER_CALL,
                    "plugin log lines over the per-call cap were dropped"
                );
            }
        }
    }
}

/// A guest's stderr, its last `STDERR_CAP` bytes. Writes never fail: a
/// plugin printing a lot must not trap for it.
#[derive(Clone, Default)]
struct StderrTail(Arc<Mutex<VecDeque<u8>>>);

impl StderrTail {
    fn push(&self, bytes: &[u8]) {
        let mut tail = crate::lock(&self.0);
        let keep = bytes.len().min(STDERR_CAP);
        tail.extend(&bytes[bytes.len() - keep..]);
        let over = tail.len().saturating_sub(STDERR_CAP);
        tail.drain(..over);
    }

    fn clear(&self) {
        crate::lock(&self.0).clear();
    }

    /// The last non-empty line (a Rust panic's message line comes last but
    /// one; its `note:` line is skipped).
    fn last_line(&self) -> Option<String> {
        self.contents()
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("note:"))
            .map(|l| crate::timeline::cap(l, 300))
    }

    fn contents(&self) -> String {
        let bytes: Vec<u8> = crate::lock(&self.0).iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// `text` cut to at most `max` bytes on a char boundary, marked when cut —
/// never trimmed: what a plugin says reaches the agent byte for byte.
pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

impl wasmtime_wasi::cli::IsTerminal for StderrTail {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl wasmtime_wasi::cli::StdoutStream for StderrTail {
    fn p2_stream(&self) -> Box<dyn wasmtime_wasi::p2::OutputStream> {
        Box::new(self.clone())
    }

    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(self.clone())
    }
}

impl wasmtime_wasi::p2::OutputStream for StderrTail {
    fn write(&mut self, bytes: bytes::Bytes) -> wasmtime_wasi::p2::StreamResult<()> {
        self.push(&bytes);
        Ok(())
    }

    fn flush(&mut self) -> wasmtime_wasi::p2::StreamResult<()> {
        Ok(())
    }

    fn check_write(&mut self) -> wasmtime_wasi::p2::StreamResult<usize> {
        Ok(STDERR_CAP)
    }
}

// `Pollable` is an `async_trait` trait; this is its expansion (the crate
// isn't a dependency). Always ready: writes never block.
impl wasmtime_wasi::p2::Pollable for StderrTail {
    fn ready<'a, 'b>(&'a mut self) -> Pin<Box<dyn Future<Output = ()> + Send + 'b>>
    where
        'a: 'b,
        Self: 'b,
    {
        Box::pin(async {})
    }
}

impl tokio::io::AsyncWrite for StderrTail {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.push(buf);
        std::task::Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

/// A live instance: its store, the bindings into it, and which build it
/// runs.
struct Live {
    store: Store<HostState>,
    plugin: Bindings,
    sha256: Arc<str>,
    // A reset can detach a running slot. Its allocation still counts until
    // that call finishes and drops the store.
    _permit: tokio::sync::OwnedSemaphorePermit,
}

struct InstanceBudget(Arc<tokio::sync::Semaphore>);

impl Default for InstanceBudget {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::Semaphore::new(MAX_INSTANCES)))
    }
}

/// One (plugin, workspace)'s instance slot. `live` is None until first use
/// and after a trap. Its guard is owned so it can ride with the guest's
/// work to the guest threads (`in_slot`).
struct Slot {
    live: Arc<tokio::sync::Mutex<Option<Live>>>,
    last_used: Mutex<Instant>,
}

type SlotGuard = tokio::sync::OwnedMutexGuard<Option<Live>>;

/// `work` (which owns the store it runs) on the guest threads with the
/// slot's guard held beside it, both handed back when it finishes. A caller
/// that goes away aborts the task, which drops `work` and only then the
/// guard (`Held`'s field order): the slot stays locked until the instance,
/// its permit and its share of `GUEST_MEMORY_CAP` are gone, so the next
/// call on it never runs beside a dying instance, as it never could when
/// the call ran on the caller's own task.
async fn in_slot<F>(slot: SlotGuard, work: F) -> Result<(F::Output, SlotGuard), String>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    struct Held<F> {
        work: Pin<Box<F>>,
        slot: SlotGuard,
    }
    // Built before the spawn, so even a task aborted before its first poll
    // drops one value, whose fields go in declaration order: the store first.
    let mut held = Held {
        work: Box::pin(work),
        slot,
    };
    on_guest_threads(async move {
        let out = (&mut held.work).await;
        let Held { work, slot } = held;
        drop(work);
        // The output before the guard, should the answer itself be dropped.
        (out, slot)
    })
    .await
}

impl Slot {
    fn idle_for(&self) -> Duration {
        crate::lock(&self.last_used).elapsed()
    }

    fn touch(&self) {
        *crate::lock(&self.last_used) = Instant::now();
    }
}

#[derive(Default)]
struct Faults {
    traps: VecDeque<Instant>,
    faulted: Option<String>,
}

/// What a plugin offers agents, asked once per plugin (the exports take no
/// context) and checked against its manifest.
#[derive(Clone)]
pub(crate) struct Offer {
    pub(crate) tools: Vec<Value>,
    pub(crate) instructions: Option<String>,
}

/// `emit` frames, a small boot-scoped ring (the notices idiom): each
/// `/ws/events` client starts at the head and sends what is newer.
#[derive(Default)]
struct Events {
    next: u64,
    /// (id, the workspace it belongs to, the frame).
    ring: VecDeque<(u64, Arc<str>, Arc<str>)>,
}

type Key = (String, String);
/// (plugin id, the build's SHA-256).
type BuildKey = (String, Arc<str>);

/// The per-daemon half of the runtime (on `AppState`).
#[derive(Default)]
pub(crate) struct PluginRuntime {
    instances: InstanceBudget,
    slots: Mutex<HashMap<Key, Arc<Slot>>>,
    faults: Mutex<HashMap<Key, Faults>>,
    /// (plugin id, build) → its offer, or why it is refused everywhere (a
    /// component whose tools don't match its manifest).
    offers: Mutex<HashMap<BuildKey, Result<Offer, String>>>,
    /// (plugin id, build) → why the host can't run it (it didn't compile or
    /// link). Not asked again until a reset or `forget_plugin`.
    refused: Mutex<HashMap<BuildKey, String>>,
    events: Mutex<Events>,
    /// (plugin id, build) → the task finding its offer now (`ask`): one per
    /// build, which no waiter can cancel.
    asking: Mutex<HashMap<BuildKey, Asking>>,
    /// (plugin id, build) → when its detached `tools` / `instructions` ask
    /// trapped, within `FAULT_WINDOW` (at most `FAULT_LIMIT` each): the
    /// `FAULT_LIMIT`th refuses the build. A timeout is never counted.
    offer_traps: Mutex<HashMap<BuildKey, VecDeque<Instant>>>,
    /// The offers kept on disk (`offers.rs`): one disk job at a time.
    pub(super) offers_disk: crate::persist::DiskGate,
    /// Tests only: a shorter call budget, in ms (0 = the real ones).
    budget_override_ms: AtomicU64,
    /// Tests only: shorter `OFFER_WAIT` and `COMPILE_WAIT`, in ms (0 = the
    /// real ones).
    offer_wait_override_ms: AtomicU64,
    compile_wait_override_ms: AtomicU64,
}

/// What the task finding a build's offer answers: the outer error is a
/// build that did not answer (it didn't compile, trapped, ran out of time,
/// is no longer current), the inner result its check against the manifest.
/// `Ok(None)`: the build did not answer within its budget this time (a
/// loaded host), which refuses nothing: the next caller asks again.
type Asked = Result<Option<Result<Offer, String>>, String>;
type Asking = tokio::sync::watch::Receiver<Option<Asked>>;

enum Call {
    Tools,
    Instructions,
    Tool(String, String),
    Knowledge(Option<String>),
    Query(String, String),
    OnEvent(wit::Event),
    Render(String, String),
    Action(String, String, String),
    ToolResume(String, String),
    WebBundle,
}

enum Reply {
    Tools(Vec<wit::ToolDef>),
    Instructions(Option<String>),
    ToolResult(wit::ToolResult),
    Knowledge(Result<Option<wit::Snapshot>, String>),
    Json(Result<String, String>),
    Event(Option<String>),
    Bytes(Vec<u8>),
    /// A newer export asked of an older build (the routes check `api` first).
    Unsupported,
}

async fn invoke(live: &mut Live, cx: &wit::Context, call: Call) -> wasmtime::Result<Reply> {
    let store = &mut live.store;
    let plugin = match &live.plugin {
        Bindings::V6(plugin) => plugin,
        Bindings::V5(old) => return invoke_v5(old, store, cx, call).await,
        Bindings::V4(old) => return invoke_v4(old, store, cx, call).await,
        Bindings::V3(old) => return invoke_v3(old, store, cx, call).await,
        Bindings::V2(old) => return invoke_v2(old, store, cx, call).await,
        Bindings::V1(old) => return invoke_v1(old, store, cx, call).await,
    };
    let exports = plugin.chimaera_plugin_plugin();
    let screens = plugin.chimaera_plugin_screens();
    Ok(match call {
        Call::Tools => Reply::Tools(exports.call_tools(store).await?),
        Call::Instructions => Reply::Instructions(exports.call_instructions(store).await?),
        Call::Tool(name, args) => {
            Reply::ToolResult(exports.call_call_tool(store, cx, &name, &args).await?)
        }
        Call::Knowledge(known) => {
            Reply::Knowledge(exports.call_knowledge(store, cx, known.as_ref()).await?)
        }
        Call::Query(name, args) => Reply::Json(exports.call_query(store, cx, &name, &args).await?),
        Call::OnEvent(event) => Reply::Event(exports.call_on_event(store, cx, &event).await?),
        Call::Render(view, args) => {
            Reply::Json(screens.call_render(store, cx, &view, &args).await?)
        }
        Call::Action(view, action, payload) => Reply::Json(
            screens
                .call_on_action(store, cx, &view, &action, &payload)
                .await?,
        ),
        Call::ToolResume(name, job) => {
            Reply::ToolResult(screens.call_tool_resume(store, cx, &name, &job).await?)
        }
        Call::WebBundle => Reply::Bytes(plugin.chimaera_plugin_web().call_web_bundle(store).await?),
    })
}

/// A call into a 0.5 build: the same exports and, through the bindings'
/// `with`, the same Rust types as 0.6, so nothing is translated.
async fn invoke_v5(
    plugin: &v5::ChimaeraPlugin,
    store: &mut Store<HostState>,
    cx: &wit::Context,
    call: Call,
) -> wasmtime::Result<Reply> {
    let exports = plugin.chimaera_plugin_plugin();
    let screens = plugin.chimaera_plugin_screens();
    Ok(match call {
        Call::Tools => Reply::Tools(exports.call_tools(store).await?),
        Call::Instructions => Reply::Instructions(exports.call_instructions(store).await?),
        Call::Tool(name, args) => {
            Reply::ToolResult(exports.call_call_tool(store, cx, &name, &args).await?)
        }
        Call::Knowledge(known) => {
            Reply::Knowledge(exports.call_knowledge(store, cx, known.as_ref()).await?)
        }
        Call::Query(name, args) => Reply::Json(exports.call_query(store, cx, &name, &args).await?),
        Call::OnEvent(event) => Reply::Event(exports.call_on_event(store, cx, &event).await?),
        Call::Render(view, args) => {
            Reply::Json(screens.call_render(store, cx, &view, &args).await?)
        }
        Call::Action(view, action, payload) => Reply::Json(
            screens
                .call_on_action(store, cx, &view, &action, &payload)
                .await?,
        ),
        Call::ToolResume(name, job) => {
            Reply::ToolResult(screens.call_tool_resume(store, cx, &name, &job).await?)
        }
        Call::WebBundle => Reply::Bytes(plugin.chimaera_plugin_web().call_web_bundle(store).await?),
    })
}

/// A call into a 0.4 build: the same exports as 0.5, its own types; its
/// `event` has no `hold-ended`, which never reaches it (a 0.4 manifest
/// can't declare it).
async fn invoke_v4(
    plugin: &v4::ChimaeraPlugin,
    store: &mut Store<HostState>,
    cx: &wit::Context,
    call: Call,
) -> wasmtime::Result<Reply> {
    use v4::chimaera::plugin::types as old;
    let exports = plugin.chimaera_plugin_plugin();
    let screens = plugin.chimaera_plugin_screens();
    let cx = old::Context {
        workspace: cx.workspace.clone(),
        session: cx.session.clone(),
        mastermind: cx.mastermind,
    };
    let result = |r: old::ToolResult| wit::ToolResult {
        text: r.text,
        is_error: r.is_error,
        wait: r.wait,
    };
    Ok(match call {
        Call::Tools => Reply::Tools(
            exports
                .call_tools(store)
                .await?
                .into_iter()
                .map(|d| wit::ToolDef {
                    name: d.name,
                    description: d.description,
                    input_schema: d.input_schema,
                })
                .collect(),
        ),
        Call::Instructions => Reply::Instructions(exports.call_instructions(store).await?),
        Call::Tool(name, args) => Reply::ToolResult(result(
            exports.call_call_tool(store, &cx, &name, &args).await?,
        )),
        Call::Knowledge(known) => Reply::Knowledge(
            exports
                .call_knowledge(store, &cx, known.as_ref())
                .await?
                .map(|s| {
                    s.map(|s| wit::Snapshot {
                        stamp: s.stamp,
                        data: s.data,
                    })
                }),
        ),
        Call::Query(name, args) => Reply::Json(exports.call_query(store, &cx, &name, &args).await?),
        Call::OnEvent(event) => {
            let event = match event {
                wit::Event::Hook(h) => old::Event::Hook(old::Hook {
                    session: h.session,
                    name: h.name,
                }),
                wit::Event::SessionEnded(s) => old::Event::SessionEnded(s),
                wit::Event::SwitchedOn => old::Event::SwitchedOn,
                wit::Event::SwitchedOff => old::Event::SwitchedOff,
                wit::Event::FileSaved(p) => old::Event::FileSaved(p),
                wit::Event::FileChanged(p) => old::Event::FileChanged(p),
                wit::Event::JobFinished(j) => old::Event::JobFinished(old::JobEnd {
                    id: j.id,
                    exit: j.exit,
                    timed_out: j.timed_out,
                    duration_ms: j.duration_ms,
                }),
                wit::Event::SettingsChanged(k) => old::Event::SettingsChanged(k),
                wit::Event::HoldEnded(_) => return Ok(Reply::Event(None)),
            };
            Reply::Event(exports.call_on_event(store, &cx, &event).await?)
        }
        Call::Render(view, args) => {
            Reply::Json(screens.call_render(store, &cx, &view, &args).await?)
        }
        Call::Action(view, action, payload) => Reply::Json(
            screens
                .call_on_action(store, &cx, &view, &action, &payload)
                .await?,
        ),
        Call::ToolResume(name, job) => Reply::ToolResult(result(
            screens.call_tool_resume(store, &cx, &name, &job).await?,
        )),
        Call::WebBundle => Reply::Bytes(plugin.chimaera_plugin_web().call_web_bundle(store).await?),
    })
}

/// A call into a 0.3 build: the same exports as 0.4, its own types.
async fn invoke_v3(
    plugin: &v3::ChimaeraPlugin,
    store: &mut Store<HostState>,
    cx: &wit::Context,
    call: Call,
) -> wasmtime::Result<Reply> {
    use v3::chimaera::plugin::types as old;
    let exports = plugin.chimaera_plugin_plugin();
    let screens = plugin.chimaera_plugin_screens();
    let cx = old::Context {
        workspace: cx.workspace.clone(),
        session: cx.session.clone(),
        mastermind: cx.mastermind,
    };
    let result = |r: old::ToolResult| wit::ToolResult {
        text: r.text,
        is_error: r.is_error,
        wait: r.wait,
    };
    Ok(match call {
        Call::Tools => Reply::Tools(
            exports
                .call_tools(store)
                .await?
                .into_iter()
                .map(|d| wit::ToolDef {
                    name: d.name,
                    description: d.description,
                    input_schema: d.input_schema,
                })
                .collect(),
        ),
        Call::Instructions => Reply::Instructions(exports.call_instructions(store).await?),
        Call::Tool(name, args) => Reply::ToolResult(result(
            exports.call_call_tool(store, &cx, &name, &args).await?,
        )),
        Call::Knowledge(known) => Reply::Knowledge(
            exports
                .call_knowledge(store, &cx, known.as_ref())
                .await?
                .map(|s| {
                    s.map(|s| wit::Snapshot {
                        stamp: s.stamp,
                        data: s.data,
                    })
                }),
        ),
        Call::Query(name, args) => Reply::Json(exports.call_query(store, &cx, &name, &args).await?),
        Call::OnEvent(event) => {
            let event = match event {
                wit::Event::Hook(h) => old::Event::Hook(old::Hook {
                    session: h.session,
                    name: h.name,
                }),
                wit::Event::SessionEnded(s) => old::Event::SessionEnded(s),
                wit::Event::SwitchedOn => old::Event::SwitchedOn,
                wit::Event::SwitchedOff => old::Event::SwitchedOff,
                wit::Event::FileSaved(p) => old::Event::FileSaved(p),
                wit::Event::FileChanged(p) => old::Event::FileChanged(p),
                wit::Event::JobFinished(j) => old::Event::JobFinished(old::JobEnd {
                    id: j.id,
                    exit: j.exit,
                    timed_out: j.timed_out,
                    duration_ms: j.duration_ms,
                }),
                wit::Event::SettingsChanged(k) => old::Event::SettingsChanged(k),
                // 0.5 only: an older manifest can't declare it.
                wit::Event::HoldEnded(_) => return Ok(Reply::Event(None)),
            };
            Reply::Event(exports.call_on_event(store, &cx, &event).await?)
        }
        Call::Render(view, args) => {
            Reply::Json(screens.call_render(store, &cx, &view, &args).await?)
        }
        Call::Action(view, action, payload) => Reply::Json(
            screens
                .call_on_action(store, &cx, &view, &action, &payload)
                .await?,
        ),
        Call::ToolResume(name, job) => Reply::ToolResult(result(
            screens.call_tool_resume(store, &cx, &name, &job).await?,
        )),
        Call::WebBundle => Reply::Bytes(plugin.chimaera_plugin_web().call_web_bundle(store).await?),
    })
}

/// A call into a 0.2 build: the 0.3 exports but `web`, its own types.
async fn invoke_v2(
    plugin: &v2::ChimaeraPlugin,
    store: &mut Store<HostState>,
    cx: &wit::Context,
    call: Call,
) -> wasmtime::Result<Reply> {
    use v2::chimaera::plugin::types as old;
    let exports = plugin.chimaera_plugin_plugin();
    let screens = plugin.chimaera_plugin_screens();
    let cx = old::Context {
        workspace: cx.workspace.clone(),
        session: cx.session.clone(),
        mastermind: cx.mastermind,
    };
    let result = |r: old::ToolResult| wit::ToolResult {
        text: r.text,
        is_error: r.is_error,
        wait: r.wait,
    };
    Ok(match call {
        Call::Tools => Reply::Tools(
            exports
                .call_tools(store)
                .await?
                .into_iter()
                .map(|d| wit::ToolDef {
                    name: d.name,
                    description: d.description,
                    input_schema: d.input_schema,
                })
                .collect(),
        ),
        Call::Instructions => Reply::Instructions(exports.call_instructions(store).await?),
        Call::Tool(name, args) => Reply::ToolResult(result(
            exports.call_call_tool(store, &cx, &name, &args).await?,
        )),
        Call::Knowledge(known) => Reply::Knowledge(
            exports
                .call_knowledge(store, &cx, known.as_ref())
                .await?
                .map(|s| {
                    s.map(|s| wit::Snapshot {
                        stamp: s.stamp,
                        data: s.data,
                    })
                }),
        ),
        Call::Query(name, args) => Reply::Json(exports.call_query(store, &cx, &name, &args).await?),
        Call::OnEvent(event) => {
            let event = match event {
                wit::Event::Hook(h) => old::Event::Hook(old::Hook {
                    session: h.session,
                    name: h.name,
                }),
                wit::Event::SessionEnded(s) => old::Event::SessionEnded(s),
                wit::Event::SwitchedOn => old::Event::SwitchedOn,
                wit::Event::SwitchedOff => old::Event::SwitchedOff,
                wit::Event::FileSaved(p) => old::Event::FileSaved(p),
                wit::Event::FileChanged(p) => old::Event::FileChanged(p),
                wit::Event::JobFinished(j) => old::Event::JobFinished(old::JobEnd {
                    id: j.id,
                    exit: j.exit,
                    timed_out: j.timed_out,
                    duration_ms: j.duration_ms,
                }),
                wit::Event::SettingsChanged(k) => old::Event::SettingsChanged(k),
                // 0.5 only: an older manifest can't declare it.
                wit::Event::HoldEnded(_) => return Ok(Reply::Event(None)),
            };
            Reply::Event(exports.call_on_event(store, &cx, &event).await?)
        }
        Call::Render(view, args) => {
            Reply::Json(screens.call_render(store, &cx, &view, &args).await?)
        }
        Call::Action(view, action, payload) => Reply::Json(
            screens
                .call_on_action(store, &cx, &view, &action, &payload)
                .await?,
        ),
        Call::ToolResume(name, job) => Reply::ToolResult(result(
            screens.call_tool_resume(store, &cx, &name, &job).await?,
        )),
        Call::WebBundle => Reply::Unsupported,
    })
}

/// A call into a 0.1 build: the same exports, its own types.
async fn invoke_v1(
    plugin: &v1::ChimaeraPlugin,
    store: &mut Store<HostState>,
    cx: &wit::Context,
    call: Call,
) -> wasmtime::Result<Reply> {
    use v1::chimaera::plugin::types as old;
    let exports = plugin.chimaera_plugin_plugin();
    let cx = old::Context {
        workspace: cx.workspace.clone(),
        session: cx.session.clone(),
        mastermind: cx.mastermind,
    };
    Ok(match call {
        Call::Tools => Reply::Tools(
            exports
                .call_tools(store)
                .await?
                .into_iter()
                .map(|d| wit::ToolDef {
                    name: d.name,
                    description: d.description,
                    input_schema: d.input_schema,
                })
                .collect(),
        ),
        Call::Instructions => Reply::Instructions(exports.call_instructions(store).await?),
        Call::Tool(name, args) => {
            let r = exports.call_call_tool(store, &cx, &name, &args).await?;
            Reply::ToolResult(wit::ToolResult {
                text: r.text,
                is_error: r.is_error,
                wait: None,
            })
        }
        Call::Knowledge(known) => Reply::Knowledge(
            exports
                .call_knowledge(store, &cx, known.as_ref())
                .await?
                .map(|s| {
                    s.map(|s| wit::Snapshot {
                        stamp: s.stamp,
                        data: s.data,
                    })
                }),
        ),
        Call::Query(name, args) => Reply::Json(exports.call_query(store, &cx, &name, &args).await?),
        Call::OnEvent(event) => {
            // 0.1 has four events; the rest never reach a 0.1 build (its
            // manifest can't declare them).
            let event = match event {
                wit::Event::Hook(h) => old::Event::Hook(old::Hook {
                    session: h.session,
                    name: h.name,
                }),
                wit::Event::SessionEnded(s) => old::Event::SessionEnded(s),
                wit::Event::SwitchedOn => old::Event::SwitchedOn,
                wit::Event::SwitchedOff => old::Event::SwitchedOff,
                _ => return Ok(Reply::Event(None)),
            };
            Reply::Event(exports.call_on_event(store, &cx, &event).await?)
        }
        Call::Render(..) | Call::Action(..) | Call::ToolResume(..) | Call::WebBundle => {
            Reply::Unsupported
        }
    })
}

/// `fut`, abandoned once `base` plus whatever host work added (`extra_ms`)
/// has passed since it started: `tokio::time::timeout` with a deadline that
/// can move later while the call runs.
async fn within<F: Future>(base: Duration, extra_ms: &AtomicU64, fut: F) -> Result<F::Output, ()> {
    let started = Instant::now();
    let mut fut = std::pin::pin!(fut);
    loop {
        let limit = base + Duration::from_millis(extra_ms.load(Ordering::Relaxed));
        let left = limit.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(());
        }
        if let Ok(out) = tokio::time::timeout(left, fut.as_mut()).await {
            return Ok(out);
        }
    }
}

/// Why a call failed, in words for the log and the caller.
fn describe(
    m: &Manifest,
    err: &wasmtime::Error,
    budget: Duration,
    stderr: Option<String>,
) -> String {
    let what = match err.downcast_ref::<wasmtime::Trap>() {
        Some(wasmtime::Trap::Interrupt) => {
            format!(
                "ran past its {} s budget and was stopped",
                budget.as_secs_f32()
            )
        }
        Some(trap) => format!("stopped: {trap}"),
        None => format!("failed: {}", crate::timeline::cap(&format!("{err:#}"), 300)),
    };
    match stderr {
        Some(line) => format!("{} {what} ({line})", m.name),
        None => format!("{} {what}", m.name),
    }
}

/// A wait as the daemon applies it. Under test a debug compile on a loaded
/// machine can outlast the real bounds, and a test that is not about the
/// bound would then see a provisional offer or "still starting" by chance:
/// tests wait as long as it takes unless they set a bound themselves
/// (`set_waits_for_tests`).
fn unhurried(wait: Duration) -> Duration {
    if cfg!(test) {
        Duration::from_secs(600)
    } else {
        wait
    }
}

impl PluginRuntime {
    fn budget(&self, call: &Call) -> Duration {
        match self.budget_override_ms.load(Ordering::Relaxed) {
            // A reader pass, and digesting a finished job's outputs.
            0 if matches!(
                call,
                Call::Knowledge(_) | Call::OnEvent(wit::Event::JobFinished(_))
            ) =>
            {
                KNOWLEDGE_BUDGET
            }
            0 => CALL_BUDGET,
            ms => Duration::from_millis(ms),
        }
    }

    /// Tests only: every call's budget becomes `budget`.
    #[cfg(test)]
    pub(crate) fn set_budget_for_tests(&self, budget: Duration) {
        self.budget_override_ms
            .store(budget.as_millis() as u64, Ordering::Relaxed);
    }

    /// Tests only: `OFFER_WAIT` and `COMPILE_WAIT` become these.
    #[cfg(test)]
    pub(crate) fn set_waits_for_tests(&self, offer: Duration, compile: Duration) {
        self.offer_wait_override_ms
            .store(offer.as_millis() as u64, Ordering::Relaxed);
        self.compile_wait_override_ms
            .store(compile.as_millis() as u64, Ordering::Relaxed);
    }

    fn offer_wait(&self) -> Duration {
        match self.offer_wait_override_ms.load(Ordering::Relaxed) {
            0 => unhurried(OFFER_WAIT),
            ms => Duration::from_millis(ms),
        }
    }

    fn compile_wait(&self) -> Duration {
        match self.compile_wait_override_ms.load(Ordering::Relaxed) {
            0 => unhurried(COMPILE_WAIT),
            ms => Duration::from_millis(ms),
        }
    }

    /// How long `call` waits for its build to compile; None is as long as
    /// it takes. `tools` and `instructions` are asked only by the task that
    /// finds an offer, which no waiter cancels. Events other than a hook
    /// are delivered off any caller's path, and one dropped for a slow
    /// compile (a job's end, a file saved) would be lost for good.
    fn compile_wait_for(&self, call: &Call) -> Option<Duration> {
        match call {
            Call::Tools | Call::Instructions => None,
            Call::OnEvent(wit::Event::Hook(_)) => {
                Some(unhurried(HOOK_COMPILE_WAIT).min(self.compile_wait()))
            }
            Call::OnEvent(_) => None,
            _ => Some(self.compile_wait()),
        }
    }

    /// Why `m` isn't answering in `ws`, if it isn't (for the card).
    pub(crate) fn fault(&self, m: &Manifest, ws: &str) -> Option<String> {
        if let Some(refused) = crate::lock(&self.refused).get(&offer_key(m)) {
            return Some(refused.clone());
        }
        if let Some(Err(refused)) = crate::lock(&self.offers).get(&offer_key(m)) {
            return Some(refused.clone());
        }
        crate::lock(&self.faults)
            .get(&(m.id.clone(), ws.to_string()))
            .and_then(|f| f.faulted.clone())
    }

    /// Start `plugin` over in `ws`: drop its instance and clear its fault
    /// (the plugin's switch flipped) — and a build the host couldn't run is
    /// compiled again on next use, since the switch is the user's retry.
    pub(crate) fn reset(&self, plugin: &str, ws: &str) {
        let key = (plugin.to_string(), ws.to_string());
        crate::lock(&self.slots).remove(&key);
        crate::lock(&self.faults).remove(&key);
        crate::lock(&self.refused).retain(|(p, _), _| p != plugin);
        crate::lock(&self.offer_traps).retain(|(p, _), _| p != plugin);
        // The retry asks afresh: a task still finishing the ask that failed
        // keeps its own waiters, but a caller after the retry must not join
        // it and get that failure back (seen on a loaded CI runner).
        crate::lock(&self.asking).retain(|(p, _), _| p != plugin);
    }

    /// `plugin`'s `current` moved (installed, updated, rolled back,
    /// removed): every instance of it goes, everywhere, with its faults and
    /// offers — the next call instantiates the build that is current now.
    /// A call in flight finishes on the old instance, which is then dropped.
    pub(crate) fn forget_plugin(&self, plugin: &str) {
        crate::lock(&self.slots).retain(|(p, _), _| p != plugin);
        crate::lock(&self.faults).retain(|(p, _), _| p != plugin);
        crate::lock(&self.offers).retain(|(p, _), _| p != plugin);
        crate::lock(&self.refused).retain(|(p, _), _| p != plugin);
        // A task still finding an old build's offer finishes on its own and
        // keeps nothing (`keep_offer` checks the build is current); the next
        // caller starts afresh.
        crate::lock(&self.asking).retain(|(p, _), _| p != plugin);
        crate::lock(&self.offer_traps).retain(|(p, _), _| p != plugin);
    }

    /// Tests only: how many live instances `plugin` has.
    #[cfg(test)]
    pub(crate) fn live_instances(&self, plugin: &str) -> usize {
        crate::lock(&self.slots)
            .iter()
            .filter(|((p, _), slot)| {
                p == plugin && slot.live.try_lock().map_or(true, |live| live.is_some())
            })
            .count()
    }

    /// A deleted workspace: every plugin's instance and fault there.
    pub(crate) fn forget_workspace(&self, ws: &str) {
        crate::lock(&self.slots).retain(|(_, w), _| w != ws);
        crate::lock(&self.faults).retain(|(_, w), _| w != ws);
    }

    /// The instance slot for `key`, making room: idle slots go (the sweep
    /// runs on every access, so no timer is needed), then — at the cap —
    /// the least recently used unused one. In-flight and queued calls keep
    /// their slot, so they always serialize against the same instance.
    fn slot(&self, key: &Key) -> Result<Arc<Slot>, String> {
        let mut slots = crate::lock(&self.slots);
        slots.retain(|_, s| Arc::strong_count(s) > 1 || s.idle_for() < IDLE);
        if let Some(slot) = slots.get(key) {
            slot.touch();
            return Ok(slot.clone());
        }
        if slots.len() >= MAX_INSTANCES {
            let lru = slots
                .iter()
                .filter(|(_, s)| Arc::strong_count(s) == 1)
                .max_by_key(|(_, s)| s.idle_for())
                .map(|(k, _)| k.clone());
            if let Some(lru) = lru {
                slots.remove(&lru);
            } else {
                return Err("all plugin instances are busy — retry shortly".into());
            }
        }
        let slot = Arc::new(Slot {
            live: Arc::new(tokio::sync::Mutex::new(None)),
            last_used: Mutex::new(Instant::now()),
        });
        slots.insert(key.clone(), slot.clone());
        Ok(slot)
    }

    fn faulted(&self, key: &Key) -> Option<String> {
        crate::lock(&self.faults)
            .get(key)
            .and_then(|f| f.faulted.clone())
    }

    /// Count a failure; the `FAULT_LIMIT`th within `FAULT_WINDOW` faults the
    /// plugin in this workspace.
    fn record_fault(&self, m: &Manifest, key: &Key, why: &str) {
        let mut faults = crate::lock(&self.faults);
        let entry = faults.entry(key.clone()).or_default();
        let now = Instant::now();
        entry.traps.push_back(now);
        while entry
            .traps
            .front()
            .is_some_and(|t| now.duration_since(*t) > FAULT_WINDOW)
        {
            entry.traps.pop_front();
        }
        if entry.traps.len() >= FAULT_LIMIT && entry.faulted.is_none() {
            entry.faulted = Some(format!(
                "{FAULT_LIMIT} failures within a minute; the last: {why}"
            ));
            tracing::warn!(plugin = %m.id, workspace = %key.1, "plugin faulted in this workspace");
        }
    }

    /// One call into `m`'s instance for `ws`, as `session` (if any): the
    /// fault gate, lazy instantiation, the armed deadline, trap handling.
    async fn run(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        ws: &str,
        session: Option<&str>,
        call: Call,
    ) -> Result<Reply, String> {
        may_run(state, m)?;
        let key: Key = (m.id.clone(), ws.to_string());
        if let Some(fault) = self.faulted(&key) {
            return Err(format!(
                "{} is faulted in this workspace ({fault}) — the user can switch it off and \
                 on again to retry",
                m.name
            ));
        }
        if let Some(refused) = crate::lock(&self.refused).get(&offer_key(m)) {
            return Err(refused.clone());
        }
        let compiled = match self.compile_wait_for(&call) {
            None => component(m).await,
            // Past the wait the compile goes on; this call says so, and is
            // no fault of the plugin's.
            Some(wait) => match component_within(m, wait).await {
                Some(compiled) => compiled,
                None => return Err(still_starting(m)),
            },
        };
        let pre = match compiled {
            Ok(pre) => pre,
            Err(refused) => {
                crate::lock(&self.refused).insert(offer_key(m), refused.clone());
                return Err(refused);
            }
        };
        // Again after the compile, which can take a minute: a build whose
        // trust was withdrawn, that was blocked or replaced meanwhile never
        // runs.
        may_run(state, m)?;
        let budget = self.budget(&call);
        let kind = match &call {
            Call::Tool(..) | Call::ToolResume(..) => CallKind::Tool,
            Call::Render(..) => CallKind::Render,
            _ => CallKind::Other,
        };
        let cx = wit::Context {
            workspace: ws.to_string(),
            session: session.map(str::to_string),
            mastermind: session.is_some_and(|s| crate::mcp::mastermind_of(state, s)),
        };
        let slot = self.slot(&key)?;
        let mut guard = slot.live.clone().lock_owned().await;
        // An instance of another build (the plugin's `current` moved while
        // this slot lived) is never called again.
        if guard
            .as_ref()
            .is_some_and(|live| live.sha256 != m.wasm.sha256)
        {
            *guard = None;
        }
        if guard.is_none() {
            let permit = self
                .instances
                .0
                .clone()
                .try_acquire_owned()
                .map_err(|_| "all plugin instances are busy — retry shortly".to_string())?;
            let mut store = store_for(m, ws)?;
            store.data_mut().begin(state, &cx, budget, kind);
            store.set_epoch_deadline(1);
            // A component's start-up is guest code too. The permit rides
            // with the store, so an aborted start still counts until its
            // store is gone.
            let made = in_slot(guard, async move {
                let made =
                    tokio::time::timeout(budget + HOST_GRACE, instantiate(&pre, &mut store)).await;
                store.data_mut().end();
                (store, permit, made)
            })
            .await;
            let ((store, permit, made), back) = match made {
                Ok(made) => made,
                Err(why) => return Err(format!("{} did not start: {why}", m.name)),
            };
            guard = back;
            match made {
                Ok(Ok(plugin)) => {
                    *guard = Some(Live {
                        store,
                        plugin,
                        sha256: m.wasm.sha256.clone(),
                        _permit: permit,
                    })
                }
                Ok(Err(err)) => {
                    let why = describe(m, &err, budget, store.data().stderr.last_line());
                    tracing::warn!(plugin = %m.id, workspace = ws, %why, "plugin instantiate failed");
                    self.record_fault(m, &key, &why);
                    return Err(why);
                }
                Err(_) => {
                    let why = format!("{} did not start within its budget", m.name);
                    self.record_fault(m, &key, &why);
                    return Err(why);
                }
            }
        }
        // Out of the slot for the call, back only when it finished: a
        // caller dropped mid-call (a hook claude stopped waiting for, a
        // closed window's request) drops the instance with it (its guest
        // task is aborted, the slot held until the instance is gone),
        // instead of leaving one wasmtime can't enter again to trap the
        // next call.
        let mut live = guard.take().expect("instantiated above");
        let app = state.clone();
        let ran = in_slot(guard, async move {
            live.store.data_mut().begin(&app, &cx, budget, kind);
            live.store.set_epoch_deadline(1);
            let extra_ms = live.store.data().extra_ms.clone();
            let outcome =
                within(budget + HOST_GRACE, &extra_ms, invoke(&mut live, &cx, call)).await;
            live.store.data_mut().end();
            (live, outcome)
        })
        .await;
        slot.touch();
        // Cancelled under the call (never, short of a runtime shutdown): the
        // instance went with the task, and it is no fault of the plugin's.
        let ((live, outcome), mut guard) =
            ran.map_err(|why| format!("{} did not answer: {why}", m.name))?;
        let why = match outcome {
            Ok(Ok(reply)) => {
                *guard = Some(live);
                return Ok(reply);
            }
            Ok(Err(err)) => {
                let stderr = live.store.data().stderr.clone();
                let why = describe(m, &err, budget, stderr.last_line());
                tracing::warn!(
                    plugin = %m.id,
                    workspace = ws,
                    %why,
                    stderr = %stderr.contents(),
                    "plugin call trapped; its instance is dropped"
                );
                why
            }
            Err(_) => {
                let why = format!(
                    "{} did not answer within {} s and was abandoned",
                    m.name,
                    (budget + HOST_GRACE).as_secs()
                );
                tracing::warn!(plugin = %m.id, workspace = ws, "{why}");
                why
            }
        };
        // A trapped (or abandoned) instance is dead (`live` drops here): the
        // next call makes a fresh one.
        drop(live);
        self.record_fault(m, &key, &why);
        Err(why)
    }

    /// What `m` offers agents (its tool definitions as MCP JSON and its
    /// instruction paragraph). A component whose tool names differ from its
    /// manifest's `provides.mcp_tools` is refused everywhere: the card's
    /// Adds line and the call gate come from the manifest, so the two must
    /// agree. `tools` and `instructions` take no context, so the offer is
    /// the build's, never a workspace's: asked of a detached instance, kept
    /// in memory, and on disk (`offers.rs`) so a restarted daemon answers
    /// before it has compiled the build. A build that has not answered
    /// within `OFFER_WAIT` (a compile on a busy host) gets a provisional
    /// offer from its manifest (`provisional`), never kept: the next
    /// `initialize` or `tools/list` asks again.
    pub(crate) async fn offer(&self, state: &Arc<AppState>, m: &Manifest) -> Result<Offer, String> {
        let wait = self.offer_wait();
        Ok(self
            .settled_offer(state, m, Some(wait))
            .await?
            .unwrap_or_else(|| provisional(m)))
    }

    /// `m`'s offer for a reader that is no session (the install step's
    /// guidance line, `GET /plugins/{pid}/guidance`): the one kept, else
    /// asked and kept, however long its compile takes. The same gate as
    /// every call: a build that is faulted, held or no longer current never
    /// runs.
    pub(crate) async fn guidance(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
    ) -> Result<Offer, String> {
        self.settled_offer(state, m, None)
            .await?
            .ok_or_else(|| still_starting(m))
    }

    /// Warm-up (`warm`): `m`'s offer found and kept (asked and stored on
    /// disk when the disk has none), then its compile waited for, so warm
    /// compiles one build at a time.
    async fn prepare(&self, state: &Arc<AppState>, m: &Manifest) {
        if let Err(err) = self.settled_offer(state, m, None).await {
            tracing::debug!(plugin = %m.id, %err, "plugin offer not prepared");
        }
        let _ = component(m).await;
    }

    /// `m`'s offer once the gates pass: kept in memory, else found by the
    /// build's one task (`ask`), waited for at most `wait` (None: as long as
    /// it takes). `Ok(None)`: not found within `wait`; the task goes on.
    async fn settled_offer(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        wait: Option<Duration>,
    ) -> Result<Option<Offer>, String> {
        // Before any kept offer: a faulted, held or replaced build is never
        // served, from memory or from disk.
        may_run(state, m)?;
        if let Some(known) = crate::lock(&self.offers).get(&offer_key(m)) {
            return known.clone().map(Some);
        }
        if let Some(refused) = crate::lock(&self.refused).get(&offer_key(m)) {
            return Err(refused.clone());
        }
        let mut rx = self.ask(state, m);
        let found = async move {
            match rx.wait_for(Option::is_some).await {
                Ok(done) => (*done).clone().expect("waited for an answer"),
                Err(_) => Err(format!("{} did not answer", m.name)),
            }
        };
        let asked = match wait {
            None => found.await,
            Some(wait) => match tokio::time::timeout(wait, found).await {
                Ok(asked) => asked,
                Err(_) => return Ok(None),
            },
        };
        match asked? {
            None => Ok(None),
            Some(offer) => offer.map(Some),
        }
    }

    /// The task finding `m`'s offer: the one running, else started now. It
    /// is its own task, so a waiter that goes away (an MCP client that gave
    /// up) neither cancels it nor loses what it finds.
    fn ask(&self, state: &Arc<AppState>, m: &Manifest) -> Asking {
        let key = offer_key(m);
        let mut asking = crate::lock(&self.asking);
        // The task answers before `AskDone` releases its entry, so an entry
        // that already holds an answer (or whose task is gone) is a finished
        // ask: the caller after that answer asks again, as one after the
        // release does. Joining it would hand back the last trap uncounted.
        if let Some(rx) = asking.get(&key) {
            if rx.borrow().is_none() && rx.has_changed().is_ok() {
                return rx.clone();
            }
        }
        let (tx, rx) = tokio::sync::watch::channel(None);
        asking.insert(key.clone(), rx.clone());
        drop(asking);
        let (state, m) = (state.clone(), m.clone());
        let mine = rx.clone();
        #[cfg(test)]
        let finding = Finding::enter(&m);
        tokio::spawn(async move {
            #[cfg(test)]
            let _finding = finding;
            // Released however the task ends: a later caller never waits on
            // a task that is gone.
            let _done = AskDone {
                runtime: &state.plugin_runtime,
                key,
                mine,
            };
            state.plugin_runtime.find_offer(&state, &m, &tx).await;
        });
        rx
    }

    /// The disk's offer when it has one for this build that passes the
    /// check against the manifest now (served at once, then checked against
    /// the component once it compiled: `heal`), else the component's, asked
    /// once it compiled and then kept on disk. A kept answer can't refuse a
    /// build; only the component's own answer can.
    async fn find_offer(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        tx: &tokio::sync::watch::Sender<Option<Asked>>,
    ) {
        if let Some(raw) = super::offers::load(state, m).await {
            match checked(m, &raw) {
                Ok(offer) => {
                    let kept = self.keep_offer(state, m, &Ok(offer.clone()));
                    let _ = tx.send(Some(kept.map(|()| Some(Ok(offer)))));
                    self.heal(state, m, &raw).await;
                    return;
                }
                Err(why) => tracing::warn!(
                    plugin = %m.id,
                    %why,
                    "the plugin's offer kept on disk does not pass the check; asking the plugin"
                ),
            }
        }
        let raw = match self.ask_alone(state, m).await {
            Ok(Some(raw)) => raw,
            // Not in time: not ready, as a compile still running is.
            Ok(None) => {
                let _ = tx.send(Some(Ok(None)));
                return;
            }
            Err(err) => {
                let _ = tx.send(Some(Err(err)));
                return;
            }
        };
        let offer = checked(m, &raw);
        if let Err(refused) = &offer {
            tracing::error!(plugin = %m.id, %refused, "plugin refused");
        }
        match self.keep_offer(state, m, &offer) {
            Ok(()) => {
                let _ = tx.send(Some(Ok(Some(offer))));
                // The raw answer, checked again against the manifest when
                // it is read: what passes the check may change with it.
                super::offers::store(state, m, &raw).await;
            }
            Err(err) => {
                let _ = tx.send(Some(Err(err)));
            }
        }
    }

    /// Keep `offer` in memory, unless `m` stopped being the build that runs
    /// (updated, removed, held) while it was asked.
    fn keep_offer(
        &self,
        state: &AppState,
        m: &Manifest,
        offer: &Result<Offer, String>,
    ) -> Result<(), String> {
        super::still_current(state, m, None)?;
        crate::lock(&self.offers).insert(offer_key(m), offer.clone());
        Ok(())
    }

    /// `m`'s raw offer asked of a detached instance: no workspace's
    /// instance, so the offer never depends on which session asked first,
    /// and no workspace's fault count. A build that can't compile is
    /// remembered in `refused`, as `run` remembers it. One that did not
    /// answer within its budget (a loaded host) is `Ok(None)` and refuses
    /// nothing: the next caller asks again. A trap (or an instance that
    /// could not be made) counts in the build's own window
    /// (`offer_trapped`); `FAULT_LIMIT` within `FAULT_WINDOW` refuse it, the
    /// card says why, and switching the plugin off and on asks again.
    async fn ask_alone(&self, state: &AppState, m: &Manifest) -> Result<Option<RawOffer>, String> {
        let pre = match component(m).await {
            Ok(pre) => pre,
            Err(refused) => {
                crate::lock(&self.refused).insert(offer_key(m), refused.clone());
                return Err(refused);
            }
        };
        match self.ask_gated(state, m, pre).await? {
            Ok(raw) => Ok(Some(raw)),
            Err(failed) => self.ask_failed(m, failed),
        }
    }

    /// What a failed detached ask means: a timeout nothing, a trap one more
    /// in the build's window.
    fn ask_failed(&self, m: &Manifest, failed: AskFailure) -> Result<Option<RawOffer>, String> {
        match failed {
            AskFailure::Late(why) => {
                tracing::warn!(plugin = %m.id, %why, "plugin did not say what it offers in time; asked again on next use");
                Ok(None)
            }
            AskFailure::Trap(why) => {
                tracing::warn!(plugin = %m.id, %why, "plugin did not say what it offers");
                self.offer_trapped(m, &why);
                Err(why)
            }
        }
    }

    /// Count one trap of `m`'s `tools` / `instructions`; the `FAULT_LIMIT`th
    /// within `FAULT_WINDOW` refuses the build.
    fn offer_trapped(&self, m: &Manifest, why: &str) {
        let key = offer_key(m);
        let mut traps = crate::lock(&self.offer_traps);
        let times = traps.entry(key.clone()).or_default();
        let now = Instant::now();
        times.push_back(now);
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) > FAULT_WINDOW)
        {
            times.pop_front();
        }
        if times.len() >= FAULT_LIMIT {
            traps.remove(&key);
            drop(traps);
            tracing::warn!(plugin = %m.id, "plugin refused: its offer trapped {FAULT_LIMIT} times within a minute");
            crate::lock(&self.refused).insert(
                key,
                format!("{FAULT_LIMIT} failures within a minute; the last: {why}"),
            );
        }
    }

    /// Tests only: traps counted against `m`'s build's offer now.
    #[cfg(test)]
    pub(crate) fn offer_traps_for_tests(&self, m: &Manifest) -> usize {
        crate::lock(&self.offer_traps)
            .get(&offer_key(m))
            .map_or(0, VecDeque::len)
    }

    /// `ask_raw_detached` behind the gate, checked again after the compile
    /// and once an instance permit is held, right before the instance is
    /// made: a build whose trust was withdrawn, that was blocked or that
    /// was replaced while it compiled (up to a minute) never runs. The
    /// outer error is the gate's; the inner one a build that did not
    /// answer.
    async fn ask_gated(
        &self,
        state: &AppState,
        m: &Manifest,
        pre: Pre,
    ) -> Result<Result<RawOffer, AskFailure>, String> {
        may_run(state, m)?;
        let permit = self.instance_permit().await;
        may_run(state, m)?;
        Ok(ask_raw_detached(m, pre, permit).await)
    }

    /// One of the daemon's instance permits, waited for: the cap on live
    /// instances holds for a detached reader as for every call. The pool is
    /// never closed.
    async fn instance_permit(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.instances
            .0
            .clone()
            .acquire_owned()
            .await
            .expect("the instance pool is never closed")
    }

    /// A build whose offer came from disk, once it compiled in this process:
    /// asked again, and when its answer is not the one served, the file and
    /// the kept offer are replaced (a stale or altered file never survives
    /// the first compile). A build that does not compile, or whose
    /// component can't answer, loses the offer it was served and its file:
    /// the next caller asks the component and gets its real outcome.
    async fn heal(&self, state: &Arc<AppState>, m: &Manifest, served: &RawOffer) {
        let pre = match component(m).await {
            Ok(pre) => pre,
            Err(refused) => {
                tracing::warn!(plugin = %m.id, %refused, "plugin served from its kept offer does not compile; offer dropped");
                crate::lock(&self.refused).insert(offer_key(m), refused);
                self.drop_kept(state, m).await;
                return;
            }
        };
        let fresh = match self.ask_gated(state, m, pre).await {
            // No longer the build that runs: nothing to heal.
            Err(_) => return,
            Ok(Ok(fresh)) => fresh,
            // Dropped either way, once: the next caller asks the component
            // (one find task per build, each waiter bounded by `OFFER_WAIT`)
            // and gets its real outcome; a trap counts in the window.
            Ok(Err(failed)) => {
                tracing::warn!(
                    plugin = %m.id,
                    "plugin served from its kept offer did not answer; offer dropped, asked again on next use"
                );
                let _ = self.ask_failed(m, failed);
                self.drop_kept(state, m).await;
                return;
            }
        };
        if fresh == *served {
            return;
        }
        tracing::warn!(
            plugin = %m.id,
            version = %m.version,
            "the plugin's offer kept on disk is not what it answers now; replaced"
        );
        let offer = checked(m, &fresh);
        if super::still_current(state, m, None).is_err() {
            return;
        }
        if let Some(kept) = crate::lock(&self.offers).get_mut(&offer_key(m)) {
            *kept = offer;
        }
        super::offers::store(state, m, &fresh).await;
    }

    /// `m`'s kept offer gone, from memory and from disk.
    async fn drop_kept(&self, state: &Arc<AppState>, m: &Manifest) {
        crate::lock(&self.offers).remove(&offer_key(m));
        super::offers::remove(state, m).await;
    }

    /// Tests only: whether an offer is kept in memory for `m`'s build.
    #[cfg(test)]
    pub(crate) fn kept_offer_for_tests(&self, m: &Manifest) -> bool {
        crate::lock(&self.offers).contains_key(&offer_key(m))
    }

    /// A tool call, answered in the MCP result shape. The caller already
    /// checked the plugin is active in `ws`. A build still compiling is
    /// waited for at most `COMPILE_WAIT` in all; past that the call answers
    /// that the plugin is still starting (no fault: the compile goes on).
    pub(crate) async fn call_tool(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        ws: &str,
        session: &str,
        name: &str,
        args: &Value,
    ) -> Value {
        let wait = self.compile_wait();
        let started = Instant::now();
        match self.settled_offer(state, m, Some(wait)).await {
            Err(refused) => return tool_error(refused),
            Ok(None) => return tool_error(still_starting(m)),
            Ok(Some(_)) => {}
        }
        // An offer from disk is there before the build compiled.
        match component_within(m, wait.saturating_sub(started.elapsed())).await {
            None => return tool_error(still_starting(m)),
            Some(Err(refused)) => {
                crate::lock(&self.refused).insert(offer_key(m), refused.clone());
                return tool_error(refused);
            }
            Some(Ok(_)) => {}
        }
        let call = Call::Tool(name.to_string(), args.to_string());
        let mut answer = self.run(state, m, ws, Some(session), call).await;
        // A long tool: the call waits (the instance doesn't) for its job or
        // page call, then the plugin gives the final answer; past the hold,
        // its own "still running" text stands.
        if let Ok(Reply::ToolResult(result)) = &answer {
            if let Some(job) = result.wait.clone() {
                // A page call (`web-call`) or a job.
                let ended = if super::web_calls::is_call(&job) {
                    super::web_calls::tool_wait(state, &m.id, &job).await
                } else {
                    super::jobs::tool_wait(state, &m.id, &job).await
                };
                if ended {
                    let resume = Call::ToolResume(name.to_string(), job);
                    answer = self.run(state, m, ws, Some(session), resume).await;
                }
            }
        }
        match answer {
            Ok(Reply::Unsupported) => tool_error(format!("{} can't resume a tool", m.name)),
            Ok(Reply::ToolResult(result)) => {
                let text = clip(&result.text, RESULT_MAX);
                // Picture lines name files in this plugin's own output
                // folder here (`tools::answer_content`); read off the reactor.
                let dir = super::output::folder(&state.plugin_platform.output_root, &m.id, ws);
                let plain = |text: String| vec![json!({ "type": "text", "text": text })];
                let content = match crate::fs::FILESYSTEM_WORK.acquire().await {
                    Ok(permit) => {
                        let answer = text.clone();
                        tokio::task::spawn_blocking(move || {
                            let _permit = permit;
                            super::tools::answer_content(&dir, &answer)
                        })
                        .await
                        .unwrap_or_else(|_| plain(text))
                    }
                    Err(_) => plain(text),
                };
                if result.is_error {
                    json!({ "content": content, "isError": true })
                } else {
                    json!({ "content": content })
                }
            }
            Ok(_) => unreachable!("call-tool answers ToolResult"),
            Err(err) => tool_error(err),
        }
    }

    /// The Knowledge snapshot from a provider plugin: None when `known` is
    /// still current, else its stamp and its data — or why the data was
    /// refused (over `SNAPSHOT_MAX`, not JSON). A refused snapshot keeps its
    /// stamp, so the caller can hand it back and an unchanged tree is
    /// refused again without being read again.
    pub(crate) async fn knowledge(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        ws: &str,
        known: Option<&Value>,
    ) -> Result<Option<(Value, Result<Value, String>)>, String> {
        let call = Call::Knowledge(known.map(Value::to_string));
        let Reply::Knowledge(answer) = self.run(state, m, ws, None, call).await? else {
            unreachable!("knowledge answers Knowledge")
        };
        let Some(snapshot) = answer.map_err(|e| clip(&e, KNOWLEDGE_ERROR_MAX))? else {
            return Ok(None);
        };
        let over = |what: &str, len: usize, max: usize| {
            (len > max).then(|| {
                format!(
                    "{}'s {what} is {:.1} MiB, over the {} MiB it may be",
                    m.name,
                    len as f64 / f64::from(1 << 20),
                    max >> 20
                )
            })
        };
        if let Some(why) = over("stamp", snapshot.stamp.len(), STAMP_MAX) {
            return Err(why);
        }
        let too_big = over("snapshot", snapshot.data.len(), SNAPSHOT_MAX);
        // Megabytes of JSON: parsed on the blocking pool.
        let name = m.name.clone();
        tokio::task::spawn_blocking(move || {
            let parse = |what: &str, text: &str| {
                serde_json::from_str::<Value>(text)
                    .map_err(|e| format!("{name}: the snapshot's {what} is not JSON ({e})"))
            };
            let stamp = parse("stamp", &snapshot.stamp)?;
            let data = match too_big {
                Some(why) => Err(why),
                None => parse("data", &snapshot.data),
            };
            Ok(Some((stamp, data)))
        })
        .await
        .map_err(|e| format!("{}: reading its snapshot failed ({e})", m.name))?
    }

    /// Tell `m` something happened; a hook event may get one line back for
    /// the agent. Failures are logged and counted, never surfaced.
    pub(crate) async fn on_event(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        ws: &str,
        session: Option<&str>,
        event: wit::Event,
    ) -> Option<String> {
        match self.run(state, m, ws, session, Call::OnEvent(event)).await {
            Ok(Reply::Event(line)) => line
                .map(|l| clip(&l, HOOK_LINE_MAX))
                .filter(|l| !l.is_empty()),
            Ok(_) => unreachable!("on-event answers Event"),
            Err(err) => {
                tracing::debug!(plugin = %m.id, %err, "plugin event not handled");
                None
            }
        }
    }

    /// A 0.2 export that answers JSON text (`render`, `on-action`, `query`).
    async fn json_call(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        ws: &str,
        call: Call,
    ) -> Result<String, String> {
        match self.run(state, m, ws, None, call).await? {
            Reply::Json(answer) => answer.map_err(|e| clip(&e, KNOWLEDGE_ERROR_MAX)),
            Reply::Unsupported => Err(format!(
                "{} is built for plugin API {}, which has no screens",
                m.name, m.api
            )),
            _ => unreachable!("render, on-action and query answer Json"),
        }
    }

    /// A view's tree (JSON text), unchecked (`screens::check_tree`).
    pub(crate) async fn render(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        ws: &str,
        view: &str,
        args: &str,
    ) -> Result<String, String> {
        let call = Call::Render(view.to_string(), args.to_string());
        self.json_call(state, m, ws, call).await
    }

    /// A node's action: the view's new tree, or `null`.
    pub(crate) async fn on_action(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        ws: &str,
        view: &str,
        action: &str,
        payload: &str,
    ) -> Result<String, String> {
        let call = Call::Action(view.to_string(), action.to_string(), payload.to_string());
        self.json_call(state, m, ws, call).await
    }

    /// 0.3's web bundle: the tar of the plugin's pages, asked once per
    /// build (`plugins::web` unpacks and keeps it). Empty when it has none;
    /// an older build has none to give.
    pub(crate) async fn web_bundle(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        ws: &str,
    ) -> Result<Vec<u8>, String> {
        match self.run(state, m, ws, None, Call::WebBundle).await? {
            Reply::Bytes(bytes) => Ok(bytes),
            Reply::Unsupported => Err(format!(
                "{} is built for plugin API {}, which has no web pages",
                m.name, m.api
            )),
            _ => unreachable!("web-bundle answers Bytes"),
        }
    }

    /// A read the UI makes (`query`, 0.1 and 0.2).
    pub(crate) async fn query(
        &self,
        state: &Arc<AppState>,
        m: &Manifest,
        ws: &str,
        name: &str,
        args: &str,
    ) -> Result<String, String> {
        let call = Call::Query(name.to_string(), args.to_string());
        self.json_call(state, m, ws, call).await
    }

    /// Record a frame for the `/ws/events` clients showing `workspace`
    /// (`emit`, and the platform's `surface` and `view` frames).
    pub(crate) fn push_event(&self, workspace: &str, frame: String) {
        let mut events = crate::lock(&self.events);
        events.next += 1;
        let id = events.next;
        events
            .ring
            .push_back((id, Arc::from(workspace), Arc::from(frame)));
        while events.ring.len() > EVENTS_KEPT {
            events.ring.pop_front();
        }
    }

    /// The newest `emit` frame id: a (re)connecting client starts here.
    pub(crate) fn events_head(&self) -> u64 {
        crate::lock(&self.events).next
    }

    /// Frames newer than `last` for one client showing `workspace`,
    /// advancing its mark: a plugin's frames reach only the windows on its
    /// workspace (none, for a window on no workspace).
    pub(crate) fn events_since(&self, last: &mut u64, workspace: Option<&str>) -> Vec<Arc<str>> {
        let events = crate::lock(&self.events);
        let frames: Vec<Arc<str>> = events
            .ring
            .iter()
            .filter(|(id, ws, _)| *id > *last && Some(&**ws) == workspace)
            .map(|(_, _, f)| f.clone())
            .collect();
        *last = events.next;
        frames
    }
}

fn tool_error(text: String) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

/// A fresh store for `m` in `ws`: nothing granted, the limits armed, the
/// guest stopped past its deadline (the caller sets one before each call).
fn store_for(m: &Manifest, ws: &str) -> Result<Store<HostState>, String> {
    let access = super::capabilities::Access::of(m);
    let mut host = HostState::new(&m.id, ws, access);
    host.manifest = Some(Arc::new(m.clone()));
    let mut store = Store::new(&shared()?.engine, host);
    store.limiter(|s| &mut s.limits);
    // Yield to tokio on every tick; stop the guest past its budget.
    store.epoch_deadline_callback(|ctx| {
        Ok(if Instant::now() < ctx.data().deadline {
            UpdateDeadline::Yield(1)
        } else {
            UpdateDeadline::Interrupt
        })
    });
    Ok(store)
}

async fn instantiate(pre: &Pre, store: &mut Store<HostState>) -> wasmtime::Result<Bindings> {
    #[cfg(test)]
    if let Some(m) = &store.data().manifest {
        count(&INSTANCES, &format!("{}@{}", m.id, m.wasm.sha256));
    }
    match pre {
        Pre::V1(pre) => pre.instantiate_async(store).await.map(Bindings::V1),
        Pre::V2(pre) => pre.instantiate_async(store).await.map(Bindings::V2),
        Pre::V3(pre) => pre.instantiate_async(store).await.map(Bindings::V3),
        Pre::V4(pre) => pre.instantiate_async(store).await.map(Bindings::V4),
        Pre::V5(pre) => pre.instantiate_async(store).await.map(Bindings::V5),
        Pre::V6(pre) => pre.instantiate_async(store).await.map(Bindings::V6),
    }
}

/// What `m` offers, asked of an instance that belongs to no workspace and
/// is dropped once it answered: `tools` and `instructions` take no context,
/// and with no call in flight every host import answers an error, so the
/// component reads and writes nothing. For measuring a build's guidance
/// where no session is involved (`chimaera plugin caps` with no daemon at
/// all, `PluginRuntime::guidance`).
pub(crate) async fn detached_offer(m: &Manifest) -> Result<Offer, String> {
    let pre = component(m).await?;
    // No daemon's instance pool to draw from: the one instance of a
    // `chimaera plugin caps` run.
    let permit = Arc::new(tokio::sync::Semaphore::new(1))
        .try_acquire_owned()
        .expect("a fresh semaphore has its permit");
    let raw = ask_raw_detached(m, pre, permit)
        .await
        .map_err(AskFailure::into_words)?;
    checked(m, &raw)
}

/// The gate every call and every kept offer passes (tools, views, events, a
/// job's end): a copy that failed its checks, or a build that is blocked,
/// untrusted or refused by policy, never runs, whoever asks. A caller
/// holding `m` across an await (a long tool's resume, a route that looked
/// it up before an update or a remove) never runs that build again: its
/// `[access]` and code are no longer what runs.
fn may_run(state: &AppState, m: &Manifest) -> Result<(), String> {
    if let Some(fault) = &m.origin.fault {
        return Err(format!("{} can't run on this daemon: {fault}", m.name));
    }
    if super::trust::hold(state, m).is_some() {
        return Err(format!(
            "{} can't run here until it is trusted and allowed",
            m.name
        ));
    }
    super::still_current(state, m, None)
}

/// What a call answers while its build is still compiling.
pub(crate) fn still_starting(m: &Manifest) -> String {
    format!(
        "{} is still starting on this host (the first use after an install or a restart \
         compiles it). Call again in a few seconds.",
        m.name
    )
}

/// The offer of a build that has not answered yet: its manifest's tools,
/// each taking any object, no paragraph. Never kept: the session's next
/// `initialize` or `tools/list` gets the real one.
pub(crate) fn provisional(m: &Manifest) -> Offer {
    let description = format!(
        "{} is still starting on this host. Call this tool and it answers once it has; its \
         full description is there from your next session on.",
        m.name
    );
    Offer {
        tools: m
            .provides
            .mcp_tools
            .iter()
            .map(|name| {
                json!({
                    "name": name,
                    "description": clip(&description, TOOL_DESCRIPTION_MAX),
                    "inputSchema": { "type": "object" },
                })
            })
            .collect(),
        instructions: None,
    }
}

/// Releases a build's entry in `PluginRuntime::asking` when its task ends,
/// however it ends; an entry a later task replaced is left alone.
struct AskDone<'a> {
    runtime: &'a PluginRuntime,
    key: BuildKey,
    mine: Asking,
}

impl Drop for AskDone<'_> {
    fn drop(&mut self) {
        let mut asking = crate::lock(&self.runtime.asking);
        if asking
            .get(&self.key)
            .is_some_and(|rx| rx.same_channel(&self.mine))
        {
            asking.remove(&self.key);
        }
    }
}

/// A raw answer checked against `m`'s manifest, as every answer is,
/// fresh or read back from disk.
fn checked(m: &Manifest, raw: &RawOffer) -> Result<Offer, String> {
    check_offer(m, raw.defs(), raw.instructions.clone())
}

/// Why a detached ask got no answer.
#[derive(Debug)]
enum AskFailure {
    /// Its budget ran out: a loaded host as much as the plugin.
    Late(String),
    /// The guest trapped, or its instance could not be made.
    Trap(String),
}

impl AskFailure {
    fn into_words(self) -> String {
        match self {
            AskFailure::Late(why) | AskFailure::Trap(why) => why,
        }
    }
}

/// `m`'s raw offer asked of an instance that belongs to no workspace, on a
/// compiled build, holding `permit` while the instance lives.
async fn ask_raw_detached(
    m: &Manifest,
    pre: Pre,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Result<RawOffer, AskFailure> {
    #[cfg(test)]
    if test_value(&ASK_FAIL, &m.id).is_some() {
        return Err(AskFailure::Trap(format!(
            "{} did not answer: a test trap",
            m.name
        )));
    }
    #[cfg(test)]
    if test_value(&ASK_SLOW, &m.id).is_some() {
        return Err(AskFailure::Late(format!(
            "{} did not answer within its budget",
            m.name
        )));
    }
    let mut store = store_for(m, "").map_err(AskFailure::Trap)?;
    store.data_mut().deadline = Instant::now() + CALL_BUDGET;
    store.set_epoch_deadline(1);
    let cx = wit::Context {
        workspace: String::new(),
        session: None,
        mastermind: false,
    };
    let sha256 = m.wasm.sha256.clone();
    let asked = on_guest_threads(tokio::time::timeout(CALL_BUDGET + HOST_GRACE, async move {
        let plugin = instantiate(&pre, &mut store).await?;
        let mut live = Live {
            store,
            plugin,
            sha256,
            _permit: permit,
        };
        let Reply::Tools(defs) = invoke(&mut live, &cx, Call::Tools).await? else {
            unreachable!("tools answers Tools")
        };
        let Reply::Instructions(instructions) = invoke(&mut live, &cx, Call::Instructions).await?
        else {
            unreachable!("instructions answers Instructions")
        };
        Ok::<_, wasmtime::Error>((defs, instructions))
    }))
    .await;
    match asked {
        Ok(Ok(Ok((defs, instructions)))) => Ok(RawOffer::of(defs, instructions)),
        Ok(Ok(Err(err))) => Err(AskFailure::Trap(format!(
            "{} did not answer: {err:#}",
            m.name
        ))),
        // Cancelled (never, short of a runtime shutdown) refuses nothing,
        // like a budget that ran out.
        Ok(Err(_)) | Err(_) => Err(AskFailure::Late(format!(
            "{} did not answer within its budget",
            m.name
        ))),
    }
}

fn offer_key(m: &Manifest) -> BuildKey {
    (m.id.clone(), m.wasm.sha256.clone())
}

fn check_offer(
    m: &Manifest,
    defs: Vec<wit::ToolDef>,
    instructions: Option<String>,
) -> Result<Offer, String> {
    let mut offered: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    let mut declared: Vec<&str> = m.provides.mcp_tools.iter().map(String::as_str).collect();
    offered.sort_unstable();
    declared.sort_unstable();
    if offered != declared {
        return Err(format!(
            "{} is refused: its component offers the tools [{}] but its manifest names [{}]",
            m.name,
            offered.join(", "),
            declared.join(", ")
        ));
    }
    let total: usize = defs.iter().map(|d| d.input_schema.len()).sum();
    if total > TOOL_SCHEMAS_TOTAL_MAX {
        return Err(format!(
            "{} is refused: its tools' input schemas are over {} KiB together",
            m.name,
            TOOL_SCHEMAS_TOTAL_MAX / 1024
        ));
    }
    let mut tools = Vec::with_capacity(defs.len());
    for def in defs {
        if def.input_schema.len() > TOOL_SCHEMA_MAX {
            return Err(format!(
                "{} is refused: the input schema of {} is over {} KiB",
                m.name,
                def.name,
                TOOL_SCHEMA_MAX / 1024
            ));
        }
        let schema: Value = serde_json::from_str(&def.input_schema).map_err(|e| {
            format!(
                "{} is refused: the input schema of {} is not JSON ({e})",
                m.name, def.name
            )
        })?;
        // MCP clients validate the whole `tools/list`: one schema that isn't
        // an object schema loses the agent every chimaera tool, not just
        // this plugin's.
        if schema.get("type").and_then(Value::as_str) != Some("object") {
            return Err(format!(
                "{} is refused: the input schema of {} is not a JSON object schema \
                 (`\"type\": \"object\"`)",
                m.name, def.name
            ));
        }
        tools.push(json!({
            "name": def.name,
            "description": clip(&def.description, TOOL_DESCRIPTION_MAX),
            "inputSchema": schema,
        }));
    }
    Ok(Offer {
        tools,
        instructions: instructions.map(|i| clip(&i, INSTRUCTIONS_MAX)),
    })
}

/// A hook the agent fired (`SessionStart`, `UserPromptSubmit`): each active
/// plugin that declared `hook` may add one line to the hook's context.
pub(crate) async fn hook(state: &Arc<AppState>, session: &str, event: &str) -> Vec<String> {
    let Some(ws) = super::workspace_of_session(state, session) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for m in super::active(state, &ws).await {
        if !m.provides.hears(super::EventKind::Hook) {
            continue;
        }
        let ev = wit::Event::Hook(wit::Hook {
            session: session.to_string(),
            name: event.to_string(),
        });
        if let Some(line) = state
            .plugin_runtime
            .on_event(state, &m, &ws, Some(session), ev)
            .await
        {
            lines.push(line);
        }
    }
    lines
}

/// A session ended for good: the active plugins that declared
/// `session-ended` and keep state in its workspace hear it (so they can
/// drop what they kept for it).
/// Resolved now — the caller is about to drop the session's workspace
/// mapping — and delivered off the caller's path.
pub(crate) fn session_ended(state: &Arc<AppState>, session: &str) {
    let Some(ws) = super::workspace_of_session(state, session) else {
        return;
    };
    let state = state.clone();
    let session = session.to_string();
    tokio::spawn(async move {
        for m in super::active(&state, &ws).await {
            // A plugin that keeps nothing here has nothing to forget; don't
            // instantiate it just to say so.
            if !m.provides.hears(super::EventKind::SessionEnded)
                || !crate::lock(&state.plugin_state).holds(&m.id, &ws)
            {
                continue;
            }
            let ev = wit::Event::SessionEnded(session.clone());
            state
                .plugin_runtime
                .on_event(&state, &m, &ws, None, ev)
                .await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_busy_slots_keep_the_same_instance_for_queued_calls() {
        let runtime = PluginRuntime::default();
        let key = ("test".into(), "0".into());
        let first = runtime.slot(&key).unwrap();
        let held: Vec<_> = (1..MAX_INSTANCES)
            .map(|i| runtime.slot(&("test".into(), i.to_string())).unwrap())
            .collect();
        assert!(runtime.slot(&("test".into(), "overflow".into())).is_err());
        let again = runtime.slot(&key).unwrap();
        assert!(
            Arc::ptr_eq(&first, &again),
            "an in-flight slot must not be evicted"
        );
        drop(held);
        assert!(runtime.slot(&("test".into(), "overflow".into())).is_ok());
    }

    #[test]
    fn review_memory_budget_is_shared_by_all_memories_in_a_store() {
        let mut store = Store::new(
            &shared().unwrap().engine,
            HostState::new("test", "ws", crate::plugins::capabilities::Access::NONE),
        );
        store.limiter(|s| &mut s.limits);
        let forty_mb = wasmtime::MemoryType::new(640, None);
        assert!(wasmtime::Memory::new(&mut store, forty_mb.clone()).is_ok());
        assert!(
            wasmtime::Memory::new(&mut store, forty_mb).is_err(),
            "two memories must not bypass the 64 MiB budget"
        );
    }

    #[test]
    fn review_table_budget_is_shared_by_all_tables_in_a_store() {
        let mut store = Store::new(
            &shared().unwrap().engine,
            HostState::new("test", "ws", crate::plugins::capabilities::Access::NONE),
        );
        store.limiter(|s| &mut s.limits);
        let table = wasmtime::TableType::new(wasmtime::RefType::FUNCREF, 40_000, None);
        assert!(wasmtime::Table::new(&mut store, table.clone(), wasmtime::Ref::Func(None)).is_ok());
        assert!(wasmtime::Table::new(&mut store, table, wasmtime::Ref::Func(None)).is_err());
    }

    /// MCP clients validate the whole `tools/list`: a plugin whose schema
    /// isn't an object schema is refused, so it can't cost agents every
    /// chimaera tool; long descriptions are clipped.
    #[test]
    fn a_tool_offer_needs_object_schemas() {
        let m = crate::plugins::test_catalog::fixture();
        let defs = |schema: &str, description: &str| -> Vec<wit::ToolDef> {
            m.provides
                .mcp_tools
                .iter()
                .map(|name| wit::ToolDef {
                    name: name.clone(),
                    description: description.to_string(),
                    input_schema: schema.to_string(),
                })
                .collect()
        };
        let offer = check_offer(&m, defs(r#"{"type":"object"}"#, &"d".repeat(5000)), None).unwrap();
        assert_eq!(offer.tools.len(), m.provides.mcp_tools.len());
        assert!(offer.tools[0]["description"].as_str().unwrap().len() <= TOOL_DESCRIPTION_MAX);
        for bad in [
            r#""string""#,
            r#"[]"#,
            r#"{"properties":{}}"#,
            r#"{"type":"array"}"#,
        ] {
            let err = check_offer(&m, defs(bad, "x"), None).err().unwrap();
            assert!(err.contains("object schema"), "{bad}: {err}");
        }
        let huge = format!(
            r#"{{"type":"object","description":"{}"}}"#,
            "x".repeat(TOOL_SCHEMA_MAX)
        );
        assert!(check_offer(&m, defs(&huge, "x"), None).is_err());
    }

    /// The daemon-wide guest memory budget spans stores, and a dropped
    /// store gives its share back.
    #[test]
    fn guest_memory_is_capped_across_instances_and_freed_when_one_goes() {
        let budget: &'static SharedMemory = Box::leak(Box::new(SharedMemory {
            used: std::sync::atomic::AtomicUsize::new(0),
            cap: 60 << 20,
        }));
        let store = || {
            let mut host = HostState::new("test", "ws", crate::plugins::capabilities::Access::NONE);
            host.limits.shared = budget;
            let mut store = Store::new(&shared().unwrap().engine, host);
            store.limiter(|s| &mut s.limits);
            store
        };
        let forty_mb = wasmtime::MemoryType::new(640, None);
        let mut first = store();
        let mut second = store();
        assert!(wasmtime::Memory::new(&mut first, forty_mb.clone()).is_ok());
        assert!(
            wasmtime::Memory::new(&mut second, forty_mb.clone()).is_err(),
            "two instances must not pass the daemon-wide budget together"
        );
        drop(first);
        assert_eq!(budget.used.load(Ordering::Relaxed), 0);
        assert!(wasmtime::Memory::new(&mut second, forty_mb).is_ok());
    }

    /// Many tools under the per-tool cap still can't flood `tools/list`.
    #[test]
    fn a_plugins_tool_schemas_are_capped_together() {
        let mut m = (*crate::plugins::test_catalog::fixture()).clone();
        m.provides.mcp_tools = (0..20).map(|i| format!("t{i}")).collect();
        let schema = format!(
            r#"{{"type":"object","description":"{}"}}"#,
            "x".repeat(TOOL_SCHEMA_MAX - 64)
        );
        let defs: Vec<wit::ToolDef> = m
            .provides
            .mcp_tools
            .iter()
            .map(|name| wit::ToolDef {
                name: name.clone(),
                description: "d".into(),
                input_schema: schema.clone(),
            })
            .collect();
        let err = check_offer(&m, defs.clone(), None).err().unwrap();
        assert!(err.contains("together"), "{err}");
        m.provides.mcp_tools.truncate(8);
        assert!(check_offer(&m, defs[..8].to_vec(), None).is_ok());
    }

    /// One build compiling (seconds on a slow login node) never holds up a
    /// call to a build that is already compiled.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_slow_compile_never_blocks_a_compiled_build() {
        let fast = crate::plugins::test_catalog::fixture();
        component(&fast).await.unwrap();
        let mut slow = (*fast).clone();
        slow.id = "slow-compile-test".into();
        set_compile_delay_for_tests(&slow.id, Some(Duration::from_secs(3)));
        let compiling = tokio::spawn(async move { component(&slow).await.map(|_| ()) });
        tokio::time::sleep(Duration::from_millis(200)).await;
        let started = Instant::now();
        component(&fast).await.unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a compiled build waited {:?} on another's compile",
            started.elapsed()
        );
        assert!(!compiling.is_finished());
        compiling.await.unwrap().unwrap();
    }

    /// A compile whose only waiter gave up (an MCP client that stopped
    /// waiting) still finishes, once, and the next caller gets that build
    /// without a second compile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_compile_whose_waiter_gave_up_still_finishes_once() {
        let mut m = (*crate::plugins::test_catalog::fixture()).clone();
        m.id = "dropped-waiter-test".into();
        set_compile_delay_for_tests(&m.id, Some(Duration::from_millis(800)));
        let gave_up = tokio::time::timeout(Duration::from_millis(100), component(&m)).await;
        assert!(gave_up.is_err(), "the compile can't be done yet");
        let started = Instant::now();
        loop {
            let done = crate::lock(&shared().unwrap().compiled)
                .hit(&m.id, &m.wasm.sha256)
                .is_some();
            if done {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "the abandoned compile never finished"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let asked = Instant::now();
        component(&m).await.unwrap();
        assert!(asked.elapsed() < Duration::from_millis(500));
        assert_eq!(compiles_for_tests(&m.id), 1);
        set_compile_delay_for_tests(&m.id, None);
    }

    /// Two waiters on one compile, the first dropped mid-way: one compile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiters_share_one_compile_whoever_goes_away() {
        let mut m = (*crate::plugins::test_catalog::fixture()).clone();
        m.id = "shared-compile-test".into();
        set_compile_delay_for_tests(&m.id, Some(Duration::from_millis(600)));
        let first = {
            let m = m.clone();
            tokio::spawn(async move { component(&m).await.map(|_| ()) })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        first.abort();
        component(&m).await.unwrap();
        component(&m).await.unwrap();
        assert_eq!(compiles_for_tests(&m.id), 1);
        set_compile_delay_for_tests(&m.id, None);
    }

    /// The provisional offer: every manifest tool, any object, no paragraph.
    #[test]
    fn a_provisional_offer_names_the_manifests_tools() {
        let m = crate::plugins::test_catalog::fixture();
        let offer = provisional(&m);
        assert!(offer.instructions.is_none());
        let names: Vec<&str> = offer
            .tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, m.provides.mcp_tools);
        for tool in &offer.tools {
            assert_eq!(tool["inputSchema"], json!({"type": "object"}));
            let said = tool["description"].as_str().unwrap();
            assert!(
                said.starts_with("Test fixture is still starting on this host."),
                "{said}"
            );
        }
    }

    /// Three builds asked together (a session connecting with three
    /// plugins on) never compile more than two at once; the third waits its
    /// turn and then compiles.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn at_most_two_builds_compile_at_once() {
        let builds: Vec<Manifest> = (0..3)
            .map(|i| {
                let mut m = (*crate::plugins::test_catalog::fixture()).clone();
                m.id = format!("compile-slots-test-{i}");
                set_test_value(&COMPILE_HOLD, &m.id, Some(Duration::from_millis(700)));
                m
            })
            .collect();
        // Only these builds hold a slot (`COMPILE_HOLD`), so only they count.
        *crate::lock(&IN_SLOT) = (0, 0);
        let started = Instant::now();
        let all = futures::future::join_all(builds.iter().map(component)).await;
        assert!(all.iter().all(Result::is_ok));
        // Two slots, three builds holding one 700 ms each: the third
        // started only once one of the first two was done.
        assert!(
            started.elapsed() >= Duration::from_millis(1400),
            "{:?}",
            started.elapsed()
        );
        let (now, peak) = *crate::lock(&IN_SLOT);
        assert_eq!(now, 0);
        assert!((1..=COMPILES_AT_ONCE).contains(&peak), "{peak}");
        for m in &builds {
            set_test_value(&COMPILE_HOLD, &m.id, None);
            assert_eq!(compiles_for_tests(&m.id), 1);
        }
    }

    #[test]
    fn review_failed_allocations_refund_only_their_own_budget() {
        let mut budget = AllocationBudget::default();
        assert!(budget.grow(0, 10, None, 64));
        assert!(budget.grow(0, 20, None, 64));
        budget.failed();
        assert_eq!(budget.used, 10);
        assert!(!budget.grow(0, 20, Some(15), 64));
        budget.failed();
        assert_eq!(budget.used, 10);
        assert!(budget.grow(10, 64, None, 64));
        assert!(!budget.grow(0, 1, None, 64));
    }

    fn thread_name() -> Option<String> {
        std::thread::current().name().map(str::to_string)
    }

    /// Guest code is polled on the guest threads, while what it starts
    /// (here a spawned task, as a job or a package write is) stays on the
    /// caller's runtime: the test's single thread.
    #[tokio::test]
    async fn guest_code_runs_on_its_own_threads_and_its_work_on_the_callers() {
        let home = thread_name();
        let (polled, spawned) = on_guest_threads(async {
            let spawned = tokio::spawn(async { thread_name() });
            (thread_name(), spawned)
        })
        .await
        .unwrap();
        assert_eq!(polled.as_deref(), Some("plugin-guest"));
        assert_eq!(spawned.await.unwrap(), home);
    }

    /// A caller that stops waiting takes the guest's future with it (and so
    /// the instance it owns), as when the call ran on the caller's task.
    #[tokio::test]
    async fn a_dropped_caller_drops_its_guest_future() {
        struct Gone(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Gone {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let held = Gone(gone.clone());
        let call = on_guest_threads(async move {
            let _held = held;
            std::future::pending::<()>().await
        });
        assert!(tokio::time::timeout(Duration::from_millis(50), call)
            .await
            .is_err());
        let started = Instant::now();
        while !gone.load(Ordering::SeqCst) {
            assert!(started.elapsed() < Duration::from_secs(5), "never dropped");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}
