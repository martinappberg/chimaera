//! Remote daemon orchestration over the system `ssh`: discovery, binary
//! install, daemon start, and port-forward tunnels. Shared by the CLI
//! (`chimaera connect`) and the native shell, so both speak the exact same
//! protocol to a host — including inheriting the user's `~/.ssh/config`
//! (ProxyJump, 2FA) by never reimplementing the ssh client.
//!
//! The user authenticates to a host once — password or 2FA — and every
//! subsequent command, file copy, tunnel and new window shares that one
//! connection with no further prompts. Two transports do the sharing
//! ([`transport`]): a chimaera-owned OpenSSH ControlMaster that every
//! ssh/scp call rides (see [`ssh_opts`]; macOS and Linux by default), or one
//! long-lived ssh running `chimaera relay` on the host, whose stdio carries
//! every call as a stream ([`relay`]; Windows, whose OpenSSH has no
//! ControlMaster, and any host or process that asks for it). The shared ssh
//! options also set a trust-on-first-use host-key policy, so a freshly
//! installed app can connect to a host it has never seen without a tty to
//! confirm the key.
#![cfg_attr(
    test,
    allow(
        clippy::disallowed_methods,
        reason = "unit tests spawn under the test runner's console and may use std's canonicalize and home; production code is linted in the non-test build"
    )
)]

pub mod cluster;
pub mod hosts;
// Read only on Windows; its classifier is unit-tested everywhere.
#[cfg(any(windows, test))]
mod key_agent;
pub mod relay;
mod ssh_stdin;
pub mod terminal_bridge;
pub mod transport;

pub use transport::{
    set_host_transport, transport_kind, RemoteChild, TransportKind, TRANSPORT_ENV,
};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context};
use chimaera_core::slurm::Scheduler;
use chimaera_core::{same_node, Manifest};
use tokio::process::{Child, Command};

/// Per-child context inherited by the native app's SSH_ASKPASS helper. This
/// must be set on every ssh/scp process individually: multiple hosts may
/// connect concurrently, so a process-global "current host" would race and
/// show one host's authentication prompt in another host's windows.
pub const ASKPASS_ALIAS_ENV: &str = "CHIMAERA_ASKPASS_ALIAS";

/// The line the app's askpass helper writes to stderr when the user cancels
/// an authentication prompt — right before it ends the ssh that asked, since
/// OpenSSH reads a failed askpass as an empty answer and just asks again.
/// ssh's stderr is captured, so the line is how a cancel reaches the connect
/// flow (and the user, as the failure text) instead of reading as an
/// unreachable host.
pub const ASKPASS_CANCELLED: &str = "authentication cancelled";

/// Environment every ssh/scp this process spawns gets on top of its own
/// (`transport_command`), set once at startup. The native app on Windows
/// puts its askpass relay here rather than in its own environment, which
/// every program it starts (a browser, Explorer, the update's installer and
/// the app that relaunches) would otherwise inherit.
static SSH_CHILD_ENV: std::sync::OnceLock<Vec<(std::ffi::OsString, std::ffi::OsString)>> =
    std::sync::OnceLock::new();

/// Set the environment every ssh/scp child gets (`SSH_CHILD_ENV`). Only the
/// first call takes effect; a later one returns `false`.
pub fn set_ssh_child_env(vars: Vec<(std::ffi::OsString, std::ffi::OsString)>) -> bool {
    SSH_CHILD_ENV.set(vars).is_ok()
}

/// The ssh ControlMaster socket path pattern for chimaera connections. `%C`
/// is ssh's own hash of (localhost, remotehost, port, user): unique per
/// destination and short. The parent dir is created on demand (ssh will not
/// create it for the socket).
///
/// The WHOLE expanded socket path must stay under the ~104-byte unix-socket
/// (`sun_path`) limit. `data_dir()/cm/%C` clears it comfortably for the normal
/// `~/.chimaera` home, but an isolated `CHIMAERA_HOME` under a deep worktree
/// path (the dev app) overshoots even though `%C` keeps the leaf short — ssh
/// then fails every call with "ControlPath too long". So when the preferred
/// path wouldn't fit, anchor the socket in a short `/tmp` dir keyed by a hash of
/// the home: short enough for `sun_path`, yet still distinct per home so a dev
/// app's master never collides with the real app's. A normal home is
/// unaffected — it keeps `data_dir()/cm/%C`.
fn control_path() -> String {
    // Win32-OpenSSH has no ControlMaster; there is no socket to place.
    if cfg!(windows) {
        return "none".to_string();
    }
    let data_dir = chimaera_core::data_dir();
    let dir = control_dir(&data_dir);
    let shared = (!dir.starts_with(&data_dir)).then_some(data_dir.as_path());
    if !prepare_control_dir(&dir, shared) {
        // No multiplexing (every call authenticates) beats riding a socket
        // directory someone else controls.
        return "none".to_string();
    }
    dir.join("%C").to_string_lossy().into_owned()
}

/// Create the socket directory, refusing a shared one we don't own. The
/// `/tmp` fallback (`shared`: `Some(a path we own)`) is a predictable name any
/// local user can create first; a directory they own would let them plant a
/// "master" socket our ssh joins as a mux client. So both levels of the
/// fallback must be ours and private ([`chimaera_core::ensure_private_dir`]);
/// `false` = don't use `dir`.
fn prepare_control_dir(dir: &Path, shared: Option<&Path>) -> bool {
    let Some(ours) = shared else {
        if let Err(e) = std::fs::create_dir_all(dir) {
            tracing::warn!("failed to create ssh control dir {}: {e}", dir.display());
        }
        return true;
    };
    let private = |level: &Path| {
        chimaera_core::ensure_private_dir(level).or_else(|e| {
            if tighten_own_dir(level, ours) {
                chimaera_core::ensure_private_dir(level)
            } else {
                Err(e)
            }
        })
    };
    let made = dir
        .parent()
        .map_or(Ok(()), private)
        .and_then(|()| private(dir));
    if let Err(e) = made {
        tracing::warn!(
            "not using ssh control dir {}: {e}; ssh connections won't be shared",
            dir.display()
        );
        return false;
    }
    true
}

/// Make `dir` 0700 when it is a real directory owned by the owner of `ours`
/// that nobody else could write to — the fallback as earlier builds created
/// it (0755). One that others could write may hold something they planted,
/// so it is never adopted.
fn tighten_own_dir(dir: &Path, ours: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (Ok(meta), Ok(owner)) = (std::fs::symlink_metadata(dir), std::fs::metadata(ours))
        else {
            return false;
        };
        meta.is_dir()
            && meta.uid() == owner.uid()
            && meta.mode() & 0o022 == 0
            && std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, ours);
        false
    }
}

/// Whether ssh calls to `host` share a ControlMaster. Over the relay the one
/// ssh is chimaera's own connection, and with one login per call there is
/// nothing to share; in both the `-O` control operations have no master to
/// address. (Windows' built-in OpenSSH does not implement ControlMaster, so
/// it never is the transport there.)
fn multiplexing(host: &str) -> bool {
    transport::transport_kind(host) == TransportKind::ControlMaster
}

/// The ssh/scp process builder. Windows children get no console window (the
/// app is a GUI process); every child gets `SSH_CHILD_ENV`.
fn transport_command(program: &str) -> Command {
    let mut c = transport_program(program);
    if let Some(vars) = SSH_CHILD_ENV.get() {
        c.envs(vars.iter().map(|(key, value)| (key, value)));
    }
    c
}

fn transport_program(program: &str) -> Command {
    #[cfg(test)]
    if let Some(fake) = FAKE_TRANSPORT.with(|f| f.borrow().clone()) {
        let mut c = Command::new(fake);
        c.arg(program);
        return c;
    }
    Command::from(chimaera_core::proc::command(program))
}

#[cfg(test)]
thread_local! {
    /// Test seam: a script that stands in for every ssh/scp spawned on this
    /// thread, run as `<script> <program> <argv…>`. Thread-local because
    /// tests run concurrently and `#[tokio::test]` spawns on the test thread.
    static FAKE_TRANSPORT: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// A `curl` invocation with the same no-console discipline as every other
/// child this GUI-adjacent crate spawns on Windows.
fn curl_command() -> Command {
    Command::from(chimaera_core::proc::command("curl"))
}

/// Per-child output ceilings. Every caller expects small control-plane JSON,
/// version text, or diagnostics; downloads write to a file. Keeping the caps
/// here prevents a noisy/malicious endpoint from exhausting the GUI process
/// before the wall-clock timeout fires.
const CHILD_STDOUT_MAX_BYTES: usize = 8 * 1024 * 1024;
const CHILD_STDERR_MAX_BYTES: usize = 1024 * 1024;

async fn read_bounded<R>(reader: R, cap: usize, stream: &str) -> anyhow::Result<Vec<u8>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut bytes = Vec::with_capacity(cap.min(64 * 1024));
    reader
        .take(cap as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .with_context(|| format!("failed to read child {stream}"))?;
    if bytes.len() > cap {
        bail!("child {stream} exceeded the {cap}-byte limit");
    }
    Ok(bytes)
}

/// Collect an already-spawned child's piped output with byte and time bounds.
/// On overflow/timeout the child is killed and reaped; dropping a read future
/// closes its pipe, so a producer cannot remain wedged behind backpressure.
async fn collect_child_bounded(
    mut child: Child,
    secs: u64,
    what: &str,
) -> anyhow::Result<std::process::Output> {
    let stdout = child.stdout.take().context("child stdout was not piped")?;
    let stderr = child.stderr.take().context("child stderr was not piped")?;
    let collect = async {
        let (stdout, stderr) = tokio::try_join!(
            read_bounded(stdout, CHILD_STDOUT_MAX_BYTES, "stdout"),
            read_bounded(stderr, CHILD_STDERR_MAX_BYTES, "stderr"),
        )?;
        let status = child.wait().await.context("failed to wait for child")?;
        Ok::<_, anyhow::Error>(std::process::Output {
            status,
            stdout,
            stderr,
        })
    };

    match tokio::time::timeout(Duration::from_secs(secs), collect).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(err)) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(err).with_context(|| format!("failed to collect {what}"))
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            bail!("{what} timed out after {secs}s")
        }
    }
}

/// Collect a command's output with hard byte and time bounds, so a wedged
/// child cannot hang a caller forever (ssh's own `ConnectTimeout` only bounds
/// the TCP connect).
async fn output_bounded(
    cmd: &mut Command,
    secs: u64,
    what: &str,
) -> anyhow::Result<std::process::Output> {
    cmd.kill_on_drop(true);
    // Never the caller's stdin: in the CLI, ssh would forward keystrokes
    // typed during a connect to the remote command. Callers that feed a
    // script spawn their own child.
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = cmd
        .spawn()
        .with_context(|| format!("failed to run {what}"))?;
    collect_child_bounded(child, secs, what).await
}

/// The ControlMaster socket DIRECTORY for a given state dir: `<data_dir>/cm`
/// normally, or a short `/tmp/chimaera-<home-hash>/cm` when that would push the
/// expanded socket path past the `sun_path` limit (a deep isolated
/// `CHIMAERA_HOME`). Pure so the length invariant can be tested without env.
fn control_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    /// `%C` expands to a 40-hex-char hash. OpenSSH appends a temporary
    /// `.XXXXXXXXXXXX...` suffix while creating the mux listener, and macOS
    /// applies the same `sun_path` limit to that transient path.
    const C_LEAF_WITH_OPENSSH_TMP_SUFFIX: usize = 40 + 1 + 16;
    /// Headroom under the ~104-byte `sun_path` cap.
    const SUN_PATH_SAFE: usize = 100;

    let preferred = data_dir.join("cm");
    if preferred.as_os_str().len() + 1 + C_LEAF_WITH_OPENSSH_TMP_SUFFIX <= SUN_PATH_SAFE {
        preferred
    } else {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        data_dir.hash(&mut h);
        // Keep the `/cm` tail so the socket shape (`…/cm/%C`) is stable per home.
        std::path::PathBuf::from(format!("/tmp/chimaera-{:08x}", h.finish() as u32)).join("cm")
    }
}

/// The `-o` options shared by every chimaera ssh/scp call to a host.
///
/// *ControlMaster* — `ControlMaster=auto` makes the first connection the
/// master and later ones reuse it; `ControlPersist` keeps it warm after
/// clients disconnect so reconnects and new windows skip re-authentication.
///
/// *Host key* — `StrictHostKeyChecking=accept-new` is the trust-on-first-use
/// policy a windowed app needs: ssh has no tty to answer the "authenticity of
/// host … (yes/no)?" prompt, so a freshly installed app connecting to a host
/// it has never seen would otherwise fail outright. `accept-new` records an
/// unknown key automatically but still *refuses* a changed one — keeping the
/// MITM protection that a blanket `=no` would throw away. A command-line `-o`
/// beats `~/.ssh/config`, so it is left out for an alias whose own effective
/// setting is stricter (`StrictHostKeyChecking yes`, see
/// [`learn_ssh_config`]): the user's choice wins.
///
/// *Liveness* — `ConnectTimeout` bounds the TCP connect so an unreachable
/// host fails in seconds instead of the OS default (minutes) — a hung
/// connect pins the UI in "connecting". `ServerAliveInterval`/`CountMax`
/// make the ControlMaster and `-N` tunnel children *notice* a dead link
/// (laptop sleep, network change) within ~45s and exit; without them a dead
/// tunnel keeps its local listener open for hours, so every liveness probe
/// lies "up" and reconnect becomes a no-op.
fn ssh_opts(host: &str) -> Vec<String> {
    let mut opts: Vec<String> = if multiplexing(host) {
        vec![
            "-o".into(),
            "ControlMaster=auto".into(),
            "-o".into(),
            format!("ControlPath={}", control_path()),
            "-o".into(),
            "ControlPersist=10m".into(),
        ]
    } else {
        // Explicit, so a `ControlMaster` in the user's config cannot reach
        // these calls: Win32 OpenSSH rejects or ignores it, and the relay's
        // one ssh must be its own connection, never a client of a master
        // that can exit under it.
        vec![
            "-o".into(),
            "ControlMaster=no".into(),
            "-o".into(),
            "ControlPath=none".into(),
        ]
    };
    opts.extend(host_key_opts(host));
    opts.extend(mac_opts(host));
    opts.extend([
        "-o".into(),
        "ConnectTimeout=15".into(),
        "-o".into(),
        "ServerAliveInterval=15".into(),
        "-o".into(),
        "ServerAliveCountMax=3".into(),
        // Compression: negotiated once at master creation and inherited by
        // every mux channel. Terminal streams and escape-sequence snapshots
        // compress enormously; on the WAN links this product targets (HPC
        // login nodes) that is bandwidth the tunnel doesn't spend, and the
        // CPU cost measured negligible (~2% of one core encrypting a
        // 75 Mbit/s flood, before compression shrinks it). Applies only to
        // chimaera's own masters — the user's ssh config is untouched.
        "-o".into(),
        "Compression=yes".into(),
    ]);
    opts
}

/// The trust-on-first-use pair for `host`, or nothing when the user's own
/// config is stricter. Unlearned aliases get the pair (the old behavior).
fn host_key_opts(host: &str) -> Vec<String> {
    let stricter = HOST_KEY_STRICT
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(host)
        .copied()
        .unwrap_or(false);
    if stricter {
        Vec::new()
    } else {
        vec!["-o".into(), "StrictHostKeyChecking=accept-new".into()]
    }
}

/// MACs the ssh client Windows ships computes wrongly. OpenSSH_for_Windows
/// 9.5p2 (LibreSSL 3.8.2; reports name builds back to 8.6) gets the umac-128
/// pair wrong: when one is negotiated the connection dies before
/// authentication with "Corrupted MAC on input" / "message authentication
/// code incorrect". A MAC
/// is only negotiated beside a cipher that carries none of its own, so this
/// bites servers whose cipher list has no chacha20 and puts aes-ctr first —
/// found live on such a server, which another OpenSSH client on the same
/// machine reached with the very same cipher and MAC. The umac-64 pair is
/// left in: nothing here offered it, and no report names it.
const WINDOWS_BROKEN_MACS: [&str; 2] = ["umac-128-etm@openssh.com", "umac-128@openssh.com"];

/// The `MACs=` option that keeps a Windows connection off
/// [`WINDOWS_BROKEN_MACS`], given the host's effective list from `ssh -G`
/// (`None` = not learned). Learned: that list without them, so a `MACs`
/// line in the user's own config keeps its choices and its order; nothing
/// when the list has none of them, or nothing else (the user chose exactly
/// those — ssh's own error is the honest answer). Not learned: they are
/// taken out of ssh's default list, which does replace a `MACs` line the
/// config may have.
fn mac_option(effective: Option<&str>) -> Option<String> {
    let Some(list) = effective else {
        return Some(format!("MACs=-{}", WINDOWS_BROKEN_MACS.join(",")));
    };
    let all: Vec<&str> = list
        .split(',')
        .map(str::trim)
        .filter(|mac| !mac.is_empty())
        .collect();
    let kept: Vec<&str> = all
        .iter()
        .copied()
        .filter(|mac| !WINDOWS_BROKEN_MACS.contains(mac))
        .collect();
    (kept.len() != all.len() && !kept.is_empty()).then(|| format!("MACs={}", kept.join(",")))
}

/// [`mac_option`] as `-o` arguments for `host`, on Windows; nothing anywhere
/// else. Every ssh and scp this crate starts carries it, the node leg
/// included (that leg has no config stanza of its own to learn, so it goes
/// by the alias's).
fn mac_opts(host: &str) -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let learned = HOST_MACS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(host)
        .cloned();
    match mac_option(learned.as_deref()) {
        Some(option) => vec!["-o".into(), option],
        None => Vec::new(),
    }
}

/// Per alias: the effective `MACs` list (from `ssh -G`), learned with
/// [`HOST_KEY_STRICT`].
static HOST_MACS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

/// Per alias: the `IdentityAgent` its ssh config sets (from `ssh -G`),
/// learned with [`HOST_KEY_STRICT`]; absent when it sets none. Read only on
/// Windows, to explain a refused public-key sign-in ([`key_agent`]).
static HOST_IDENTITY_AGENT: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, String>>,
> = std::sync::LazyLock::new(Default::default);

/// Per alias: whether the user's effective `StrictHostKeyChecking` (from
/// `ssh -G`) is stricter than trust-on-first-use. Absent = not learned yet.
static HOST_KEY_STRICT: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, bool>>,
> = std::sync::LazyLock::new(Default::default);

/// Learn `host`'s effective ssh settings this crate defers to — whether its
/// `StrictHostKeyChecking` is `yes`, and its `MACs` list (see
/// [`mac_option`]) — once per alias per process. `ssh -G`
/// only resolves the config locally (no connection, no prompt). A failure is
/// not cached: the next connect asks again, and until then the TOFU default
/// applies. Every public entry point that dials calls this first; it also
/// reads the saved transports (`hosts.json`) off the async workers, once.
pub async fn learn_ssh_config(host: &str) {
    transport::warm_saved_kinds().await;
    if HOST_KEY_STRICT
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .contains_key(host)
    {
        return;
    }
    let mut cmd = transport_command("ssh");
    cmd.env(ASKPASS_ALIAS_ENV, host).arg("-G").arg(host);
    let (stricter, macs, agent) = match output_bounded(&mut cmd, 15, "ssh -G").await {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            (
                stricter_than_tofu(ssh_g_value(&stdout, "stricthostkeychecking")),
                ssh_g_value(&stdout, "macs").map(str::to_string),
                ssh_g_value(&stdout, "identityagent").map(str::to_string),
            )
        }
        _ => return,
    };
    if let Some(agent) = agent {
        HOST_IDENTITY_AGENT
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(host.to_string(), agent);
    }
    if let Some(macs) = macs {
        HOST_MACS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(host.to_string(), macs);
    }
    if stricter {
        tracing::info!("{host}: StrictHostKeyChecking is on in your ssh config; chimaera won't add new host keys for it");
    }
    HOST_KEY_STRICT
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(host.to_string(), stricter);
}

/// One key's value in `ssh -G` output (`key value` lines, keys lowercase).
fn ssh_g_value<'a>(stdout: &'a str, key: &str) -> Option<&'a str> {
    stdout.lines().find_map(|l| {
        let (k, v) = l.trim().split_once(' ')?;
        (k == key).then(|| v.trim())
    })
}

/// Whether an effective `StrictHostKeyChecking` refuses unknown keys. `ask`
/// (the default — no tty to ask on, so TOFU stands in), `accept-new`, and the
/// weaker `no`/`off` all keep the TOFU option, which is at least as strict.
fn stricter_than_tofu(value: Option<&str>) -> bool {
    matches!(value, Some("yes" | "true"))
}

/// An `ssh` command pre-loaded with the shared options, no host yet: the
/// destination comes after whatever flags the caller adds (`-N -L …`,
/// `-tt`). Follows `host`'s current [`Route`]. Remote commands, copies and
/// forwards don't build one themselves — they go through [`transport`],
/// which picks between an ssh like this and a relay stream.
fn ssh_base(host: &str) -> Command {
    ssh_base_via(host, &route_of(host))
}

/// [`ssh_base`] along an explicit route (a tunnel tearing down the forward it
/// registered, a wedge check of one particular master).
fn ssh_base_via(host: &str, route: &Route) -> Command {
    let mut c = transport_command("ssh");
    c.env(ASKPASS_ALIAS_ENV, host);
    c.args(route_opts(host, route));
    c.args(ssh_opts(host));
    c
}

/// The argv of an interactive `ssh` to `host` (the user's terminal on a
/// cluster's login node): the shared options along the host's current
/// route, a forced tty, the host. Over chimaera's own ControlMaster when the
/// host's transport has one, so no password prompt while the master is up;
/// otherwise (Direct, or a relay whose host predates terminals, and always on
/// Windows) a login of its own, with ssh's prompts in the terminal.
pub fn interactive_ssh_argv(host: &str) -> Vec<String> {
    let mut argv = vec!["ssh".to_string()];
    argv.extend(route_opts(host, &route_of(host)));
    argv.extend(ssh_opts(host));
    argv.push("-t".into());
    argv.push(host.to_string());
    argv
}

/// An `scp` command pre-loaded with the shared options, so a binary copy
/// reuses the connection the probe already authenticated instead of prompting
/// again.
fn scp_cmd(host: &str) -> Command {
    let mut c = transport_command("scp");
    c.env(ASKPASS_ALIAS_ENV, host);
    c.args(route_opts(host, &route_of(host)));
    c.args(ssh_opts(host));
    c
}

// --- Round-robin login nodes --------------------------------------------------
//
// An HPC alias often names a POOL of login nodes (one DNS name, rotated per
// lookup), and every login node mounts the same `$HOME`. The daemon runs on
// ONE of them: its manifest on the shared home is visible from every node, but
// its pid and loopback port mean something only on the node that wrote it. A
// ControlMaster keeps every command on the node it landed on — until a new
// master dials (after sleep, a `ControlPersist` expiry, an app relaunch) and
// lands on another node, where `kill -0 <pid>` answers for an unrelated process
// table. So the probe reports which node it ran on, a manifest written
// elsewhere is never judged from the wrong node, and every later ssh call for
// the alias is routed to the daemon's node.

/// Which node an ssh/scp call for a host alias lands on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Route {
    /// Wherever the alias's own ssh config sends a new connection.
    #[default]
    Alias,
    /// One named node, dialed with the alias's own config and only its
    /// `HostName` replaced: user, keys, ProxyJump and 2FA carry over, and the
    /// node gets its own ControlMaster (`%C` hashes the host name). One
    /// authentication, no dependency on another connection — but the name is
    /// resolved and dialed from THIS machine.
    Node(String),
    /// One named node reached through the alias's own ControlMaster (a `-W`
    /// first leg): the name is resolved and dialed from inside the cluster,
    /// for names this machine can't resolve or login nodes it can't reach.
    NodeViaAlias(String),
}

impl Route {
    /// The node this route pins, if any.
    pub fn node(&self) -> Option<&str> {
        match self {
            Route::Alias => None,
            Route::Node(node) | Route::NodeViaAlias(node) => Some(node),
        }
    }
}

/// The learned route per alias, process-wide: a connect records where the
/// daemon lives and every later call for that alias — the tunnel, stops,
/// session counts, compute tunnels, wedge checks — follows it, the way they
/// all share one ControlMaster. Absent = [`Route::Alias`].
static ROUTES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Route>>> =
    std::sync::LazyLock::new(Default::default);

/// The route every ssh/scp call for `host` currently takes.
pub fn route_of(host: &str) -> Route {
    ROUTES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(host)
        .cloned()
        .unwrap_or_default()
}

fn set_route(host: &str, route: Route) {
    let mut routes = ROUTES.lock().unwrap_or_else(|p| p.into_inner());
    match route {
        Route::Alias => routes.remove(host),
        route => routes.insert(host.to_string(), route),
    };
}

/// The `-o` options that send a call for `host` along `route`. Placed before
/// [`ssh_opts`] and the destination: OpenSSH keeps the first value it sees,
/// so these override the alias's own `HostName` (and, for the via-alias
/// route, its `ProxyJump`/`ProxyCommand`) from `~/.ssh/config`.
fn route_opts(host: &str, route: &Route) -> Vec<String> {
    match route {
        Route::Alias => Vec::new(),
        Route::Node(node) => vec!["-o".into(), format!("HostName={node}")],
        Route::NodeViaAlias(node) => vec![
            "-o".into(),
            format!("HostName={node}"),
            "-o".into(),
            format!("ProxyCommand={}", master_proxy_command(host, None)),
        ],
    }
}

/// Whether a node name from a manifest is safe to put in ssh's argv and in a
/// `ProxyCommand` (whose `%h` a local shell expands): letters, digits, `-`,
/// `_`, `.`, no leading `-`/`.`. The manifest is data on a remote disk, never
/// trusted syntax.
fn valid_node_name(node: &str) -> bool {
    !node.is_empty()
        && node.len() <= 253
        && !node.starts_with(['-', '.'])
        && node
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The routes to try, in order, for reaching `node`. The direct dial goes
/// first — one prompt, no second connection to keep up — but only when THIS
/// machine resolves the name to an address the cluster resolves it to
/// (`cluster` from the landed node, `local` here). Otherwise the name may
/// reach an unrelated host through this machine's search domains, which the
/// trust-on-first-use host-key policy would accept and the password prompt
/// would then be answered to; such a name only ever travels inside the
/// cluster.
fn routes_to(node: &str, cluster: &[std::net::IpAddr], local: &[std::net::IpAddr]) -> Vec<Route> {
    let via = Route::NodeViaAlias(node.to_string());
    if cluster.iter().any(|addr| local.contains(addr)) {
        vec![Route::Node(node.to_string()), via]
    } else {
        vec![via]
    }
}

/// Where THIS machine resolves `node` (its sshd port), bounded so a slow
/// resolver can't stall a connect. Empty on failure — the direct rung is then
/// skipped, never guessed.
async fn local_addrs(node: &str) -> Vec<std::net::IpAddr> {
    let lookup = tokio::net::lookup_host((node, 22));
    match tokio::time::timeout(Duration::from_secs(5), lookup).await {
        Ok(Ok(addrs)) => addrs.map(|addr| addr.ip()).collect(),
        _ => Vec::new(),
    }
}

/// Where the connect flow currently is; consumers surface these however
/// fits (tracing lines in the CLI, progress events in the shell).
#[derive(Clone, Debug)]
pub enum Phase {
    /// Probing the host for a running daemon.
    Probing,
    /// The daemon runs on another node of the alias's login-node pool than
    /// the one this connection landed on; reaching `node` (which may ask the
    /// user to authenticate to it).
    Routing { node: String },
    /// Replacing an outdated remote daemon (graceful stop, then redeploy).
    Updating,
    /// Fetching the matching daemon binary from the GitHub release this build
    /// came from (the end-user path: no repo, no `just dist` stash).
    Downloading { target: String },
    /// Copying a chimaera binary to the host.
    Installing { binary: PathBuf },
    /// Starting the daemon on the host.
    Starting,
    /// Waiting for the local port-forward to come up.
    Tunneling { local_port: u16 },
}

/// Options for [`connect`].
#[derive(Default)]
pub struct ConnectOpts {
    /// Local port for the tunnel (defaults to the remote port if free).
    pub local_port: Option<u16>,
    /// Explicit binary to install on the host if chimaera is missing;
    /// otherwise `~/.chimaera/dist/` is searched for a matching build.
    pub binary: Option<PathBuf>,
    /// Reinstall the executable, even at the same build. A direct-host daemon
    /// restarts gracefully (SIGTERM); its live sessions end. Cluster job mode
    /// only stages the executable for future jobs, without starting a daemon.
    pub update_daemon: bool,
    /// The user allowed a daemon on this cluster's login node (the warned
    /// per-host override). Without it, a host whose login shell reaches a
    /// batch scheduler never gets a daemon: connect answers [`ClusterHost`].
    pub login_serve: bool,
    /// The user said this host is not a cluster (Slurm's tools on a
    /// workstation's PATH): it connects like any host, and a daemon started
    /// here doesn't tell its agents they are on a shared login node.
    pub not_cluster: bool,
}

/// `connect` found a cluster: a host whose login shell reaches a batch
/// scheduler. Nothing was started, updated or tunnelled — chimaera runs on
/// such a host only inside jobs (see [`cluster`]), unless the user allowed
/// the login node ([`ConnectOpts::login_serve`]). Callers downcast for it
/// like [`TunnelPhaseError`].
#[derive(Clone, Debug)]
pub struct ClusterHost {
    pub host: String,
    pub scheduler: Scheduler,
    /// A daemon a previous connect left on the login node, if the probe saw
    /// its manifest — so the UI can offer to shut it down.
    pub login_daemon: Option<LoginDaemon>,
}

/// A chimaera daemon registered on a cluster's login node.
#[derive(Clone, Debug)]
pub struct LoginDaemon {
    /// The login node it registered on.
    pub node: String,
    pub pid: u32,
    /// `Some` when judged on its own node; `None` when it registered on
    /// another node of the alias's pool (its pid means nothing from here).
    pub alive: Option<bool>,
}

impl std::fmt::Display for ClusterHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} is a {} cluster: chimaera doesn't run on its login nodes — start a workspace as a job instead",
            self.host,
            self.scheduler.tag()
        )
    }
}

impl std::error::Error for ClusterHost {}

/// Which per-user state root on the HOST a connect targets. Every remote
/// side effect — the manifest probed, the binary installed, the daemon
/// started (and that daemon's own state, via `CHIMAERA_HOME`), the
/// reuse/update decision — derives from this one value, so the two roots are
/// fully disjoint: a dev daemon runs NEXT TO the real one and a dev connect
/// can never stop, replace, or even read the real daemon.
///
/// `Real` is the shared `~/.chimaera`, where the home IS the data dir
/// (manifest at `~/.chimaera/manifest.json`). `Dev` runs the daemon under
/// `CHIMAERA_HOME=~/.chimaera-dev`, which relocates its data dir to
/// `<home>/data` — hence the asymmetric manifest/log paths. The dev home
/// stays short and `$HOME`-anchored deliberately: the remote daemon's own
/// runtime dir (`<home>/run`) is bound by the same ~104-byte `sun_path`
/// limit as our local sockets (see [`control_dir`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RemoteHome {
    /// The end-user daemon at `~/.chimaera` (release binaries).
    #[default]
    Real,
    /// The isolated dev daemon at `~/.chimaera-dev` (locally built binaries).
    Dev,
}

impl RemoteHome {
    /// Which home THIS build targets — the build's property, never a
    /// per-host or per-connect choice: a dev build (the unstamped `0.0.1`
    /// sentinel) always talks to `~/.chimaera-dev` on both ends, a release
    /// always to `~/.chimaera`. No toggle exists, so a dev tunnel can never
    /// heal into the real daemon (or vice versa) across reconnects.
    pub fn current() -> Self {
        if chimaera_core::is_dev_build() {
            RemoteHome::Dev
        } else {
            RemoteHome::Real
        }
    }

    /// The state root as a `$HOME`-anchored fragment for remote shell
    /// commands (expanded by the remote shell, never locally).
    fn dir(self) -> &'static str {
        match self {
            RemoteHome::Real => "$HOME/.chimaera",
            RemoteHome::Dev => "$HOME/.chimaera-dev",
        }
    }

    /// The daemon's manifest path. Real: the home is the data dir. Dev:
    /// `CHIMAERA_HOME` relocates data one level down, to `<home>/data`.
    fn manifest_path(self) -> String {
        match self {
            RemoteHome::Real => format!("{}/manifest.json", self.dir()),
            RemoteHome::Dev => format!("{}/data/manifest.json", self.dir()),
        }
    }

    /// The directory the started daemon's stdout/stderr log lives in (same
    /// data-dir split as [`Self::manifest_path`]).
    fn log_dir(self) -> String {
        match self {
            RemoteHome::Real => format!("{}/logs", self.dir()),
            RemoteHome::Dev => format!("{}/data/logs", self.dir()),
        }
    }

    fn log_path(self) -> String {
        format!("{}/serve.log", self.log_dir())
    }

    fn bin_dir(self) -> String {
        format!("{}/bin", self.dir())
    }

    pub(crate) fn bin_path(self) -> String {
        format!("{}/chimaera", self.bin_dir())
    }

    /// The staged-upload scp destination, relative to the remote `$HOME`
    /// (scp has no remote shell to expand `$HOME` in).
    fn scp_staged_bin(self) -> &'static str {
        match self {
            RemoteHome::Real => ".chimaera/bin/chimaera.new",
            RemoteHome::Dev => ".chimaera-dev/bin/chimaera.new",
        }
    }

    /// The env assignment that scopes the started daemon (and all the state
    /// it writes) to this home — empty for the real home. An ENV PREFIX, not
    /// a flag: `chimaera serve` is a load-bearing CLI string and must stay
    /// exactly that.
    fn serve_env(self) -> &'static str {
        match self {
            RemoteHome::Real => "",
            RemoteHome::Dev => "CHIMAERA_HOME=$HOME/.chimaera-dev ",
        }
    }
}

/// What [`connect`] should do about a daemon already running on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Same build (and no force): attach to it as-is.
    Reuse,
    /// Replace it: graceful stop, redeploy, restart. Chosen when the builds
    /// differ and it is provably safe (zero live sessions), or when forced.
    Update,
    /// Builds differ but sessions could die (live count > 0 or unknown):
    /// attach to the old daemon and surface the mismatch to the caller.
    ConnectOutdated,
}

/// Pure policy for daemon reuse vs replacement, shared by the remote
/// connect flow and the app's local-daemon startup. `sessions` `None`
/// means the count could not be determined — treated as busy, never as
/// empty. `force` replaces the daemon regardless of build or session count
/// (the explicit `--update-daemon` / host-row affordance).
pub fn update_decision(
    local_build: &str,
    remote_build: Option<&str>,
    sessions: Option<usize>,
    force: bool,
) -> Decision {
    if chimaera_core::builds_match(local_build, remote_build) && !force {
        return Decision::Reuse;
    }
    if force || sessions == Some(0) {
        return Decision::Update;
    }
    Decision::ConnectOutdated
}

/// A failure in the local-forward phase of [`connect`] (port bind / forward
/// setup), as opposed to auth, probe, or install failures. Distinguished so
/// callers retry ONLY these on a fresh local port — blindly re-running the
/// whole connect on an auth failure re-prompts the user's 2FA.
#[derive(Debug)]
pub struct TunnelPhaseError(pub String);

impl std::fmt::Display for TunnelPhaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TunnelPhaseError {}

/// A live port-forward to a remote daemon. Dropping it kills the ssh child
/// (but a ControlMaster-held forward survives — call [`Tunnel::close`] to
/// cancel it explicitly).
pub struct Tunnel {
    pub host: String,
    pub local_port: u16,
    pub manifest: Manifest,
    /// The forward was registered with an ssh ControlMaster and our child
    /// exited 0; the master holds the port, not `child`.
    pub mux_delegated: bool,
    /// The daemon at the far end is an older build than ours, left running
    /// because live sessions (or an unknown count) made replacing it unsafe.
    /// Callers surface this with their explicit update affordance.
    pub outdated: bool,
    /// The connected daemon's build id (`None` = predates build ids).
    pub remote_build: Option<String>,
    /// Live sessions counted on the remote daemon when the update decision
    /// was made; `None` when unneeded (builds matched) or undeterminable.
    pub live_sessions: Option<usize>,
    /// How the forward reaches the daemon's node: [`Route::Alias`] unless the
    /// alias is a login-node pool and the daemon runs on a node other than
    /// the one a new connection lands on.
    pub route: Route,
    child: transport::ForwardChild,
}

impl Tunnel {
    /// The UI url for this tunnel. The host alias rides along so the UI can
    /// label the window with the name the user actually calls this machine.
    pub fn url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/#token={}&host={}",
            self.local_port, self.manifest.token, self.host
        )
    }

    /// Wait for the forward to end (never returns for a healthy direct
    /// forward or a relay one; returns quickly when delegated to a
    /// ControlMaster).
    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.child.wait().await
    }

    /// Kill the tunnel child and cancel any master-held forward so local
    /// ports don't leak past the session that opened them. Only the forward
    /// is cancelled — the ControlMaster stays (ControlPersist), so reconnects
    /// and other windows on this host keep their authenticated connection.
    pub async fn close(mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
        cancel_master_forward(
            &self.host,
            &self.route,
            &format!("{}:127.0.0.1:{}", self.local_port, self.manifest.port),
        )
        .await;
    }
}

/// Best-effort `ssh -O cancel` of a `-L` forward the host's ControlMaster
/// holds. A forward registered by a mux client belongs to the MASTER, not
/// the client — killing (or outliving) the client leaves the local listener
/// bound until the master expires, so every path that abandons such a
/// forward must cancel it by the exact spec it was opened with, on the
/// master (the `route`) it was registered with.
async fn cancel_master_forward(host: &str, route: &Route, spec: &str) {
    if !multiplexing(host) {
        // No master holds the forward: it dies with its own ssh child, or
        // with the listener the relay transport keeps in this process.
        return;
    }
    if bounded_mux_ssh(host, route, &["-O", "cancel", "-L", spec], &[], 10)
        .await
        .is_none()
    {
        tracing::warn!("ssh -O cancel -L {spec} to {host} did not finish within 10s");
    }
}

/// Detect and `-O exit` a ControlMaster to `host` whose TCP link is dead:
/// after laptop sleep the master PROCESS usually survives its connection,
/// and until `ServerAliveInterval × CountMax` (~45 s) expires every mux
/// client — the reconnect's probe included — queues on it. Returns whether
/// a master was terminated.
///
/// `-O check` / `-O exit` are answered by the master's own local event loop
/// (no packet crosses the network), so they are safe on a dead link; only
/// the `host true` session open traverses it, which is what makes it the
/// test — and the only step that may declare a wedge: an unanswered check
/// is "could not tell", not a verdict. The 15 s bound is one
/// `ServerAliveInterval` and deliberately not tighter: a merely LOADED
/// login node (an NFS-backed module init under sshd; load 20 on 64 cores
/// seen live) takes seconds to run `true`, and that same load is what
/// confirms a tunnel down — a false positive here kills a healthy master,
/// forcing the Duo re-auth the master exists to avoid and dropping that
/// alias's compute forwards.
/// `session_bound_secs` is how long the session-open test may take before
/// the master is declared wedged: 15 s when the health monitor already
/// confirmed the tunnel down (that same node load produced the misses), but
/// longer when there is no verdict at all — a launch-time restore or a click
/// on a host whose warm master merely sits on a loaded node must not lose
/// its master (and its Duo session) to a slow `true`.
///
/// A host routed to its daemon's node ([`Route`]) has two masters — the
/// node's, and the alias's own (the via-alias route's first leg, or the one
/// the connect first landed through) — and both are checked, the node's first
/// so its `-W` leg is gone before the master it rides.
pub async fn clear_wedged_master(host: &str, session_bound_secs: u64) -> bool {
    // It may be this process's first call for the host (a launch-time
    // restore), and it asks the host's transport before anything dials.
    transport::warm_saved_kinds().await;
    let route = route_of(host);
    let mut cleared = clear_wedged_master_via(host, &route, session_bound_secs).await;
    if route != Route::Alias {
        cleared |= clear_wedged_master_via(host, &Route::Alias, session_bound_secs).await;
    }
    cleared
}

async fn clear_wedged_master_via(host: &str, route: &Route, session_bound_secs: u64) -> bool {
    match transport::transport_kind(host) {
        TransportKind::ControlMaster => {}
        // The relay's own check: one ping under the same bound.
        TransportKind::Relay => {
            return transport::clear_wedged_relay(host, route, session_bound_secs).await
        }
        // One login per call: nothing outlives a call to be wedged.
        TransportKind::Direct => return false,
    }
    match bounded_mux_ssh(host, route, &["-O", "check"], &[], 10).await {
        // No master (or ssh cannot even run): nothing to clear.
        Some(false) => return false,
        Some(true) => {}
        None => {
            tracing::warn!(
                "could not tell whether the ControlMaster to {host} is wedged: `-O check` did \
                 not answer within 10s; leaving it alone"
            );
            return false;
        }
    }
    // A master that answers `-O check` but cannot open a session is broken
    // either way — a stall (dead link) or a fast failure ("read from master
    // failed" from one mid-teardown) — and the flight would otherwise dial
    // it under 240 s bounds.
    if bounded_mux_ssh(host, route, &[], &["true"], session_bound_secs).await == Some(true) {
        return false;
    }
    match bounded_mux_ssh(host, route, &["-O", "exit"], &[], 5).await {
        Some(_) => tracing::info!(
            "ControlMaster to {host} was wedged after a link loss; terminated so the reconnect dials fresh"
        ),
        None => tracing::warn!(
            "ControlMaster to {host} was wedged after a link loss and did not answer `-O exit` \
             within 5s; the reconnect may have to wait for ssh's own keepalive timeout"
        ),
    }
    true
}

/// A non-interactive ssh at `host`'s ControlMaster along `route`: `BatchMode`
/// (no prompt, ever) and a tight `ConnectTimeout` placed BEFORE [`ssh_opts`] —
/// OpenSSH takes the first value it sees for most options, so one appended
/// after the shared set would look effective and be silently ignored. Every
/// mux control request and teardown probe starts here.
fn mux_prologue(host: &str, route: &Route) -> Command {
    let mut command = transport_command("ssh");
    command
        .env(ASKPASS_ALIAS_ENV, host)
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5"])
        .args(route_opts(host, route))
        .args(ssh_opts(host));
    command
}

/// `ssh <prologue> <opts> host <remote>` under a hard wall-clock bound:
/// `Some(exit-success)` when it finished, `None` when it was still running
/// at the deadline (then killed). A spawn failure counts as `Some(false)`.
async fn bounded_mux_ssh(
    host: &str,
    route: &Route,
    opts: &[&str],
    remote: &[&str],
    secs: u64,
) -> Option<bool> {
    let label = format!("ssh {} {host} {}", opts.join(" "), remote.join(" "));
    let what = label.trim();
    let mut command = mux_prologue(host, route);
    command
        .args(opts)
        .arg(host)
        .args(remote)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracing::debug!("could not spawn {what}: {err}");
            return Some(false);
        }
    };
    // The outer deadline decides "stalled" and drops the child (killed via
    // kill_on_drop); the inner bound only guards the pipe reads.
    match tokio::time::timeout(
        Duration::from_secs(secs),
        collect_child_bounded(child, secs + 5, what),
    )
    .await
    {
        Ok(Ok(output)) => Some(output.status.success()),
        Ok(Err(_)) => Some(false),
        Err(_) => None,
    }
}

/// Whether an HTTP server answers on `127.0.0.1:port` within 2s. A bare TCP
/// connect is NOT a liveness probe here: after laptop sleep an ssh forward's
/// local listener keeps accepting while the connection behind it is dead, so
/// only a served response proves the daemon end-to-end. Any HTTP status
/// counts — even a 401 had to come from the daemon.
pub async fn http_alive(port: u16) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let attempt = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .ok()?;
        stream
            .write_all(
                format!(
                    "GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .ok()?;
        let mut buf = Vec::with_capacity(16);
        while buf.len() < 5 {
            let mut chunk = [0u8; 16];
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        buf.starts_with(b"HTTP/").then_some(())
    };
    tokio::time::timeout(Duration::from_secs(2), attempt)
        .await
        .ok()
        .flatten()
        .is_some()
}

/// [`http_alive`] with identity: a bearer-authed request must come back 200.
/// Liveness alone is not enough on a multi-hop tunnel — a relay port on a
/// shared login node can be squatted by a stale relay or a foreign process,
/// and "something answered HTTP" would bless the wrong endpoint (found live:
/// a health probe passed through a previous connect's leaked relay while the
/// new tunnel's own forward was already dying). Only the intended daemon
/// holding this endpoint's token can answer 200.
pub async fn http_alive_authed(port: u16, token: &str) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let attempt = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .ok()?;
        stream
            .write_all(
                format!(
                    "GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
                     Authorization: Bearer {token}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .ok()?;
        let mut buf = Vec::with_capacity(16);
        while buf.len() < 12 {
            let mut chunk = [0u8; 16];
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        // "HTTP/1.1 200" — status position is fixed by the HTTP/1.x grammar.
        (buf.starts_with(b"HTTP/") && buf.get(9..12) == Some(b"200")).then_some(())
    };
    tokio::time::timeout(Duration::from_secs(2), attempt)
        .await
        .ok()
        .flatten()
        .is_some()
}

/// The side-effecting host operations the [`connect`] decision phase drives,
/// behind a trait so [`resolve_daemon`]'s policy is unit-testable with a fake
/// (this crate can't be live-verified — no remote host in CI). The production
/// impl ([`SshOps`]) delegates each method VERBATIM to the free function of the
/// same name, so the seam can never drift from real behavior. The three
/// binary/deploy methods take `progress` as `&impl Fn(Phase)` (NOT `&dyn`): a
/// bare `dyn Fn` erases the closure's auto-traits, which would make the whole
/// `connect` future `!Send` and break the Tauri app's `spawn` of it — keeping
/// the concrete closure type lets `Send` flow through exactly as it did before
/// this seam existed.
///
/// Every op runs along `host`'s current [`Route`]; [`locate`] is the only
/// place that changes it.
trait RemoteOps {
    fn home(&self) -> RemoteHome;
    async fn matches_dev_binary(&self, host: &str, pid: u32, binary: Option<&Path>) -> bool;
    fn route(&self, host: &str) -> Route;
    fn set_route(&self, host: &str, route: Route);
    /// Where THIS machine resolves `node` (see [`routes_to`]).
    async fn local_addrs(&self, node: &str) -> Vec<std::net::IpAddr>;
    /// One probe exec. `detect` adds the scheduler check (the login shell's
    /// PATH walk) — the decision phase's first probe only.
    async fn remote_probe(&self, host: &str, detect: bool) -> anyhow::Result<ProbeRun>;
    /// The scheduler the last detecting probe found on `host`.
    fn scheduler(&self, host: &str) -> Scheduler;
    async fn remote_sessions_count(
        &self,
        host: &str,
        manifest: &Manifest,
    ) -> anyhow::Result<Option<usize>>;
    async fn resolve_local_binary(
        &self,
        host: &str,
        binary: Option<&Path>,
        progress: &impl Fn(Phase),
    ) -> anyhow::Result<PathBuf>;
    /// Whether the host's installed binary is already `path`. Anything it
    /// cannot tell reads as `false`: the caller uploads.
    async fn installed_binary_matches(&self, host: &str, path: &Path) -> bool;
    async fn deploy_binary(
        &self,
        host: &str,
        path: &Path,
        progress: &impl Fn(Phase),
    ) -> anyhow::Result<()>;
    async fn start_remote(&self, host: &str) -> anyhow::Result<Manifest>;
    /// Stop the daemon `pid` and start a new one, emitting
    /// [`Phase::Starting`] between the two. Once the stop is under way the
    /// pair finishes even if the caller drops this future.
    async fn restart_remote(
        &self,
        host: &str,
        pid: u32,
        progress: &impl Fn(Phase),
    ) -> anyhow::Result<Manifest>;
    async fn ensure_remote_binary(
        &self,
        host: &str,
        binary: Option<&Path>,
        progress: &impl Fn(Phase),
    ) -> anyhow::Result<()>;
}

/// The production [`RemoteOps`]: every method is a one-line delegation to the
/// existing free function. The whole decision phase is scoped to one home.
struct SshOps {
    home: RemoteHome,
    /// The host isn't a cluster, by the user's word (`ConnectOpts::not_cluster`).
    not_cluster: bool,
}

impl RemoteOps for SshOps {
    fn home(&self) -> RemoteHome {
        self.home
    }
    async fn matches_dev_binary(&self, host: &str, pid: u32, binary: Option<&Path>) -> bool {
        matches_dev_binary(host, pid, binary).await.unwrap_or(false)
    }
    fn route(&self, host: &str) -> Route {
        route_of(host)
    }
    fn set_route(&self, host: &str, route: Route) {
        set_route(host, route)
    }
    async fn local_addrs(&self, node: &str) -> Vec<std::net::IpAddr> {
        local_addrs(node).await
    }
    async fn remote_probe(&self, host: &str, detect: bool) -> anyhow::Result<ProbeRun> {
        probe_run(host, self.home, detect).await
    }
    fn scheduler(&self, host: &str) -> Scheduler {
        scheduler_of(host).map(|s| s.kind).unwrap_or_default()
    }
    async fn remote_sessions_count(
        &self,
        host: &str,
        manifest: &Manifest,
    ) -> anyhow::Result<Option<usize>> {
        remote_sessions_count(host, manifest).await
    }
    async fn resolve_local_binary(
        &self,
        host: &str,
        binary: Option<&Path>,
        progress: &impl Fn(Phase),
    ) -> anyhow::Result<PathBuf> {
        resolve_local_binary(host, binary, self.home, &progress).await
    }
    async fn installed_binary_matches(&self, host: &str, path: &Path) -> bool {
        match cluster::installed_binary_matches(host, self.home, path).await {
            Ok(matches) => matches,
            Err(e) => {
                tracing::debug!("could not compare the binary on {host}: {e:#}");
                false
            }
        }
    }
    async fn deploy_binary(
        &self,
        host: &str,
        path: &Path,
        progress: &impl Fn(Phase),
    ) -> anyhow::Result<()> {
        deploy_binary(host, path, self.home, &progress).await
    }
    async fn start_remote(&self, host: &str) -> anyhow::Result<Manifest> {
        start_remote(host, self.home, self.not_cluster).await
    }
    async fn restart_remote(
        &self,
        host: &str,
        pid: u32,
        progress: &impl Fn(Phase),
    ) -> anyhow::Result<Manifest> {
        let (home, not_cluster) = (self.home, self.not_cluster);
        let (stop_host, start_host) = (host.to_string(), host.to_string());
        restart_detached(
            host,
            async move { stop_remote(&stop_host, pid).await },
            async move { start_remote(&start_host, home, not_cluster).await },
            progress,
        )
        .await
    }
    async fn ensure_remote_binary(
        &self,
        host: &str,
        binary: Option<&Path>,
        progress: &impl Fn(Phase),
    ) -> anyhow::Result<()> {
        ensure_remote_binary(host, binary, self.home, &progress).await
    }
}

/// Run `stop`, then `start` only if the stop succeeded, on a task of their
/// own. A caller that is dropped (a cancelled connect, a background update
/// the user disconnected) must not end the pair between the SIGTERM and the
/// start: the host would be left with no daemon. Only waiting for the result
/// is cancellable; the task runs on either way.
async fn restart_detached(
    host: &str,
    stop: impl std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
    start: impl std::future::Future<Output = anyhow::Result<Manifest>> + Send + 'static,
    progress: &impl Fn(Phase),
) -> anyhow::Result<Manifest> {
    let (stopped, on_stop) = tokio::sync::oneshot::channel();
    let pair = tokio::spawn(async move {
        stop.await?;
        let _ = stopped.send(());
        start.await
    });
    if on_stop.await.is_ok() {
        progress(Phase::Starting);
    }
    pair.await.unwrap_or_else(|e| {
        Err(anyhow::anyhow!(
            "restarting the daemon on {host} failed: {e}"
        ))
    })
}

/// Find `host`'s daemon and leave `host`'s route pointing at the node it runs
/// on — or at the node a fresh start belongs on. `Ok(None)` = nothing to
/// attach to (no manifest, or its node provably gone); `Ok(Some((manifest,
/// alive)))` carries a verdict taken ON the manifest's node, so `alive ==
/// false` means provably dead there. A manifest another node wrote whose node
/// can't be reached is an error — never "dead": starting a second daemon over
/// the same shared state would resume every session next to the running one.
async fn locate(
    ops: &impl RemoteOps,
    host: &str,
    progress: &impl Fn(Phase),
    first: Option<ProbeRun>,
) -> anyhow::Result<Option<(Manifest, bool)>> {
    // `first`: a probe the caller already ran along the current route — it
    // stands in for whichever probe below comes first, so the decision phase
    // pays one exec, not two.
    let mut first = first;
    // A route an earlier connect learned goes first: it lands straight on the
    // daemon's node (one dial, one prompt) instead of wherever the pool sends
    // a new master. Anything but a verdict from that node starts over.
    let learned = ops.route(host);
    if learned != Route::Alias {
        let run = match first.take() {
            Some(run) => Ok(run),
            None => ops.remote_probe(host, false).await,
        };
        let why = match run {
            // Stopped since (a graceful stop removes the manifest): a fresh
            // start there keeps the alias on the node it was routed to.
            Ok(ProbeRun::Ran(None)) => return Ok(None),
            Ok(ProbeRun::Ran(Some(p))) if p.here() => return Ok(Some((p.manifest, p.alive))),
            Ok(ProbeRun::Ran(Some(p))) => format!("registered on {} now", p.manifest.hostname),
            // Probing afresh would dial the alias and prompt a second time.
            Ok(ProbeRun::Failed(f)) if f.cancelled() => bail!("{ASKPASS_CANCELLED}"),
            Ok(ProbeRun::Failed(f)) => match f.fatal(host) {
                Some(why) => bail!(why),
                None => f.to_string(),
            },
            Err(e) => format!("{e:#}"),
        };
        tracing::info!(
            "{host}: no verdict from {} ({why}); probing afresh",
            learned.node().unwrap_or_default()
        );
        ops.set_route(host, Route::Alias);
    }

    let run = match first.take() {
        Some(run) => run,
        None => ops.remote_probe(host, false).await?,
    };
    let landed = match run {
        // The user said no: stop here. The start path below runs more ssh
        // execs, each of which would ask again.
        ProbeRun::Failed(f) if f.cancelled() => bail!("{ASKPASS_CANCELLED}"),
        // Unreachable is not "nothing running": a fresh start would land
        // next to a daemon this exec merely failed to see.
        ProbeRun::Failed(f) => match f.fatal(host) {
            Some(why) => bail!(why),
            None => bail!("could not reach {host}: {f}"),
        },
        ProbeRun::Ran(None) => return Ok(None),
        ProbeRun::Ran(Some(p)) if p.here() => return Ok(Some((p.manifest, p.alive))),
        ProbeRun::Ran(Some(p)) => p,
    };
    let node = landed.manifest.hostname.clone();
    if landed.manifest_node_resolves == Some(false) {
        tracing::warn!(
            "{host}: the daemon registered on {node} (pid {}) is gone with its node — the name no \
             longer resolves on {}; starting a fresh daemon there",
            landed.manifest.pid,
            landed.node
        );
        return Ok(None);
    }
    if !valid_node_name(&node) {
        bail!(unreachable_node_error(
            host,
            &landed,
            "its name is not a plain host name"
        ));
    }
    tracing::info!(
        "{host}: this connection landed on {} but the daemon is registered on {node}; routing there",
        landed.node
    );
    progress(Phase::Routing { node: node.clone() });
    let local = ops.local_addrs(&node).await;
    let mut why = String::new();
    for route in routes_to(&node, &landed.manifest_node_addrs, &local) {
        ops.set_route(host, route.clone());
        match ops.remote_probe(host, false).await {
            // The verdict now comes from the node that wrote the manifest.
            Ok(ProbeRun::Ran(Some(p))) if p.here() && same_node(&p.node, &node) => {
                tracing::info!("{host}: reached {node} ({route:?})");
                return Ok(Some((p.manifest, p.alive)));
            }
            // Inside the cluster the name leads back to the node we landed
            // on: a renamed host, whose own verdict is the local one. Only
            // the `-W` route proves that — the user's ssh config can send
            // the direct dial anywhere (a ProxyCommand with a fixed target
            // ignores `HostName`), so a direct dial landing back here says
            // nothing about the name.
            Ok(ProbeRun::Ran(Some(p)))
                if matches!(route, Route::NodeViaAlias(_)) && same_node(&p.node, &landed.node) =>
            {
                ops.set_route(host, Route::Alias);
                return Ok(Some((p.manifest, p.alive)));
            }
            // No manifest over this route: either that node's daemon just
            // stopped (a graceful stop removes it), or the dial reached a
            // machine that doesn't share this home. Only the node we landed
            // on — which just read the manifest — can tell them apart.
            Ok(ProbeRun::Ran(None)) => {
                ops.set_route(host, Route::Alias);
                match ops.remote_probe(host, false).await? {
                    ProbeRun::Ran(None) => return Ok(None),
                    ProbeRun::Failed(f) if f.cancelled() => bail!("{ASKPASS_CANCELLED}"),
                    _ => {
                        why = format!(
                            "dialing {node} reached a machine that doesn't see {host}'s manifest"
                        );
                        break;
                    }
                }
            }
            Ok(ProbeRun::Ran(Some(p))) => {
                why = if same_node(&p.node, &node) {
                    format!(
                        "the manifest changed while connecting (now {})",
                        p.manifest.hostname
                    )
                } else {
                    format!("dialing {node} reached a machine calling itself {}", p.node)
                };
            }
            // The user said no to this node's prompt: say so, not "could not
            // reach" it — and nothing is wrong with the node or its manifest.
            Ok(ProbeRun::Failed(f)) if f.cancelled() => {
                ops.set_route(host, Route::Alias);
                bail!("{ASKPASS_CANCELLED}")
            }
            Ok(ProbeRun::Failed(f)) => {
                let network = f.network_level();
                why = f.to_string();
                // An auth failure must not raise a second prompt along
                // another route.
                if !network {
                    break;
                }
            }
            Err(e) => {
                why = format!("{e:#}");
                break;
            }
        }
    }
    ops.set_route(host, Route::Alias);
    bail!(unreachable_node_error(host, &landed, &why))
}

/// The honest failure for a daemon registered on a node this connect could
/// not reach: what is where, why nothing was started, and the way out.
fn unreachable_node_error(host: &str, landed: &Probe, why: &str) -> String {
    let m = &landed.manifest;
    // ssh ends its own complaint with a period.
    let why = why.trim_end_matches('.');
    format!(
        "{host}'s daemon runs on login node {} (pid {}), but this connection landed on {} and \
         could not reach {}: {why}. Nothing was started: a second daemon would resume the same \
         sessions next to the running one. Reconnect once {} is reachable — or, if that node is \
         gone for good, remove the daemon's manifest.json on {host} and reconnect.",
        m.hostname, m.pid, landed.node, m.hostname, m.hostname
    )
}

/// The DECISION phase of [`connect`]: probe the host's daemon and decide
/// whether to reuse, replace, attach-outdated, or fresh-start it — returning
/// `(manifest, outdated, live_sessions)` for the tunnel-attach phase to forward
/// against. Split out behind [`RemoteOps`] so the policy is exercisable without
/// ssh, including the resolve-binary-BEFORE-stop ordering in the Update arm
/// (the past bug: a failed download once stranded a stopped daemon).
async fn resolve_daemon(
    ops: &impl RemoteOps,
    host: &str,
    opts: &ConnectOpts,
    progress: &impl Fn(Phase),
) -> anyhow::Result<(Manifest, bool, Option<usize>)> {
    progress(Phase::Probing);
    let local_build = chimaera_core::BUILD_ID;
    let mut outdated = false;
    let mut live_sessions = None;
    // One remote exec answers "is there a manifest", "is its pid alive",
    // "was it written on this node" and "does the login shell reach a batch
    // scheduler" (`probe_run`): every ssh exec through the ControlMaster
    // costs a channel-open RTT plus a fork on a loaded login node. `locate`
    // adds execs only for a manifest another node wrote, and leaves every op
    // below routed to the daemon's node.
    let mut first = ops.remote_probe(host, true).await?;
    // Before anything reads the scheduler: that answer is cached from an
    // earlier connect, so a cancelled reconnect to a known cluster would
    // otherwise land as "a cluster" (a success) — or, with `update_daemon`,
    // go on to download and scp, each asking again.
    first.bail_if_cancelled()?;
    first.bail_if_fatal(host)?;
    if matches!(first, ProbeRun::Failed(_)) && ops.route(host) != Route::Alias {
        // A learned node route that gave no verdict: start over along the
        // alias — detecting again, so the scheduler below is this connect's.
        tracing::info!("{host}: no answer along the learned route; probing afresh");
        ops.set_route(host, Route::Alias);
        first = ops.remote_probe(host, true).await?;
        first.bail_if_cancelled()?;
        first.bail_if_fatal(host)?;
    }
    // Only a probe that ran may decide anything: the cached scheduler is an
    // earlier connect's answer (a host that stopped answering would show as
    // "a cluster, connected"), and "nothing running" from a failed exec
    // would start a daemon next to a live one, or on a login node.
    if let ProbeRun::Failed(f) = &first {
        bail!("could not reach {host}: {f}");
    }
    let scheduler = ops.scheduler(host);
    if scheduler.is_cluster() && !opts.login_serve && !opts.not_cluster {
        // A cluster: nothing of ours may keep running on its login node, so
        // nothing is started, updated, or attached to — and no other login
        // node is dialed to judge an old daemon (that could prompt for a
        // second login). The probe's own view is reported as-is.
        let login_daemon = match &first {
            ProbeRun::Ran(Some(p)) => Some(LoginDaemon {
                node: p.manifest.hostname.clone(),
                pid: p.manifest.pid,
                alive: p.here().then_some(p.alive),
            }),
            _ => None,
        };
        tracing::info!(
            "{host} is a {} cluster; no daemon on its login node",
            scheduler.tag()
        );
        if opts.update_daemon {
            // Repair the executable for future jobs without starting anything
            // on the login node or disrupting jobs already using their inode.
            let binary = ops
                .resolve_local_binary(host, opts.binary.as_deref(), progress)
                .await?;
            ops.deploy_binary(host, &binary, progress).await?;
        }
        return Err(ClusterHost {
            host: host.to_string(),
            scheduler,
            login_daemon,
        }
        .into());
    }
    let manifest = match locate(ops, host, progress, Some(first)).await? {
        Some((m, true)) => {
            // A dev app can ship a Linux artifact built from another commit.
            // Check the running inode, since an install can change the path
            // without changing the daemon. Explicit repair still always runs.
            if !opts.update_daemon
                && ops.home() == RemoteHome::Dev
                && !chimaera_core::builds_match(local_build, m.build.as_deref())
                && ops
                    .matches_dev_binary(host, m.pid, opts.binary.as_deref())
                    .await
            {
                tracing::info!("daemon on {host} (pid {}) matches the dev artifact", m.pid);
                return Ok((m, false, None));
            }
            // Only pay for the session-count round trip when it can change
            // the decision (build mismatch, or an explicit update request).
            let sessions = if opts.update_daemon
                || !chimaera_core::builds_match(local_build, m.build.as_deref())
            {
                ops.remote_sessions_count(host, &m).await?
            } else {
                None
            };
            match update_decision(
                local_build,
                m.build.as_deref(),
                sessions,
                opts.update_daemon,
            ) {
                Decision::Reuse => {
                    tracing::info!("daemon already running on {host} (pid {})", m.pid);
                    m
                }
                Decision::Update => {
                    tracing::info!(
                        "replacing daemon on {host} (build {}, ours {local_build}, {} live sessions)",
                        m.build.as_deref().unwrap_or("pre-build-id"),
                        sessions.map_or("unknown".to_string(), |n| n.to_string()),
                    );
                    progress(Phase::Updating);
                    // Secure the replacement binary BEFORE stopping the
                    // running daemon: a failed download/build must never leave
                    // the host with nothing running (the bug that stranded a
                    // stopped daemon when a dev build 404'd on download). The
                    // upload goes first too — the running daemon keeps its
                    // old inode across the rename — so a full quota or a
                    // dropped link mid-scp leaves it serving.
                    let bin = ops
                        .resolve_local_binary(host, opts.binary.as_deref(), progress)
                        .await?;
                    // An automatic update that was deferred already installed
                    // this build; only the running daemon is old. Every later
                    // idle moment must not copy tens of megabytes to a shared
                    // login node again. An explicit update always copies.
                    if opts.update_daemon || !ops.installed_binary_matches(host, &bin).await {
                        ops.deploy_binary(host, &bin, progress).await?;
                    } else {
                        tracing::info!(
                            "{host} already has this build installed; not copying it again"
                        );
                    }
                    // A transfer can take minutes. Work started during it
                    // must survive an automatic update. A recount that could
                    // not run (a link that dropped during a long copy) is as
                    // unknown as one the daemon did not answer: keep the
                    // running daemon and connect to it.
                    if !opts.update_daemon {
                        let current = match ops.remote_sessions_count(host, &m).await {
                            Ok(current) => current,
                            Err(e) => {
                                tracing::warn!("could not recount the sessions on {host}: {e:#}");
                                None
                            }
                        };
                        if current != Some(0) {
                            tracing::info!("deferring restart on {host}: no longer known idle");
                            return Ok((m, true, current));
                        }
                    }
                    let started = ops.restart_remote(host, m.pid, progress).await?;
                    // A stop whose exit went unconfirmed (a link blip during
                    // the wait) leaves the old daemon serving: the new one
                    // refuses to start beside it and the wait hands back the
                    // OLD manifest. That is a working daemon, so connect to
                    // it — but as outdated, never as a completed update.
                    if started.pid == m.pid {
                        tracing::warn!(
                            "daemon on {host} was not replaced — the previous build (pid {}) is still serving; connecting to it as outdated",
                            started.pid
                        );
                        outdated = true;
                        live_sessions = sessions;
                    } else if !chimaera_core::builds_match(local_build, started.build.as_deref()) {
                        tracing::warn!(
                            "replaced daemon on {host} (pid {} to {}), now running build {} after deployment, this app is build {local_build}",
                            m.pid, started.pid, started.build.as_deref().unwrap_or("pre-build-id")
                        );
                        // Release binaries are published together. Dev clients
                        // deliberately support a separately built Linux file.
                        if ops.home() == RemoteHome::Real || started.build.is_none() {
                            outdated = true;
                            live_sessions = sessions;
                        }
                    }
                    started
                }
                Decision::ConnectOutdated => {
                    tracing::info!(
                        "daemon on {host} is an older build ({} vs ours {local_build}) but {} — connecting to it as-is",
                        m.build.as_deref().unwrap_or("pre-build-id"),
                        sessions.map_or("its session count is unknown".to_string(), |n| {
                            format!("has {n} live session{}", if n == 1 { "" } else { "s" })
                        }),
                    );
                    outdated = true;
                    live_sessions = sessions;
                    m
                }
            }
        }
        _ => {
            if opts.update_daemon {
                // A broken/missing daemon is precisely when repair is useful;
                // do not trust an existing on-disk binary just because it exists.
                let binary = ops
                    .resolve_local_binary(host, opts.binary.as_deref(), progress)
                    .await?;
                ops.deploy_binary(host, &binary, progress).await?;
            } else {
                ops.ensure_remote_binary(host, opts.binary.as_deref(), progress)
                    .await?;
            }
            progress(Phase::Starting);
            let started = ops.start_remote(host).await?;
            // An installed binary of another release that could not be
            // replaced (see `ensure_remote_binary`), or an explicit
            // `--binary`, serves fine — but not as our build.
            if !chimaera_core::builds_match(local_build, started.build.as_deref())
                && !(ops.home() == RemoteHome::Dev
                    && ops
                        .matches_dev_binary(host, started.pid, opts.binary.as_deref())
                        .await)
            {
                tracing::warn!(
                    "the daemon started on {host} is build {}, not ours ({local_build}); connecting to it as outdated",
                    started.build.as_deref().unwrap_or("pre-build-id")
                );
                outdated = true;
            }
            started
        }
    };
    Ok((manifest, outdated, live_sessions))
}

/// Connect to the daemon on `host`, installing and starting it if needed,
/// and bring up a local port-forward. `progress` fires as phases begin.
pub async fn connect(
    host: &str,
    opts: ConnectOpts,
    progress: impl Fn(Phase),
) -> anyhow::Result<Tunnel> {
    // Normalize whatever the caller has (saved entries predate validation;
    // "ssh cluster" typed verbatim reached ssh as one hostname in the field)
    // so every ssh invocation below sees a real destination.
    let host = &hosts::normalize_alias(host)?;
    learn_ssh_config(host).await;
    // Dev-ness is the build's property (see `RemoteHome::current`): a dev
    // build ALWAYS targets `~/.chimaera-dev`, a release always `~/.chimaera`.
    // There is no per-connect override, so a release client can never touch
    // a dev home and a dev client can never stop or replace the real daemon.
    let ops = SshOps {
        home: RemoteHome::current(),
        not_cluster: opts.not_cluster,
    };
    raise_transport(host, &opts, &progress).await?;
    let (manifest, outdated, live_sessions) = resolve_daemon(&ops, host, &opts, &progress).await?;
    // Where `locate` left the alias: the forward must end on the daemon's
    // node, the only one whose loopback it listens on.
    let route = route_of(host);

    let mut local_port = pick_local_port(opts.local_port, manifest.port)?;
    progress(Phase::Tunneling { local_port });
    let tunnel = open_proven_tunnel(host, local_port, manifest.port, &manifest.token).await;
    let (child, mux_delegated) = match tunnel {
        Ok(tunnel) => tunnel,
        // A stale mux forward can accept locally without reaching this
        // daemon, and the availability probe can race another bind. One
        // retry on a fresh OS-assigned port covers both; an EXPLICITLY requested port stays a
        // hard error, and so is anything but a forward failure (a refused
        // sign-in would fail the same way on any port).
        Err(e) if opts.local_port.is_none() && e.downcast_ref::<TunnelPhaseError>().is_some() => {
            tracing::warn!("tunnel on 127.0.0.1:{local_port} failed ({e:#}); retrying fresh");
            local_port = ephemeral_port()?;
            progress(Phase::Tunneling { local_port });
            open_proven_tunnel(host, local_port, manifest.port, &manifest.token).await?
        }
        Err(e) => return Err(e),
    };
    match route.node() {
        Some(node) => tracing::info!(
            "tunnel up: 127.0.0.1:{local_port} -> {host} (login node {node}):{}",
            manifest.port
        ),
        None => tracing::info!(
            "tunnel up: 127.0.0.1:{local_port} -> {host}:{}",
            manifest.port
        ),
    }

    Ok(Tunnel {
        host: host.to_string(),
        local_port,
        remote_build: manifest.build.clone(),
        manifest,
        mux_delegated,
        outdated,
        live_sessions,
        route,
        child,
    })
}

/// Over the relay transport, raise `host`'s connection ahead of the first
/// command: the one place a connect can show the binary being sent to a host
/// that has none, and send the user's `--binary` rather than a fetched one.
/// A failed dial ends the connect the way a failed first probe does — a
/// cancelled prompt and a refused sign-in at once, so nothing dials (and
/// asks) a second time. Nothing to do over the other transports, whose first
/// command raises the connection.
async fn raise_transport(
    host: &str,
    opts: &ConnectOpts,
    progress: &impl Fn(Phase),
) -> anyhow::Result<()> {
    if transport::transport_kind(host) != TransportKind::Relay {
        return Ok(());
    }
    progress(Phase::Probing);
    let stderr = match transport::raise(host, opts.binary.as_deref(), progress).await {
        Ok(()) => return Ok(()),
        Err(transport::DialError::Other(e)) => return Err(e),
        Err(transport::DialError::Ssh(stderr)) => stderr,
    };
    let failure = ProbeFailure {
        status: "255".to_string(),
        stderr,
    };
    if failure.cancelled() {
        bail!("{ASKPASS_CANCELLED}");
    }
    if let Some(why) = failure.fatal(host) {
        bail!(why);
    }
    if route_of(host) == Route::Alias {
        bail!("could not reach {host}: {failure}");
    }
    // A learned node route that gave no answer: the decision phase starts
    // over along the alias, as it does when a probe along it fails.
    tracing::info!("{host}: no answer along the learned route ({failure}); probing afresh");
    set_route(host, Route::Alias);
    Ok(())
}

/// Find `host`'s daemon under `home` and route every later ssh call for
/// `host` to the node it runs on — what a caller that talks to the daemon
/// over ssh (curl against its loopback port) must do first. `Ok(None)` =
/// nothing registered; otherwise the manifest and a liveness verdict taken on
/// its own node. May ask to authenticate to that node. The route is keyed by
/// `host` exactly as given, so later calls must pass the same string.
pub async fn locate_daemon(
    host: &str,
    home: RemoteHome,
) -> anyhow::Result<Option<(Manifest, bool)>> {
    learn_ssh_config(host).await;
    locate(
        &SshOps {
            home,
            not_cluster: false,
        },
        host,
        &|_| {},
        None,
    )
    .await
}

/// Frame the manifest in [`remote_probe`] / [`start_remote`] output on BOTH
/// sides: an echoing `~/.bashrc` under non-interactive ssh (common on HPC)
/// puts noise before AND after a script's output, so the client parses
/// strictly between these. Never substrings of serde JSON.
const MANIFEST_BEGIN: &str = "---chimaera-manifest-begin---";
const MANIFEST_END: &str = "---chimaera-manifest-end---";

/// POSIX-sh fragment printing the pid recorded in the manifest at `$f` (a
/// serde-pretty JSON file; `sed` is on every remote, `jq` is not). It takes
/// the FIRST `"pid"` line of pretty output and the LAST on a compact line,
/// so `chimaera_core::Manifest` must stay FLAT — a nested pid would win.
const SH_MANIFEST_PID: &str =
    r#"sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$f" | head -n 1"#;

/// POSIX-sh predicate: read the manifest's pid into `$p` and `kill -0` it.
/// Shared by the probe and the start-wait so the two can never disagree on
/// what "alive" means (a fn, not a const: it interpolates the sed above).
fn sh_manifest_alive() -> String {
    format!("p=$({SH_MANIFEST_PID}); [ -n \"$p\" ] && kill -0 \"$p\" 2>/dev/null")
}

/// Exit code of a remote wait loop whose host has no usable `sleep`
/// (neither `sleep 0.5` nor `sleep 1`). Without it the loop would spin
/// through its tick budget in milliseconds — measured at 24 ms — and
/// fabricate a "did not start" / "still running" verdict.
const NO_SLEEP_EXIT: i32 = 5;

/// Probe ONCE whether `sleep` accepts fractions (GNU and BSD do; a minimal
/// busybox may not): `$frac` = 0 means half-second ticks, otherwise whole
/// seconds counted double so a tick-bounded loop keeps its deadline. The
/// probe's own half second is the loop's first wait, hence `i=1`.
const SH_SLEEP_PROBE: &str = "sleep 0.5 2>/dev/null; frac=$?; i=0; [ \"$frac\" -eq 0 ] && i=1;";

/// One tick of a remote wait loop after [`SH_SLEEP_PROBE`]: half a second,
/// or a whole second counted twice; a `sleep` that fails outright exits
/// [`NO_SLEEP_EXIT`] instead of spinning.
fn sh_tick() -> String {
    format!(
        "if [ \"$frac\" -eq 0 ]; then sleep 0.5 || exit {NO_SLEEP_EXIT}; i=$((i+1)); \
         else sleep 1 2>/dev/null || exit {NO_SLEEP_EXIT}; i=$((i+2)); fi;"
    )
}

/// Wrap a POSIX-sh script for `ssh host <cmd>`: sshd hands the command to
/// the user's LOGIN shell, which on HPC accounts may be tcsh or fish, so the
/// script rides inside `sh -c '…'`. Two escapes make the single-quoted body
/// read identically under sh, bash, zsh, dash, fish, and csh: an inner `'`
/// becomes `'\''`, and — csh expands `!` even inside single quotes — an
/// inner `!` becomes `'\!'` (the backslash sits outside the quotes, where
/// every shell honors it and the POSIX ones drop it). Quotes first: the
/// bang escape introduces quotes of its own.
fn sh_wrap(script: &str) -> String {
    let body = script.replace('\'', r"'\''").replace('!', r"'\!'");
    format!("sh -c '{body}'")
}

/// POSIX-sh fragment printing the node name recorded in the manifest at `$f`
/// — the same flat-JSON `sed` discipline as [`SH_MANIFEST_PID`].
const SH_MANIFEST_HOSTNAME: &str =
    r#"sed -n 's/.*"hostname"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$f" | head -n 1"#;

/// POSIX-sh fragment setting `$d` to whether node name `$h` exists in the
/// name service of the node the script runs on (`$n`): `found <addr>…` (its
/// addresses, for the direct-route check), `gone` (the resolver answered "no
/// such name", `EAI_NONAME`), or `unknown` (no perl, no clear answer, or a
/// resolver that can't even resolve `$n` itself — one that knows no node
/// names must never declare a node gone). Not `getent`: it exits the same for
/// "no such name" and "the DNS server is down", and an outage must never read
/// as "that node is gone". The verdict rides stdout, not an exit code — perl
/// dying at compile time exits with whatever `errno` held.
const SH_NODE_RESOLVES: &str = r#"d=unknown; if command -v perl >/dev/null 2>&1; then r=$(perl -MSocket=:addrinfo,SOCK_STREAM -e 'use strict; my ($h, $n) = @ARGV; my ($own) = getaddrinfo($n, "22"); if ($own) { print STDOUT "unknown"; exit 0 } my ($e, @r) = getaddrinfo($h, "22", {socktype => SOCK_STREAM()}); if ($e) { print STDOUT ($e == EAI_NONAME() ? "gone" : "unknown"); exit 0 } my %s; print STDOUT join(" ", "found", grep { defined $_ and not $s{$_}++ } map { (getnameinfo($_->{addr}, NI_NUMERICHOST()))[1] } @r)' "$h" "$n" 2>/dev/null); case "$r" in found*|gone) d=$r;; esac; fi;"#;

/// What one probe exec found, seen from the node it ran on.
#[derive(Clone, Debug)]
pub struct Probe {
    pub manifest: Manifest,
    /// The node the probe ran on (`uname -n`); empty if the host didn't say.
    pub node: String,
    /// `kill -0` of the manifest's pid on `node` — the daemon's liveness only
    /// when [`Probe::here`]; anywhere else it tested an unrelated process
    /// table.
    pub alive: bool,
    /// For a manifest another node wrote: whether that node's name still
    /// resolves on `node`. `Some(false)` is the cluster's name service saying
    /// the node no longer exists; `None` = not asked, or no clear answer.
    pub manifest_node_resolves: Option<bool>,
    /// The addresses `node` resolves that name to (when it does).
    pub manifest_node_addrs: Vec<std::net::IpAddr>,
}

impl Probe {
    /// Whether the manifest was written on the node the probe ran on — the
    /// only node where its pid and loopback port mean anything. A host that
    /// doesn't report its node name is taken at its word, as before nodes
    /// were compared.
    pub fn here(&self) -> bool {
        self.node.is_empty() || same_node(&self.node, &self.manifest.hostname)
    }
}

/// One probe exec over a host's current [`Route`].
#[derive(Debug)]
enum ProbeRun {
    /// The script ran; `None` = no readable manifest.
    Ran(Option<Probe>),
    /// ssh (or the remote shell) failed before the script could answer.
    Failed(ProbeFailure),
}

impl ProbeRun {
    /// The connect ends here if the user cancelled the probe's sign-in
    /// prompt (see [`ProbeFailure::cancelled`]); any other outcome passes.
    fn bail_if_cancelled(&self) -> anyhow::Result<()> {
        match self {
            ProbeRun::Failed(f) if f.cancelled() => bail!("{ASKPASS_CANCELLED}"),
            _ => Ok(()),
        }
    }

    /// The connect ends here, with a plain message, if ssh failed in a way
    /// no further dial can fix ([`fatal_ssh_failure`]).
    fn bail_if_fatal(&self, host: &str) -> anyhow::Result<()> {
        match self {
            ProbeRun::Failed(f) => match f.fatal(host) {
                Some(why) => bail!(why),
                None => Ok(()),
            },
            ProbeRun::Ran(_) => Ok(()),
        }
    }
}

#[derive(Debug)]
struct ProbeFailure {
    /// The exit status, as ssh's caller would print it.
    status: String,
    stderr: String,
}

impl ProbeFailure {
    /// Whether the dial never reached an sshd that could have authenticated
    /// us — name resolution, TCP connect, or the banner exchange failed — the
    /// one case where another route to the same node is worth a try. An auth
    /// failure or a cancelled prompt is not: retrying would prompt again.
    /// OpenSSH's own client messages, stable across releases.
    fn network_level(&self) -> bool {
        [
            "Could not resolve hostname",
            "connect to host",
            "kex_exchange_identification",
            "banner exchange",
        ]
        .iter()
        .any(|marker| self.stderr.contains(marker))
    }

    /// Whether the user cancelled an authentication prompt. Unlike an
    /// unreachable host this is a verdict, not "nothing running": carrying on
    /// would start a fresh ssh (version probe, download, scp) that asks again.
    fn cancelled(&self) -> bool {
        self.stderr.lines().any(|l| l.trim() == ASKPASS_CANCELLED)
    }

    fn fatal(&self, host: &str) -> Option<String> {
        fatal_ssh_failure(host, &self.stderr)
    }
}

/// The plain-words verdict on an ssh failure no retry can fix — a host key
/// ssh refused, a refused sign-in, too many keys offered — or `None` when
/// another attempt might get through. Each ends a connect at once: every
/// further exec fails the same way, and a refused password is asked for
/// again on each. Matched on OpenSSH's own client messages, stable across
/// releases. Never a reason to touch `known_hosts`: that is the user's call.
/// A refused public-key sign-in on Windows says why, when this machine's
/// agents explain it ([`publickey_hint`]).
fn fatal_ssh_failure(host: &str, stderr: &str) -> Option<String> {
    fatal_ssh_failure_with(host, stderr, publickey_hint)
}

/// [`fatal_ssh_failure`] with the public-key hint as a seam: tests pass
/// their own instead of reading this machine's agents.
fn fatal_ssh_failure_with(
    host: &str,
    stderr: &str,
    publickey_hint: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    let has = |marker: &str| stderr.contains(marker);
    if has("Host key verification failed") || has("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        return Some(format!(
            "ssh refused {host}'s host key: it changed, or your ssh config accepts only keys \
             already in known_hosts. chimaera never edits known_hosts — check the key, update \
             it yourself, and connect again."
        ));
    }
    if has("Too many authentication failures") {
        return Some(format!(
            "{host} hung up after too many sign-in attempts: ssh offered more keys than it \
             accepts. Set IdentitiesOnly and the right IdentityFile for {host} in your ssh config."
        ));
    }
    // OpenSSH's own form only — `Permission denied (publickey,password).`:
    // a remote tool's "Permission denied (os error 13)" is not a sign-in.
    let (denied, methods) = stderr.lines().map(str::trim).find_map(|l| {
        let (_, rest) = l.split_once("Permission denied (")?;
        let (methods, _) = rest.split_once(')')?;
        (!methods.is_empty()
            && methods
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-,@.".contains(&b)))
        .then_some((l, methods))
    })?;
    let mut why = format!(
        "{host} refused the sign-in ({}). Check the user, key or password ssh uses for it.",
        denied.trim_end_matches('.')
    );
    if methods.split(',').any(|m| m == "publickey") {
        if let Some(hint) = publickey_hint(host) {
            why.push('\n');
            why.push_str(&hint);
        }
    }
    Some(why)
}

/// Why `host` may have refused a public key, from this machine's agents:
/// Windows only, where the `ssh-agent` service is off by default and ssh
/// never reads Pageant on its own. Elsewhere the agent is the user's setup
/// and the plain refusal stands.
fn publickey_hint(host: &str) -> Option<String> {
    #[cfg(windows)]
    {
        let agent = HOST_IDENTITY_AGENT
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(host)
            .cloned();
        // A pipe listing and a registry read, from callers that are mostly
        // async tasks.
        let agents = transport::blocking(|| key_agent::detect(agent));
        key_agent::publickey_hint(&agents)
    }
    #[cfg(not(windows))]
    {
        let _ = host;
        None
    }
}

impl std::fmt::Display for ProbeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // ssh's own complaint is its last line; a chatty login banner
        // printed to stderr sits before it.
        match self.stderr.lines().rev().find(|l| !l.trim().is_empty()) {
            Some(line) => write!(f, "{}", line.trim()),
            None => write!(f, "ssh exited {}", self.status),
        }
    }
}

/// Which batch scheduler `host`'s login shell reaches — one probe exec (which
/// also raises the ControlMaster, so it may ask the user to authenticate).
/// Every later cluster command finds the scheduler on the PATH this learned.
pub async fn detect_scheduler(host: &str, home: RemoteHome) -> anyhow::Result<SchedulerInfo> {
    let host = &hosts::normalize_alias(host)?;
    learn_ssh_config(host).await;
    if let ProbeRun::Failed(f) = probe_run(host, home, true).await? {
        bail!(f
            .fatal(host)
            .unwrap_or_else(|| format!("could not reach {host}: {f}")));
    }
    Ok(scheduler_of(host).unwrap_or_default())
}

/// Fetch the manifest under `home`, whether its recorded pid answers
/// `kill -0`, and which node answered, in ONE remote exec — the decision
/// phase's whole probe. A manifest + a `kill -0` exec cost two serial round
/// trips, and every exec through the ControlMaster is a channel-open RTT plus
/// a remote fork (~300-500 ms on a loaded login node at WAN latency). `None`
/// = no readable manifest; an ssh failure is an error — an unreachable host
/// is not one with nothing running.
pub async fn remote_probe(host: &str, home: RemoteHome) -> anyhow::Result<Option<Probe>> {
    learn_ssh_config(host).await;
    match probe_run(host, home, true).await? {
        ProbeRun::Ran(probe) => Ok(probe),
        ProbeRun::Failed(f) => bail!(f
            .fatal(host)
            .unwrap_or_else(|| format!("could not reach {host}: {f}"))),
    }
}

async fn probe_run(host: &str, home: RemoteHome, detect: bool) -> anyhow::Result<ProbeRun> {
    let script = if detect {
        format!("{} {}", sh_scheduler(), probe_script(&home.manifest_path()))
    } else {
        probe_script(&home.manifest_path())
    };
    let cmd = sh_wrap(&script);
    // SSH_ONESHOT_SECS, not shorter: the first call to a host raises the
    // ControlMaster and may sit in an askpass password/Duo prompt.
    let output = transport::exec(host, transport::ExecSpec::new(&cmd)).await?;
    if !output.status.success() {
        return Ok(ProbeRun::Failed(ProbeFailure {
            status: output.status.to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if detect {
        set_scheduler(host, parse_scheduler_line(&stdout));
    }
    let probe =
        parse_probe_output(&stdout).with_context(|| format!("probing the daemon on {host}"))?;
    Ok(ProbeRun::Ran(probe))
}

/// Marks the scheduler verdict line in a probe's stdout (an echoing rc file
/// can't fake it, and it is never a substring of the manifest JSON).
const SCHED_MARK: &str = "---chimaera-sched---";

/// What the login shell can reach on a host: the scheduler, and the
/// directory its submit command lives in (prefixed to `PATH` by every later
/// cluster command, which run in a plain `sh -c`, not a login shell).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchedulerInfo {
    pub kind: Scheduler,
    pub bindir: String,
}

static SCHEDULERS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, SchedulerInfo>>,
> = std::sync::LazyLock::new(Default::default);

/// The scheduler the last detecting probe of `host` found in this process.
pub fn scheduler_of(host: &str) -> Option<SchedulerInfo> {
    SCHEDULERS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(host)
        .cloned()
}

fn set_scheduler(host: &str, info: Option<SchedulerInfo>) {
    let mut map = SCHEDULERS.lock().unwrap_or_else(|p| p.into_inner());
    match info {
        Some(info) => map.insert(host.to_string(), info),
        None => map.remove(host),
    };
}

/// POSIX-sh fragment printing which batch scheduler the user's LOGIN shell
/// can reach: `SCHED_MARK <tag> <dir of the submit command>`. A PATH walk,
/// never `command -v`: clusters wrap these tools in profile shell functions
/// (`command -v squeue` then names the function, not a file), and the walk
/// reads the same under every shell. The PATH comes from the user's login
/// shell when it answers `-lc` (tcsh refuses it; a profile that `exec`s
/// another shell swallows it), else from `sh -l` (the system profile, where
/// clusters put their scheduler), else this shell's.
fn sh_scheduler() -> String {
    format!(
        r#"P=$("${{SHELL:-/bin/sh}}" -lc 'printf "\n%s%s\n" __chimaera_path__ "$PATH"' </dev/null 2>/dev/null | sed -n 's/^__chimaera_path__//p' | tail -n 1); [ -n "$P" ] || P=$(sh -lc 'printf "\n%s%s\n" __chimaera_path__ "$PATH"' </dev/null 2>/dev/null | sed -n 's/^__chimaera_path__//p' | tail -n 1); [ -n "$P" ] || P=$PATH; has() {{ _o=$IFS; IFS=:; set -f; for _d in $P; do if [ -n "$_d" ] && [ -f "$_d/$1" ] && [ -x "$_d/$1" ]; then IFS=$_o; set +f; printf %s "$_d"; return 0; fi; done; IFS=$_o; set +f; return 1; }}; s=none; b=; if b=$(has sbatch) && has squeue >/dev/null && has scancel >/dev/null && has sinfo >/dev/null; then s=slurm; elif b=$(has qsub) && has qstat >/dev/null; then s=pbs; elif b=$(has bsub) && has bjobs >/dev/null; then s=lsf; else b=; fi; printf '\n%s %s %s\n' '{SCHED_MARK}' "$s" "$b";"#
    )
}

/// The scheduler verdict in a detecting probe's stdout; `None` when the
/// line is missing (the probe never got that far).
fn parse_scheduler_line(stdout: &str) -> Option<SchedulerInfo> {
    let rest = stdout
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix(SCHED_MARK))?;
    let mut words = rest.split_whitespace();
    let kind = Scheduler::from_tag(words.next().unwrap_or("none"));
    let bindir = words.next().unwrap_or("").to_string();
    // The dir rides into later command lines as a PATH prefix: only a plain
    // absolute path is kept.
    let bindir = if bindir.starts_with('/')
        && bindir
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
    {
        bindir
    } else {
        String::new()
    };
    Some(SchedulerInfo { kind, bindir })
}

/// The POSIX-sh script [`remote_probe`] runs on the host: the manifest at
/// `manifest_path` (if readable) framed between [`MANIFEST_BEGIN`] and
/// [`MANIFEST_END`], then a trailer: the pid it tested, the node it ran on,
/// the node the manifest names and — only when those two differ — whether
/// that name still resolves here, and an `alive`/`dead` verdict. `$HOME` in
/// the path is expanded by the remote shell (as an assignment RHS it is never
/// word-split). A missing or unreadable manifest prints nothing and exits 0.
/// Pure so the tests can run it under real shells.
fn probe_script(manifest_path: &str) -> String {
    format!(
        "f={manifest_path}; [ -r \"$f\" ] || exit 0; if {alive}; then a=alive; else a=dead; fi; \
         n=$(uname -n 2>/dev/null); h=$({hostname}); d=same; \
         if [ \"$h\" != \"$n\" ]; then {resolves} fi; \
         printf '\\n{begin}\\n'; cat \"$f\"; \
         printf '\\n{end}\\npid=%s\\nnode=%s\\nhost=%s\\ndns=%s\\n%s\\n' \"$p\" \"$n\" \"$h\" \"$d\" \"$a\"",
        alive = sh_manifest_alive(),
        hostname = SH_MANIFEST_HOSTNAME,
        resolves = SH_NODE_RESOLVES,
        begin = MANIFEST_BEGIN,
        end = MANIFEST_END,
    )
}

/// The manifest JSON framed between the markers in a remote script's
/// stdout, plus the trailer the script printed after the end marker.
/// `Ok(None)` = no begin marker (the script printed nothing: no manifest);
/// a begin without an end is a cut-off transcript → `Err`.
fn framed_manifest(stdout: &str) -> anyhow::Result<Option<(&str, &str)>> {
    let Some((_, rest)) = stdout.split_once(MANIFEST_BEGIN) else {
        return Ok(None);
    };
    let (json, trailer) = rest
        .split_once(MANIFEST_END)
        .context("remote output was cut off before the manifest end marker")?;
    Ok(Some((json.trim(), trailer)))
}

/// The `pid=<n>` trailer line: the pid the remote `sed` extracted and
/// tested. Cross-checked against the parsed manifest so a silent sed/serde
/// disagreement is an error, never "dead" — which would start a second
/// daemon next to a live one.
fn trailer_pid(trailer: &str) -> Option<u32> {
    trailer
        .lines()
        .find_map(|l| l.trim().strip_prefix("pid="))
        .and_then(|p| p.trim().parse().ok())
}

/// A `key=value` trailer line's value.
fn trailer_field<'a>(trailer: &'a str, key: &str) -> Option<&'a str> {
    trailer
        .lines()
        .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
}

fn trailer_verdict(trailer: &str) -> Option<bool> {
    trailer.lines().find_map(|l| match l.trim() {
        "alive" => Some(true),
        "dead" => Some(false),
        _ => None,
    })
}

fn check_trailer_pid(manifest: &Manifest, trailer: &str, what: &str) -> anyhow::Result<()> {
    match trailer_pid(trailer) {
        Some(p) if p == manifest.pid => Ok(()),
        p => bail!(
            "{what}: the remote tested pid {} but the manifest says {}",
            p.map_or("<none>".to_string(), |p| p.to_string()),
            manifest.pid
        ),
    }
}

/// [`remote_probe`]'s stdout → a [`Probe`]. No framed manifest = `None`; an
/// unparsable one counts as none (a corrupt file: a fresh start) — but never
/// when the remote found a LIVE pid in it, or when the remote read it as
/// another node's record (whose daemon can't be judged from here); a pid
/// mismatch or a missing verdict is an `Err`. The trailer's node fields are
/// optional so a host that can't name itself degrades to the pre-node probe.
fn parse_probe_output(stdout: &str) -> anyhow::Result<Option<Probe>> {
    let Some((json, trailer)) = framed_manifest(stdout)? else {
        return Ok(None);
    };
    let node = trailer_field(trailer, "node")
        .unwrap_or_default()
        .to_string();
    let manifest = match serde_json::from_str::<Manifest>(json) {
        Ok(manifest) => manifest,
        Err(err) => {
            if trailer_pid(trailer).is_some() && trailer_verdict(trailer) == Some(true) {
                bail!("the manifest is unparsable ({err}) yet its pid is alive; refusing to start a second daemon");
            }
            let written_on = trailer_field(trailer, "host").unwrap_or_default();
            if !written_on.is_empty() && !node.is_empty() && !same_node(written_on, &node) {
                bail!("the manifest is unparsable ({err}) and names node {written_on}, not {node}; refusing to start a second daemon");
            }
            return Ok(None);
        }
    };
    check_trailer_pid(&manifest, trailer, "probe")?;
    let alive = trailer_verdict(trailer).context("probe output carried no alive/dead verdict")?;
    let mut dns = trailer_field(trailer, "dns")
        .unwrap_or_default()
        .split_whitespace();
    let manifest_node_resolves = match dns.next() {
        Some("found") => Some(true),
        Some("gone") => Some(false),
        _ => None,
    };
    let manifest_node_addrs = match manifest_node_resolves {
        Some(true) => dns.filter_map(|addr| addr.parse().ok()).collect(),
        _ => Vec::new(),
    };
    // The resolver was asked about the name the remote `sed` read: the same
    // cross-check as the pid, so a sed/serde disagreement can never turn into
    // "gone" for the wrong name — which would start a second daemon.
    if manifest_node_resolves.is_some() {
        let resolved = trailer_field(trailer, "host").unwrap_or_default();
        anyhow::ensure!(
            resolved == manifest.hostname,
            "probe: the remote resolved node {resolved:?} but the manifest names {:?}",
            manifest.hostname
        );
    }
    Ok(Some(Probe {
        manifest,
        node,
        alive,
        manifest_node_resolves,
        manifest_node_addrs,
    }))
}

/// [`start_remote`]'s wait output → the manifest of the daemon that came up.
fn parse_start_wait_output(stdout: &str) -> anyhow::Result<Manifest> {
    let (json, trailer) =
        framed_manifest(stdout)?.context("the wait exited 0 without printing a manifest")?;
    let manifest: Manifest = serde_json::from_str(json).context("unparsable manifest")?;
    check_trailer_pid(&manifest, trailer, "start wait")?;
    Ok(manifest)
}

/// Count live sessions on the daemon `manifest` describes by asking the
/// daemon itself: `curl` over ssh against its loopback port, authenticated
/// with the manifest's own token. `Ok(None)` = could not determine (no
/// curl, daemon unreachable, bad payload) — callers must treat unknown as
/// busy, never as zero. `Err` only when ssh itself cannot run.
pub async fn remote_sessions_count(
    host: &str,
    manifest: &Manifest,
) -> anyhow::Result<Option<usize>> {
    // The token rides stdin as a curl config line (`--config -`), never in
    // argv: `ps` on a shared login node must not show other users the
    // daemon token. (`-H @-` would be neater but needs curl >= 7.55;
    // `--config -` works on cluster-vintage curls too.)
    let cmd = format!(
        "curl -fsS -m 5 --config - 'http://127.0.0.1:{}/api/v1/sessions?for_update=true'",
        manifest.port
    );
    // The command's stdin closes after the line, which ends the config for
    // curl.
    let line = format!("header = \"Authorization: Bearer {}\"\n", manifest.token);
    let output = transport::exec(
        host,
        transport::ExecSpec::new(&cmd)
            .stdin(line.as_bytes())
            .what("ssh session count"),
    )
    .await?;
    if !output.status.success() {
        tracing::debug!(
            "session count on {host} unavailable: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return Ok(None);
    }
    Ok(count_alive_sessions(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// Parse a `GET /api/v1/sessions` payload and count `alive: true` entries
/// (the list also carries finished sessions for recents/last-words).
/// `None` for anything that is not the expected JSON array.
pub fn count_alive_sessions(payload: &str) -> Option<usize> {
    let value: serde_json::Value = serde_json::from_str(payload.trim()).ok()?;
    value.as_array()?.iter().try_fold(0, |count, row| {
        Some(count + usize::from(row.get("alive")?.as_bool()?))
    })
}

/// Gracefully stop the daemon on `host`: SIGTERM, then ONE remote exec waits
/// up to ~10 s for it to go. Never escalates to SIGKILL — a daemon that will
/// not die may be holding sessions that must not be torn out from under
/// their owner, so that errors honestly. Three outcomes: gone (`Ok`), still
/// running after the deadline (`Err`), or the wait's ssh ended early (a
/// dropped link) — then one bounded `kill -0` re-check decides, and if even
/// that cannot run, `Ok` with a warning: this sits between "stop" and
/// "deploy" in the update path, where an `Err` would strand the host with a
/// stopped daemon and the old binary (deploy stages `.new` + `mv -f`; a
/// daemon that was in fact still running makes the restart's wait return
/// its manifest).
pub async fn stop_remote(host: &str, pid: u32) -> anyhow::Result<()> {
    tracing::info!("stopping daemon on {host} (pid {pid})");
    // The exit code is the wire: 0 = gone, STOP_STILL_ALIVE_EXIT,
    // STOP_SIGNAL_FAILED_EXIT (stderr says why), NO_SLEEP_EXIT; anything
    // else is ssh's own (255 on a dropped link) = unconfirmed.
    let cmd = sh_wrap(&stop_script(pid, STOP_WAIT_TICKS));
    let output = transport::exec(host, transport::ExecSpec::new(&cmd)).await?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    match output.status.code() {
        Some(STOP_STILL_ALIVE_EXIT) => bail!(still_running_error(host, pid)),
        Some(STOP_SIGNAL_FAILED_EXIT) => {
            bail!("ssh {host} \"kill -TERM {pid}\" failed: {}", stderr.trim())
        }
        Some(NO_SLEEP_EXIT) => bail!(
            "{host} has no usable `sleep`; cannot wait for the daemon to stop: {}",
            stderr.trim()
        ),
        _ => {}
    }
    // SIGTERM was dispatched, then ssh itself ended (255: the link dropped
    // mid-wait). One non-interactive re-check: `kill -0` exits 1 once the
    // pid is gone.
    let check = sh_wrap(&format!("kill -0 {pid} 2>/dev/null"));
    let check = transport::ExecSpec::new(&check)
        .batch()
        .secs(30)
        .what("ssh kill -0");
    match transport::exec(host, check).await {
        Ok(out) if out.status.success() => bail!(still_running_error(host, pid)),
        Ok(out) if out.status.code() == Some(1) => Ok(()),
        other => {
            let recheck = match other {
                Ok(out) => format!(
                    "{}: {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
                Err(err) => format!("{err:#}"),
            };
            tracing::warn!(
                "stop sent to the daemon on {host} (pid {pid}) but its exit could not be \
                 confirmed (wait ended {}: {}; re-check: {recheck}) — proceeding as stopped",
                output.status,
                stderr.trim()
            );
            Ok(())
        }
    }
}

fn still_running_error(host: &str, pid: u32) -> String {
    format!(
        "daemon on {host} (pid {pid}) is still running 10s after SIGTERM — \
         refusing to kill -9 it; something is keeping it busy (open UI tabs \
         hold its sockets). Close them and retry, or stop it by hand."
    )
}

/// Remote exit codes of [`stop_remote`]'s one-shot script: small, and
/// distinct from what the shell (1, 2, 126, 127) or ssh itself (255) emits.
const STOP_SIGNAL_FAILED_EXIT: i32 = 3;
const STOP_STILL_ALIVE_EXIT: i32 = 4;
/// How many half-second ticks [`stop_remote`] waits after SIGTERM (10 s).
const STOP_WAIT_TICKS: u32 = 20;

/// The POSIX-sh script [`stop_remote`] runs: SIGTERM `pid`, then up to
/// `ticks` half-second waits for it to go. Pure so tests can run it under
/// real shells with a short deadline.
fn stop_script(pid: u32, ticks: u32) -> String {
    format!(
        "kill -TERM {pid} || exit {failed}; {probe} while :; do \
         kill -0 {pid} 2>/dev/null || exit 0; [ $i -lt {ticks} ] || exit {alive}; {tick} done",
        failed = STOP_SIGNAL_FAILED_EXIT,
        probe = SH_SLEEP_PROBE,
        alive = STOP_STILL_ALIVE_EXIT,
        tick = sh_tick(),
    )
}

/// `uname -sm` on the host, lowercased: e.g. `("linux", "x86_64")`.
pub async fn remote_target(host: &str) -> anyhow::Result<(String, String)> {
    let output = transport::exec(host, transport::ExecSpec::new("uname -sm")).await?;
    if !output.status.success() {
        bail!(
            "could not detect the OS/arch of {host}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&output.stdout)
        .trim()
        .to_lowercase();
    let mut parts = text.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some(os), Some(arch)) => Ok((os.to_string(), arch.to_string())),
        _ => bail!("unexpected `uname -sm` output from {host}: {text:?}"),
    }
}

/// The local stash of deployable builds: `~/.chimaera/dist/`. Populated by
/// `just dist` (or by hand); searched when no explicit binary is given.
pub fn dist_dir() -> PathBuf {
    chimaera_core::data_dir().join("dist")
}

/// The expected dist file name for a remote target: static musl for linux
/// (no glibc roulette on clusters), plain names elsewhere.
pub fn dist_name(os: &str, arch: &str) -> String {
    match os {
        "linux" => format!("chimaera-{arch}-linux-musl"),
        other => format!("chimaera-{arch}-{other}"),
    }
}

/// The Rust target triple for a detected `uname -sm` pair, matching the
/// daemon asset names the release workflow publishes (`chimaera-<triple>`).
/// `None` for a target we don't build (no silent guessing — the caller
/// falls back to the explicit-binary / `just dist` message).
pub fn release_triple(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-musl"),
        ("linux", "aarch64" | "arm64") => Some("aarch64-unknown-linux-musl"),
        ("darwin", "arm64" | "aarch64") => Some("aarch64-apple-darwin"),
        _ => None,
    }
}

/// A daemon asset resolved from the GitHub releases API: the release version
/// it belongs to, its download URL, and its published sha256 (hex).
#[derive(Debug)]
struct ReleaseAsset {
    version: String,
    url: String,
    sha256: String,
}

/// Resolve the daemon asset to download for `triple`. Prefers the release this
/// build came from (`v{VERSION}` — so a real release's daemon shares our build
/// id and connect never loops "updating"); falls back to GitHub's `latest`
/// release when there is no matching one, so a dev build (version `0.0.1`) — or
/// any version without a published release — still gets a working daemon
/// instead of a hard 404.
async fn resolve_release_asset(triple: &str) -> anyhow::Result<ReleaseAsset> {
    let asset_name = format!("chimaera-{triple}");
    let version = chimaera_core::VERSION;
    if let Some(a) = release_asset(&format!("tags/v{version}"), &asset_name).await? {
        return Ok(a);
    }
    tracing::info!("no v{version} release with {asset_name}; falling back to the latest release");
    release_asset("latest", &asset_name)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no published release provides {asset_name}"))
}

/// Look up `asset_name` in the release identified by `release_ref`
/// (`tags/vX.Y.Z` or `latest`) via the GitHub API. `Ok(None)` when that release
/// doesn't exist or lacks the asset — so the caller can fall back — and `Err`
/// only on a transport/parse failure.
async fn release_asset(
    release_ref: &str,
    asset_name: &str,
) -> anyhow::Result<Option<ReleaseAsset>> {
    let repo = repo_slug().context("could not derive the repo from the repository URL")?;
    let api = format!("https://api.github.com/repos/{repo}/releases/{release_ref}");
    // No `-f`: a missing release answers 404 with a JSON body we detect below,
    // which we want to treat as "fall back", not as a curl error.
    let mut cmd = curl_command();
    cmd.args(["-sSL", "--max-time", "30"]).args([
        "-H",
        "Accept: application/vnd.github+json",
        &api,
    ]);
    // Unauthenticated api.github.com is rate-limited PER IP — CI runners
    // share pool IPs and hit it constantly. Ride a token when the
    // environment has one (GITHUB_TOKEN in workflows); end-user machines do
    // fine on the anonymous quota.
    if let Ok(token) = std::env::var("GITHUB_TOKEN").or_else(|_| std::env::var("GH_TOKEN")) {
        if !token.is_empty() {
            cmd.args(["-H", &format!("Authorization: Bearer {token}")]);
        }
    }
    let out = output_bounded(&mut cmd, 45, "curl (release metadata)")
        .await
        .context("is curl installed?")?;
    if !out.status.success() {
        bail!(
            "release metadata request failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let meta: serde_json::Value =
        serde_json::from_slice(&out.stdout).context("bad release metadata payload")?;
    parse_release_meta(&meta, asset_name)
}

/// One GitHub release's metadata → the asset named `asset_name`. `Ok(None)`
/// when the release doesn't exist or lacks the asset (the caller falls back);
/// `Err` for any other refusal or a missing url/checksum. Pure for the tests.
fn parse_release_meta(
    meta: &serde_json::Value,
    asset_name: &str,
) -> anyhow::Result<Option<ReleaseAsset>> {
    // A missing release is `{"message": "Not Found", ...}` — no `tag_name`.
    // Anything ELSE without a tag (rate limit, auth failure) is a transient
    // API error and must surface as one: falling back would misreport it as
    // "no release provides <asset>" and strand provisioning with a lie.
    let Some(tag) = meta.get("tag_name").and_then(serde_json::Value::as_str) else {
        let message = meta
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unrecognized payload");
        if message == "Not Found" {
            return Ok(None);
        }
        bail!("GitHub API refused the release lookup: {message}");
    };
    let Some(asset) = meta
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .and_then(|assets| {
            assets
                .iter()
                .find(|a| a.get("name").and_then(serde_json::Value::as_str) == Some(asset_name))
        })
    else {
        return Ok(None);
    };
    let url = asset
        .get("browser_download_url")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("{asset_name} in {tag} has no download url"))?;
    let sha256 = asset
        .get("digest")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("release {tag} has no checksum for {asset_name}"))?
        .trim_start_matches("sha256:")
        .to_string();
    Ok(Some(ReleaseAsset {
        version: tag.trim_start_matches('v').to_string(),
        url: url.to_string(),
        sha256,
    }))
}

/// Where auto-fetched daemon binaries are cached: `~/.chimaera/dist/cache/`,
/// keyed by target triple *and* version so an app upgrade fetches a fresh
/// daemon instead of redeploying a stale cached one. Kept separate from the
/// `just dist` stash in [`dist_dir`], which a developer owns and overrides
/// with.
fn download_cache_path(triple: &str, version: &str) -> PathBuf {
    dist_dir()
        .join("cache")
        .join(format!("chimaera-{triple}-{version}"))
}

/// Fetch the daemon binary matching `(os, arch)` from GitHub releases (see
/// [`resolve_release_asset`] for version-vs-latest selection), caching it under
/// [`download_cache_path`] keyed by the resolved version. This is the end-user
/// auto-install path — the app ships no repo and no `just dist` stash. Public
/// for the native shell, which provisions a host exactly the way `connect`
/// provisions a remote one: same assets, same cache, same verify.
///
/// Downloads with the system `curl` (kept dependency-free, like every other
/// ssh/scp/curl shell-out here) and verifies the bytes against the release's
/// published sha256 before trusting them — we're about to run this on the
/// user's login-node account.
pub async fn fetch_release_binary(
    os: &str,
    arch: &str,
    progress: &impl Fn(Phase),
) -> anyhow::Result<PathBuf> {
    let triple = release_triple(os, arch)
        .ok_or_else(|| anyhow::anyhow!("no prebuilt daemon is published for {os}/{arch}"))?;
    let asset = resolve_release_asset(triple).await?;
    let cached = download_cache_path(triple, &asset.version);
    if cached.is_file() {
        tracing::info!("using cached daemon {}", cached.display());
        return Ok(cached);
    }
    progress(Phase::Downloading {
        target: triple.to_string(),
    });

    let tmp = cached.with_extension("part");
    if let Some(parent) = cached.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    tracing::info!("downloading daemon {} from {}", asset.version, asset.url);
    // --max-time bounds the download so a stalled connection can't pin a
    // caller (the Windows shell provisions BEFORE its first window opens).
    let out = output_bounded(
        curl_command()
            .args(["-fSL", "--retry", "2", "--max-time", "300", "-o"])
            .arg(&tmp)
            .arg(&asset.url),
        330,
        "curl (daemon download)",
    )
    .await
    .context("is curl installed?")?;
    if !out.status.success() {
        std::fs::remove_file(&tmp).ok();
        bail!(
            "could not download {}: {}",
            asset.url,
            String::from_utf8_lossy(&out.stderr).trim(),
        );
    }

    let got = sha256_file(&tmp).await?;
    if !got.eq_ignore_ascii_case(&asset.sha256) {
        std::fs::remove_file(&tmp).ok();
        bail!(
            "checksum mismatch on the downloaded daemon (expected {}, got {got})",
            asset.sha256,
        );
    }

    // The exec bit only matters where the cached binary runs in place (unix);
    // on Windows the cache is transfer-only — the mode is set at install time
    // inside the distro/host.
    #[cfg(unix)]
    {
        let mut perms = std::fs::metadata(&tmp)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&tmp, perms)?;
    }
    std::fs::rename(&tmp, &cached)
        .with_context(|| format!("failed to finalize {}", cached.display()))?;
    tracing::info!("cached daemon at {}", cached.display());
    Ok(cached)
}

/// `owner/repo` from [`chimaera_core::REPOSITORY`] (`https://github.com/owner/repo`).
fn repo_slug() -> Option<String> {
    chimaera_core::REPOSITORY
        .trim_end_matches('/')
        .strip_prefix("https://github.com/")
        .map(str::to_string)
}

/// Hex sha256 of `file`, computed in-process — a Windows host has neither
/// `sha256sum` nor `shasum`, and the verify step must never depend on
/// platform hash tools. Streamed in fixed chunks: this crate ships inside
/// the daemon binary run on RSS-policed login nodes, so the hash must never
/// buffer a whole (growing) release asset.
async fn sha256_file(file: &Path) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncReadExt;
    let mut f = tokio::fs::File::open(file)
        .await
        .with_context(|| format!("failed to open {} for checksum", file.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// A missing /proc or checksum tool leaves the usual build comparison in force.
async fn matches_dev_binary(host: &str, pid: u32, binary: Option<&Path>) -> anyhow::Result<bool> {
    let path = resolve_local_binary(host, binary, RemoteHome::Dev, &|_| {}).await?;
    let expected = sha256_file(&path).await?;
    let cmd = sh_wrap(&format!("sha256sum < /proc/{pid}/exe"));
    let output = transport::exec(host, transport::ExecSpec::new(&cmd)).await?;
    Ok(output.status.success()
        && String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .next()
            == Some(&expected))
}

/// Resolve the LOCAL binary to deploy to a host of the target inferred from
/// `host`: an explicit `binary`, else a developer's `just dist` stash, else
/// auto-fetched from our release. Touches only the local machine (bar a
/// read-only `uname` over the shared connection) — callers resolve this
/// *before* stopping a running daemon, so a failed fetch never strands a host
/// with no daemon.
///
/// A DEV connect deploys YOUR build, so its source policy differs twice:
/// no release fallback (a downloaded release masquerading as the dev daemon
/// would silently test the wrong code — fail loudly instead), and the real
/// `~/.chimaera/dist` stash is searched as well, because `just dist` writes
/// there while an isolated app's `dist_dir()` (under `CHIMAERA_HOME`) no
/// longer points at it.
async fn resolve_local_binary(
    host: &str,
    binary: Option<&Path>,
    home: RemoteHome,
    progress: &impl Fn(Phase),
) -> anyhow::Result<PathBuf> {
    if let Some(p) = binary {
        if !p.is_file() {
            bail!("binary {} does not exist", p.display());
        }
        return Ok(p.to_path_buf());
    }
    let (os, arch) = remote_target(host).await?;
    resolve_binary_for(host, &os, &arch, None, home, progress).await
}

/// [`resolve_local_binary`] for a host whose target is already known (the
/// relay's bootstrap reports it before any command can run there).
async fn resolve_binary_for(
    host: &str,
    os: &str,
    arch: &str,
    binary: Option<&Path>,
    home: RemoteHome,
    progress: &impl Fn(Phase),
) -> anyhow::Result<PathBuf> {
    if let Some(p) = binary {
        if !p.is_file() {
            bail!("binary {} does not exist", p.display());
        }
        return Ok(p.to_path_buf());
    }
    let name = dist_name(os, arch);
    if home == RemoteHome::Dev {
        // A dev connect deploys YOUR build: the (possibly isolated) dist dir
        // first, then the real `~/.chimaera/dist` stash `just dist` writes to.
        let candidate = dist_dir().join(&name);
        if candidate.is_file() {
            return Ok(candidate);
        }
        if let Some(stash) =
            chimaera_core::paths::home_dir().map(|h| h.join(".chimaera").join("dist").join(&name))
        {
            if stash.is_file() {
                return Ok(stash);
            }
        }
        bail!(
            "no locally built daemon for {host} ({os}/{arch}) — a dev connect \
             deploys YOUR build, never a release download.\n\
             Build one with either:\n\
             \x20 just dist                 (in the chimaera repo: builds musl \
             binaries into ~/.chimaera/dist)\n\
             \x20 chimaera connect {host} --binary /path/to/chimaera-built-for-{host}"
        );
    }
    // The REAL home runs release binaries ONLY — the `just dist` stash is
    // never a source here. A stash build carries the unstamped 0.0.1 sentinel,
    // and a dev binary started in the real home relocates its state to
    // `~/.chimaera-dev` (dev is dev, on both ends): the connect polling
    // `~/.chimaera/manifest.json` never sees it come up, and every retry
    // piles another daemon onto the host. Testing your own build against a
    // host is what the dev connect is for; `--binary` stays as the explicit
    // override.
    fetch_release_binary(os, arch, progress).await.map_err(|e| {
        anyhow::anyhow!(
            "chimaera is not installed on {host} ({os}/{arch}) and could not be \
                 fetched automatically: {e}.\n\
                 Provide one with either:\n\
                 \x20 just dist                 (in the chimaera repo: builds musl \
                 binaries into ~/.chimaera/dist)\n\
                 \x20 chimaera connect {host} --binary /path/to/chimaera-built-for-{host}"
        )
    })
}

/// Copy `path` to `<home>/bin/chimaera` on the host, staged + renamed so an
/// interrupted copy never leaves a half-written executable and the old inode
/// stays intact for anything still running it. The staged copy must answer
/// `--version` as chimaera before the rename: a truncated upload or a binary
/// for another architecture never replaces one that works.
async fn deploy_binary(
    host: &str,
    path: &Path,
    home: RemoteHome,
    progress: &impl Fn(Phase),
) -> anyhow::Result<()> {
    progress(Phase::Installing {
        binary: path.to_path_buf(),
    });
    tracing::info!("installing {} on {host} ({})", path.display(), home.dir());
    ssh_run(host, &format!("mkdir -p {}", home.bin_dir())).await?;
    let output = transport::upload(host, path, home.scp_staged_bin(), 600).await?;
    if !output.status.success() {
        bail!(
            "scp to {host} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let size = std::fs::metadata(path)
        .with_context(|| format!("failed to read {}", path.display()))?
        .len();
    let install = sh_wrap(&install_staged_script(&home.bin_path(), size));
    let output = transport::exec(host, transport::ExecSpec::new(&install)).await?;
    match output.status.code() {
        Some(0) => Ok(()),
        Some(STAGED_BINARY_BROKEN_EXIT) => bail!(
            "the chimaera copied to {host} does not run there ({}); the installed one was left in place",
            ssh_failure_line(&output.stderr, &output.status)
        ),
        _ => bail!(
            "installing chimaera on {host} failed: {}",
            ssh_failure_line(&output.stderr, &output.status)
        ),
    }
}

/// Exit code of [`install_staged_script`] when the staged copy does not
/// answer `--version` as chimaera (distinct from the shell's and ssh's own).
const STAGED_BINARY_BROKEN_EXIT: i32 = 6;

/// The POSIX-sh script that moves the staged `<bin>.new` over `<bin>` — only
/// once it has all `size` bytes (checked first: a truncated file is never
/// run) and answers `--version` as chimaera; otherwise it is removed and the
/// script exits [`STAGED_BINARY_BROKEN_EXIT`] saying why. Pure so the tests
/// can run it under real shells.
fn install_staged_script(bin: &str, size: u64) -> String {
    format!(
        "chmod +x {bin}.new || exit 1; n=$(wc -c < {bin}.new | tr -d ' '); \
         if [ \"$n\" != {size} ]; then rm -f {bin}.new; \
         printf 'copied %s of {size} bytes\\n' \"$n\" >&2; exit {broken}; fi; \
         v=$({bin}.new --version 2>&1 | head -n 1); \
         case \"$v\" in \"chimaera \"*) mv -f {bin}.new {bin};; \
         *) rm -f {bin}.new; printf '%s\\n' \"${{v:-no output}}\" >&2; exit {broken};; esac",
        broken = STAGED_BINARY_BROKEN_EXIT,
    )
}

/// Ensure the host has a chimaera binary to start (the fresh-start path:
/// nothing is running, so replacing one disturbs nothing). A missing or dev
/// binary must be replaced; another release's is upgraded to ours, keeping the
/// installed one if ours can't be fetched or copied — it still serves, and
/// the caller reports it as outdated. Replacing a RUNNING daemon's binary is
/// the caller's job: resolve + deploy around a graceful stop.
///
/// The DEV home always deploys, even over an existing binary: its whole point
/// is running THIS build, and with no dev daemon alive there is nothing a
/// redeploy could disturb — while a stale binary from last week would
/// otherwise silently start in place of the code under test. The one copy it
/// skips is of the very file this connection's relay bootstrap just put
/// there.
async fn ensure_remote_binary(
    host: &str,
    binary: Option<&Path>,
    home: RemoteHome,
    progress: &impl Fn(Phase),
) -> anyhow::Result<()> {
    if home == RemoteHome::Real {
        let installed = remote_binary_version(host, home).await?;
        match installed_binary_action(installed.as_deref(), chimaera_core::VERSION) {
            InstalledBinary::Keep => return Ok(()),
            InstalledBinary::Install => {
                if let Some(v) = installed {
                    tracing::info!(
                        "replacing the dev build ({v}) stranded at {} — it cannot serve the real home",
                        home.bin_path()
                    );
                }
            }
            InstalledBinary::Upgrade => {
                let v = installed.unwrap_or_default();
                let upgraded = async {
                    let path = resolve_local_binary(host, binary, home, progress).await?;
                    deploy_binary(host, &path, home, progress).await
                };
                if let Err(e) = upgraded.await {
                    tracing::warn!(
                        "could not replace chimaera {v} on {host} with {}: {e:#}; starting the installed one",
                        chimaera_core::VERSION
                    );
                }
                return Ok(());
            }
        }
    }
    let path = resolve_local_binary(host, binary, home, progress).await?;
    if transport::bootstrap_installed(host, &path, &home.bin_path()) {
        tracing::info!(
            "{host} has {} from this connection's start; not copying it again",
            path.display()
        );
        return Ok(());
    }
    deploy_binary(host, &path, home, progress).await
}

/// What a fresh start does with the binary installed in the real home.
#[derive(Debug, PartialEq, Eq)]
enum InstalledBinary {
    /// Our release: start it.
    Keep,
    /// None, or one that can't serve the real home — a dev (0.0.1-sentinel)
    /// build relocates its state to `~/.chimaera-dev`, so the manifest this
    /// connect polls would never appear. Install ours or fail.
    Install,
    /// Another release: install ours, else start it anyway.
    Upgrade,
}

/// Pure policy behind [`ensure_remote_binary`]: `installed` is what the
/// host's binary reports (`None` = missing or unrecognizable), `ours` this
/// build's version.
fn installed_binary_action(installed: Option<&str>, ours: &str) -> InstalledBinary {
    match installed {
        None => InstalledBinary::Install,
        Some(v) if chimaera_core::version_is_dev(v) => InstalledBinary::Install,
        Some(v) if v == ours => InstalledBinary::Keep,
        Some(_) => InstalledBinary::Upgrade,
    }
}

/// The version the binary installed in `home` reports (`chimaera X.Y.Z` →
/// `X.Y.Z`), or `None` when it is missing, not executable, or prints
/// something unrecognizable — all "not usable, redeploy" to the caller.
async fn remote_binary_version(host: &str, home: RemoteHome) -> anyhow::Result<Option<String>> {
    let version = sh_wrap(&format!("{} --version 2>/dev/null", home.bin_path()));
    let output = transport::exec(host, transport::ExecSpec::new(&version)).await?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(parse_cli_version(&String::from_utf8_lossy(&output.stdout)))
}

/// Parse clap's `--version` line (`chimaera X.Y.Z`) to `X.Y.Z`. The name
/// check guards against stray shell noise on stdout being read as a version.
fn parse_cli_version(text: &str) -> Option<String> {
    let mut words = text
        .lines()
        .find(|l| !l.trim().is_empty())?
        .split_whitespace();
    if words.next()? != "chimaera" {
        return None;
    }
    words.next().map(str::to_string)
}

/// Start the daemon on the host, then wait — in ONE remote exec — until its
/// manifest reports a live pid.
async fn start_remote(host: &str, home: RemoteHome, not_cluster: bool) -> anyhow::Result<Manifest> {
    tracing::info!("starting chimaera daemon on {host} ({})", home.dir());
    ssh_run(host, &sh_wrap(&start_line(home, not_cluster))).await?;
    // Wait for the manifest AND a live pid in ONE remote loop instead of up
    // to 15 × 2 client-side execs (each a channel-open RTT + remote fork):
    // 30 half-second ticks = the same 15 s deadline. The manifest is written
    // atomically (tmp + rename), so a readable file is a complete one. The
    // loop prints the manifest (framed) and exits 0 the moment the daemon is
    // up, 1 at the deadline. The old per-exec poll shrugged off one transient
    // ssh failure; a dropped channel (255) retries the wait once.
    let wait = sh_wrap(&start_wait_script(&home.manifest_path(), START_WAIT_TICKS));
    let mut output = transport::exec(host, transport::ExecSpec::new(&wait)).await?;
    if output.status.code() == Some(255) {
        tracing::warn!(
            "the start wait on {host} lost its ssh channel ({}); retrying once",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        output = transport::exec(host, transport::ExecSpec::new(&wait)).await?;
    }
    if output.status.success() {
        return parse_start_wait_output(&String::from_utf8_lossy(&output.stdout)).with_context(
            || format!("daemon on {host} started but its manifest could not be read"),
        );
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    match output.status.code() {
        Some(1) => bail!(
            "daemon on {host} did not start within 15s (check {} there)",
            home.log_path()
        ),
        Some(NO_SLEEP_EXIT) => bail!(
            "{host} has no usable `sleep`; cannot wait for the daemon to start: {}",
            stderr.trim()
        ),
        _ => bail!(
            "waiting for the daemon on {host} failed before its deadline ({}): {}",
            output.status,
            stderr.trim()
        ),
    }
}

/// The POSIX-sh line that starts the daemon detached, so it outlives the
/// one-shot ssh command. Run through [`sh_wrap`]: sshd hands it to the login
/// shell, and under tcsh `>> log 2>&1` is a syntax error.
///
/// Primary path: `serve --daemonize` forks + `setsid(2)`s IN-PROCESS, so it
/// needs no util-linux `setsid`/`nohup` (absent on macOS/BSD and minimal Linux
/// containers) — that is what lets `connect` start a daemon on ANY POSIX
/// remote. Its parent exits 0 the instant the child owns its new session, so
/// `&& exit` ends the ssh command promptly and `connect` moves on to the wait.
///
/// Fallback, reached only when `--daemonize` is rejected (a pre-flag remote
/// binary — an older release, which by definition sits on a Linux host
/// already provisioned with one): the proven `setsid nohup … & disown`.
/// `disown` is a bash-ism (dash: "not found", exit 127), hence its silenced
/// error and the trailing `:`; `setsid` already detaches. `;` not `&&` after
/// `mkdir`: with `&&` the trailing `&` backgrounds the whole list and the
/// daemon becomes the foreground child of a subshell still holding the ssh
/// channel's stdio, so sshd never closes the session and `connect` hangs.
/// Found the hard way on a real cluster.
///
/// The `>> {log}` target MUST stay a regular file: the daemonize child
/// (chimaera/src/daemonize.rs) keeps only regular-file stdio and re-points
/// everything else at /dev/null, so redirecting to a fifo/pipe — or dropping
/// the redirect — silently sends the remote daemon's logs to /dev/null.
fn start_line(home: RemoteHome, not_cluster: bool) -> String {
    let not_cluster = if not_cluster {
        format!("{}=1 ", chimaera_core::cluster::ENV_NOT_A_CLUSTER)
    } else {
        String::new()
    };
    format!(
        "mkdir -p {log_dir}; \
         {env}{bin} serve --daemonize >> {log} 2>&1 < /dev/null && exit; \
         {env}setsid nohup {bin} serve >> {log} 2>&1 < /dev/null & disown 2>/dev/null; :",
        log_dir = home.log_dir(),
        env = format!("{}{not_cluster}", home.serve_env()),
        bin = home.bin_path(),
        log = home.log_path(),
    )
}

/// How many half-second ticks [`start_remote`] waits for the manifest (15 s).
const START_WAIT_TICKS: u32 = 30;

/// The POSIX-sh script [`start_remote`] runs after the start line: up to
/// `ticks` half-second waits for a readable manifest at `manifest_path`
/// written on THIS node whose pid answers `kill -0`, then print it framed
/// (with the tested pid) and exit 0; exit 1 at the deadline. The node check
/// matters on a home shared across nodes: until the new daemon writes its own
/// record the file may still hold another node's, whose pid can be alive
/// here as an unrelated process. Pure so tests can run it under real shells.
fn start_wait_script(manifest_path: &str, ticks: u32) -> String {
    format!(
        "f={manifest_path}; n=$(uname -n 2>/dev/null); {probe} while :; do \
         if [ -r \"$f\" ]; then h=$({hostname}); \
         if {{ [ -z \"$n\" ] || [ \"$h\" = \"$n\" ]; }} && {alive}; then printf '\\n{begin}\\n'; cat \"$f\"; \
         printf '\\n{end}\\npid=%s\\n' \"$p\"; exit 0; fi; fi; \
         [ $i -lt {ticks} ] || exit 1; {tick} done",
        probe = SH_SLEEP_PROBE,
        hostname = SH_MANIFEST_HOSTNAME,
        alive = sh_manifest_alive(),
        begin = MANIFEST_BEGIN,
        end = MANIFEST_END,
        tick = sh_tick(),
    )
}

/// Choose the local tunnel port: explicit flag, else the remote port if
/// locally free, else an OS-assigned free port.
fn pick_local_port(requested: Option<u16>, remote_port: u16) -> anyhow::Result<u16> {
    if let Some(port) = requested {
        if !v6_loopback_free(port) {
            // The window's browser panes (app origins on `*.localhost`) may
            // reach that process instead of the tunnel.
            anyhow::bail!(
                "local port {port} is in use on [::1] by another process; pick another --local-port"
            );
        }
        return Ok(port);
    }
    if loopback_free(remote_port) {
        return Ok(remote_port);
    }
    ephemeral_port()
}

/// A local port free on IPv4 loopback and, where the host has IPv6, on
/// `[::1]` too. `ssh -L <port>:…` with no bind address listens on both, and a
/// browser looks on `[::1]` first for an app origin's `*.localhost` name (the
/// daemon's browser-pane proxy): a port another process holds there would
/// hand that process the app's enter ticket.
fn ephemeral_port() -> anyhow::Result<u16> {
    for _ in 0..16 {
        let port = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
                .context("failed to find a free local port")?;
            listener.local_addr()?.port()
        };
        if v6_loopback_free(port) {
            return Ok(port);
        }
    }
    anyhow::bail!("failed to find a local port free on both loopbacks")
}

/// [`ephemeral_port`]'s test for a given port.
fn loopback_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() && v6_loopback_free(port)
}

/// Free on `[::1]`, or no IPv6 loopback here (nothing to hold it).
fn v6_loopback_free(port: u16) -> bool {
    match std::net::TcpListener::bind(("::1", port)) {
        Ok(_) => true,
        Err(err) => err.kind() != std::io::ErrorKind::AddrInUse,
    }
}

/// A long-lived ssh child holding (or registering) a `-L` forward, with the
/// tail of what it wrote to stderr.
struct Forward {
    child: transport::ForwardChild,
    stderr: StderrTail,
}

/// Spawn a forward child: no stdin (keystrokes in the CLI are not the
/// tunnel's), no stdout, stderr drained into a bounded tail. Draining, not
/// just piping: a forward lives for hours and ssh writes a line per failed
/// channel open, so an unread pipe would eventually block it.
fn spawn_forward(mut cmd: Command, what: &str) -> anyhow::Result<Forward> {
    cmd.kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| TunnelPhaseError(format!("failed to spawn {what}: {e}")))?;
    let stderr = StderrTail::drain(&mut child);
    Ok(Forward {
        child: child.into(),
        stderr,
    })
}

/// How much of a forward child's stderr is kept: ssh's own complaint is one
/// line, and a chatty banner before it is not worth more memory.
const STDERR_TAIL_BYTES: usize = 4096;

/// The last [`STDERR_TAIL_BYTES`] a child wrote to stderr, read by a task that
/// lives as long as the pipe (a ControlPersist master forked by the child can
/// hold it after the child exits).
struct StderrTail {
    buf: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    /// Every byte that ever arrived, kept or not (written under `buf`'s lock).
    seen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl StderrTail {
    fn drain(child: &mut Child) -> Self {
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let task = child.stderr.take().map(|mut pipe| {
            let buf = std::sync::Arc::clone(&buf);
            let seen = std::sync::Arc::clone(&seen);
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut chunk = [0u8; 1024];
                while let Ok(n @ 1..) = pipe.read(&mut chunk).await {
                    let mut buf = buf.lock().unwrap_or_else(|p| p.into_inner());
                    buf.extend_from_slice(&chunk[..n]);
                    let over = buf.len().saturating_sub(STDERR_TAIL_BYTES);
                    buf.drain(..over);
                    seen.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                }
            })
        });
        StderrTail { buf, seen, task }
    }

    /// The tail of a forward that has no process to read stderr from.
    fn none() -> Self {
        StderrTail {
            buf: Default::default(),
            seen: Default::default(),
            task: None,
        }
    }

    /// Where the stream stands now, for a later [`Self::since`].
    fn mark(&self) -> u64 {
        let _buf = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        self.seen.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// What arrived after `mark`, as far as the tail still holds it: a
    /// connection's later trouble without the banner its login printed.
    fn since(&self, mark: u64) -> String {
        let buf = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        let seen = self.seen.load(std::sync::atomic::Ordering::Relaxed);
        let new = usize::try_from(seen.saturating_sub(mark)).unwrap_or(usize::MAX);
        let start = buf.len().saturating_sub(new);
        String::from_utf8_lossy(&buf[start..]).into_owned()
    }

    /// Everything kept so far, after giving an exited child's last write a
    /// moment to arrive.
    async fn text(&mut self) -> String {
        if let Some(mut task) = self.task.take() {
            if tokio::time::timeout(Duration::from_millis(300), &mut task)
                .await
                .is_err()
            {
                self.task = Some(task);
            }
        }
        let buf = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        String::from_utf8_lossy(&buf).into_owned()
    }
}

/// The login-host forward to the daemon's port. `BatchMode`: the probe just
/// raised (or reused) the connection this rides, so a prompt here means it
/// vanished in between — and a prompt the user cancels would only be retried
/// on a fresh port, asking again. Failing without one sends the user to
/// Retry, which probes (and prompts) once.
async fn spawn_tunnel(
    host: &str,
    route: &Route,
    local: u16,
    remote: u16,
) -> anyhow::Result<Forward> {
    transport::forward(host, route, local, "127.0.0.1", remote, true, "ssh tunnel").await
}

/// Bring up one login-host forward and prove the intended daemon answers
/// through it before publishing "connected". A local `-L` listener appears
/// before the path behind it is usable, and a stale ControlMaster forward can
/// keep accepting after its transport died; TCP readiness alone therefore
/// creates a connected-but-everything-fails window.
async fn open_proven_tunnel(
    host: &str,
    local: u16,
    remote: u16,
    token: &str,
) -> anyhow::Result<(transport::ForwardChild, bool)> {
    let route = route_of(host);
    let forward = spawn_tunnel(host, &route, local, remote).await?;
    let spec = format!("{local}:127.0.0.1:{remote}");
    prove_forward(host, &route, local, &spec, forward, token, 15, 15).await
}

/// Wait up to `wait_secs` for `forward`'s local listener, then up to
/// `prove_secs` for an authenticated answer through it. Any failure tears the
/// attempt down — including the `-O cancel` of a forward its mux client handed
/// to the master on `route` (by its exact `spec`), which otherwise stays bound
/// until the master expires. A refused sign-in or host key read off the
/// child's stderr is a plain error, not a [`TunnelPhaseError`]: another port
/// cannot fix it.
#[allow(clippy::too_many_arguments)]
async fn prove_forward(
    host: &str,
    route: &Route,
    local: u16,
    spec: &str,
    mut forward: Forward,
    token: &str,
    wait_secs: u64,
    prove_secs: u64,
) -> anyhow::Result<(transport::ForwardChild, bool)> {
    let mux_observed = match wait_for_port(local, &mut forward.child, wait_secs).await {
        Ok(mux) => mux,
        Err(error) => {
            // `wait_for_port` may have observed a successful mux exit before
            // timing out on its listener. That proves this attempt registered
            // the forward, so it also owns cancelling it.
            let cancel_master = forward_delegated(false, &mut forward.child);
            let stderr = forward.stderr.text().await;
            abandon_forward(host, route, spec, forward.child, cancel_master).await;
            return Err(forward_error(host, error, &stderr));
        }
    };
    let Some(mux_delegated) =
        tunnel_proven(local, token, prove_secs, mux_observed, &mut forward.child).await
    else {
        let cancel_master = forward_delegated(mux_observed, &mut forward.child);
        abandon_forward(host, route, spec, forward.child, cancel_master).await;
        return Err(TunnelPhaseError(format!(
            "ssh tunnel on 127.0.0.1:{local} opened, but the authenticated remote daemon did not answer"
        ))
        .into());
    };
    Ok((forward.child, mux_delegated))
}

/// A failed forward's error, with ssh's own last line when it left one.
fn forward_error(host: &str, error: anyhow::Error, stderr: &str) -> anyhow::Error {
    if let Some(fatal) = fatal_ssh_failure(host, stderr) {
        return anyhow::anyhow!(fatal);
    }
    match stderr.lines().rev().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) => TunnelPhaseError(format!("{error}: {line}")).into(),
        None => error,
    }
}

/// Tear down the ownership shape of an abandoned attempt. Only issue
/// `-O cancel` when this child proved it delegated: cancelling speculatively
/// after a bind collision could tear down a different healthy caller's
/// identical forward.
async fn abandon_forward(
    host: &str,
    route: &Route,
    spec: &str,
    mut child: transport::ForwardChild,
    cancel_master: bool,
) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    if cancel_master {
        cancel_master_forward(host, route, spec).await;
    }
}

fn forward_delegated(observed: bool, child: &mut transport::ForwardChild) -> bool {
    observed
        || child
            .try_wait()
            .ok()
            .flatten()
            .is_some_and(|status| status.success())
}

/// Poll the local tunnel port until it accepts connections (`secs` timeout).
/// Returns true if the forward was delegated to an ssh ControlMaster: the mux
/// client registers the forward with the master and exits 0 immediately, so a
/// zero exit here is success, not failure.
async fn wait_for_port(
    port: u16,
    tunnel: &mut transport::ForwardChild,
    secs: u64,
) -> anyhow::Result<bool> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    let mut mux_delegated = false;
    loop {
        if !mux_delegated {
            if let Some(status) = tunnel.try_wait()? {
                if status.success() {
                    mux_delegated = true;
                } else {
                    return Err(
                        TunnelPhaseError(format!("ssh tunnel exited early: {status}")).into(),
                    );
                }
            }
        }
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return Ok(mux_delegated);
        }
        if tokio::time::Instant::now() > deadline {
            return Err(TunnelPhaseError(format!(
                "tunnel did not come up on 127.0.0.1:{port} within {secs}s"
            ))
            .into());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// One-shot ssh/scp deadline. Generous on purpose: the FIRST call to a host
/// raises the ControlMaster, and that may sit in an in-app askpass prompt
/// (password / Duo) for up to its 180s window — a tighter bound here would
/// cut users off mid-typing.
const SSH_ONESHOT_SECS: u64 = 240;

/// The line worth showing from a failed ssh exec: ssh's own complaint is its
/// last stderr line (a chatty login banner sits before it), else the exit
/// status.
fn ssh_failure_line(stderr: &[u8], status: &std::process::ExitStatus) -> String {
    let text = String::from_utf8_lossy(stderr);
    match text.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(line) => line.trim().to_string(),
        None => format!("ssh exited {status}"),
    }
}

/// Run a remote command, failing loudly if it does not exit 0.
async fn ssh_run(host: &str, cmd: &str) -> anyhow::Result<()> {
    let output = transport::exec(host, transport::ExecSpec::new(cmd)).await?;
    if !output.status.success() {
        bail!(
            "ssh {host} {cmd:?} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

// --- Workspace jobs: reaching a chimaera inside a Slurm job ------------------
//
// A cluster workspace runs as a Slurm job whose daemon listens on its compute
// node's address (`serve --bind-routable`, token-gated). Reaching it is a
// short ladder, probed per connect and honest about defeat:
//
//   Direct (preferred) — the login ControlMaster forwards `local -> node:port`
//     (`ssh -L`), exactly the forward HPC centers tell users to keep open to a
//     service in their own job. The login node's sshd does the forwarding;
//     nothing of ours runs there.
//   SshAdopt (fallback) — ssh to the NODE itself, first leg relayed through
//     the login master (`-W`), for clusters whose compute nodes the login node
//     can't reach on a high port but that adopt ssh into the user's job.
//   neither — "can't reach compute nodes from here"; the job keeps running.
//
// Over the relay transport the login connection is the relay's, and both
// rungs ride it as `tcp` streams: Direct to `node:port`, SshAdopt's first leg
// to the node's sshd (`transport::node_forward`). The relay process that is
// already on the login node dials the node; nothing more is started there.

/// Which rung of the node-tunnel ladder carried the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputeRung {
    /// The login master forwards straight to the job's port on its node.
    Direct,
    /// Laptop ssh end-to-end to the node (clusters that adopt ssh into the
    /// user's job and accept the user's own credentials on nodes).
    SshAdopt,
}

/// A live tunnel to a compute-node daemon.
pub struct ComputeTunnel {
    /// The LOGIN host alias (what the user calls the cluster).
    pub host: String,
    pub node: String,
    pub job_id: String,
    pub local_port: u16,
    /// The job daemon's port on the node.
    pub port: u16,
    pub token: String,
    pub rung: ComputeRung,
    /// The `-L` spec of a forward the login ControlMaster may hold instead of
    /// `child`: always the direct rung's (cancelled on close whether or not
    /// its mux client delegated — that can happen after the probe). `None` for
    /// the ssh-adopt rung — `node_ssh_base` pins `ControlPath=none`, so that
    /// child owns its forward end-to-end and dies with it.
    master_forward: Option<String>,
    /// The login alias's [`Route`] when the tunnel opened — which master
    /// holds `master_forward`.
    route: Route,
    child: transport::ForwardChild,
}

impl ComputeTunnel {
    /// The UI url: alias + job + node ride the hash so the window can label
    /// itself "alias › node" and scope itself to the allocation.
    pub fn url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/#token={}&host={}&job={}&node={}",
            self.local_port, self.token, self.host, self.job_id, self.node
        )
    }

    /// Wait for the tunnel child (never returns for a healthy ssh-adopt
    /// forward; quickly when the direct rung delegated to the master).
    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.child.wait().await
    }

    /// Kill the tunnel; a master-held forward is also cancelled so local
    /// ports don't leak past the window that opened them.
    pub async fn close(mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
        if let Some(spec) = &self.master_forward {
            cancel_master_forward(&self.host, &self.route, spec).await;
        }
    }
}

/// The `-W`-relay ProxyCommand that carries a node-bound ssh's first leg
/// over the login host's existing ControlMaster — no re-auth, no ProxyJump
/// entry required in the user's ssh config. `pin` rides the master of one
/// login node ([`Route::Node`]); `None` the alias's own. The full shared
/// option set, so a first leg that has to dial the master gets the same
/// keepalives and compression as every other. Quoted so a spacey ControlPath
/// survives the shell that runs ProxyCommand; every `%` is doubled because
/// the OUTER ssh percent-expands the ProxyCommand string (a bare `%C` dies
/// with "unknown key %C" — found live on the first rung-B attempt) and the
/// INNER ssh must receive it intact.
fn master_proxy_command(host: &str, pin: Option<&str>) -> String {
    let mut words = vec!["ssh".to_string()];
    if let Some(node) = pin {
        words.push(format!("-o HostName={node}"));
    }
    words.extend(
        ssh_opts(host)
            .iter()
            .map(|opt| format!("\"{}\"", opt.replace('%', "%%"))),
    );
    words.push(format!("-W %h:%p {}", quote_alias_for_proxy(host)));
    words.join(" ")
}

/// The alias is user input that reaches a shell: single-quoted for `sh`, with
/// `%` doubled for the outer ssh's own token expansion.
#[cfg(not(windows))]
fn quote_alias_for_proxy(host: &str) -> String {
    format!("'{}'", host.replace('%', "%%").replace('\'', r"'\''"))
}

/// Windows ssh hands ProxyCommand to `cmd.exe`, which has no single quotes
/// and no way to escape its metacharacters inside double quotes (`%`, `^`,
/// `&`, `|`, `<`, `>`, `!`). An alias containing any of them gets a command
/// that fails at once, so the rung reads as unavailable rather than running
/// attacker-shaped text. (Without a ControlMaster the inner ssh dials its
/// own connection, so this rung re-authenticates; it works, just slowly.)
#[cfg(windows)]
fn quote_alias_for_proxy(host: &str) -> String {
    if host.contains(['"', '%', '^', '&', '|', '<', '>', '!', '\r', '\n']) {
        "chimaera-invalid-alias".to_string()
    } else {
        format!("\"{host}\"")
    }
}

/// [`master_proxy_command`] over whichever master the login alias's `route`
/// rides: a login node's own for [`Route::Node`]; the alias's for
/// [`Route::NodeViaAlias`] too, since that node's master is itself carried
/// over it.
fn node_proxy_command(host: &str, route: &Route) -> String {
    match route {
        Route::Node(node) => master_proxy_command(host, Some(node)),
        Route::Alias | Route::NodeViaAlias(_) => master_proxy_command(host, None),
    }
}

/// The ssh options for the node leg itself: NO ControlMaster (the child
/// owns its connection; a per-node master would leak sockets per job), fail
/// fast instead of prompting (a rung probe must never hang on interactive
/// auth — a cluster that needs it reads as "rung unavailable" for now).
fn node_ssh_base(host: &str, route: &Route) -> Command {
    let mut c = node_leg(host);
    c.arg("-o")
        .arg(format!("ProxyCommand={}", node_proxy_command(host, route)));
    c
}

/// What every node leg's ssh carries, whatever its first leg is (a `-W`
/// ProxyCommand over the master here, a relay-carried hop in
/// `transport::relay_node_ssh`): its own connection, no prompt, the host-key
/// policy, the MAC option and the liveness bounds. A new option for the node
/// leg goes here, once, for both transports.
pub(crate) fn node_leg(host: &str) -> Command {
    let mut c = transport_command("ssh");
    c.env(ASKPASS_ALIAS_ENV, host);
    c.args(["-o", "ControlPath=none", "-o", "BatchMode=yes"]);
    c.args(host_key_opts(host));
    c.args(mac_opts(host));
    c.args([
        "-o",
        "ConnectTimeout=15",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
    ]);
    c
}

/// `user@node` for the direct node leg: node hostnames don't match the
/// user's `Host <alias>` config stanza, so the alias's resolved username
/// must be carried explicitly (found live: the node leg went out under the
/// LOCAL username). `ssh -G` resolves config locally — no connection.
async fn node_target(host: &str, node: &str) -> String {
    let mut cmd = transport_command("ssh");
    cmd.env(ASKPASS_ALIAS_ENV, host).arg("-G").arg(host);
    let user = match output_bounded(&mut cmd, 15, "ssh -G").await {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("user ").map(|u| u.trim().to_string())),
        _ => None,
    };
    match user {
        Some(user) if !user.is_empty() => format!("{user}@{node}"),
        _ => node.to_string(),
    }
}

async fn spawn_direct_node_tunnel(
    host: &str,
    route: &Route,
    node: &str,
    local: u16,
    remote: u16,
) -> anyhow::Result<Forward> {
    transport::forward(
        host,
        route,
        local,
        node,
        remote,
        false,
        "direct node tunnel",
    )
    .await
}

/// Build the tunnel to a workspace job's daemon: the direct forward, then
/// ssh into the node, else an honest error. The arbiter on every rung is
/// `tunnel_proven`: an authed 200 through OUR forward, from a child that is
/// still running afterwards (or that delegated the forward to the
/// ControlMaster and exited 0 — the direct rung whenever a master is up) — a
/// forward that binds but can't reach the daemon, answers with the wrong
/// daemon, or dies right after answering is a failure, not a success.
pub async fn connect_compute_node(
    host: &str,
    node: &str,
    job_id: &str,
    port: u16,
    token: &str,
) -> anyhow::Result<ComputeTunnel> {
    anyhow::ensure!(!node.is_empty(), "job {job_id} has no node yet (queued?)");
    anyhow::ensure!(
        valid_node_name(node),
        "job {job_id}'s node name {node:?} is not a plain host name"
    );
    // One read of the login alias's route for the whole ladder: every rung's
    // forward registers on that master, and every cancel (and the tunnel's
    // own close) must reach the same one even if a login reconnect re-routes
    // the alias meanwhile.
    let route = route_of(host);
    let mk = |local_port, rung, master_forward, child| ComputeTunnel {
        host: host.to_string(),
        node: node.to_string(),
        job_id: job_id.to_string(),
        local_port,
        port,
        token: token.to_string(),
        rung,
        master_forward,
        route: route.clone(),
        child,
    };

    learn_ssh_config(host).await;

    // Direct — the login master forwards to the node's port. Always cancelled
    // on close, delegated or not: the mux client may hand the forward to the
    // master just after the probe answers, and a cancel the master doesn't
    // hold is a no-op it answers locally. A failed attempt cancels a forward
    // it delegated (`prove_forward`), or the master keeps the local listener.
    let local = pick_local_port(None, port)?;
    let spec = format!("{local}:{node}:{port}");
    match spawn_direct_node_tunnel(host, &route, node, local, port).await {
        Ok(forward) => {
            match prove_forward(host, &route, local, &spec, forward, token, 15, 15).await {
                Ok((child, _)) => {
                    tracing::info!(%node, %job_id, "workspace job tunnel up (direct)");
                    return Ok(mk(local, ComputeRung::Direct, Some(spec.clone()), child));
                }
                Err(err) => tracing::info!(%node, %err, "direct forward unavailable"),
            }
        }
        Err(err) => tracing::info!(%node, %err, "direct forward spawn failed"),
    }

    // SshAdopt — laptop ssh end-to-end to the node.
    let target = node_target(host, node).await;
    let local = pick_local_port(None, port)?;
    match transport::node_forward(host, &route, node, &target, local, port).await {
        Ok(mut forward) => match wait_for_port(local, &mut forward.child, 15).await {
            Ok(mux) => {
                if tunnel_proven(local, token, 10, mux, &mut forward.child)
                    .await
                    .is_some()
                {
                    tracing::info!(%node, %job_id, "workspace job tunnel up (ssh into the node)");
                    return Ok(mk(local, ComputeRung::SshAdopt, None, forward.child));
                }
                forward.child.kill().await.ok();
                tracing::info!(%node, "ssh into the node forwarded but the job's daemon did not answer");
            }
            Err(err) => tracing::info!(%node, %err, "ssh into the node unavailable"),
        },
        Err(err) => tracing::info!(%node, %err, "ssh into the node spawn failed"),
    }

    bail!(
        "can't reach compute nodes on this cluster from here: neither a forward through the \
         login node to {node}:{port} nor ssh into {node} reached the workspace's chimaera — \
         the job keeps running"
    )
}

/// The compute-rung arbiter: poll [`http_alive_authed`] until
/// `deadline_secs` (the LOCAL listener accepts immediately, but the path
/// behind it — the chained rung's login-resident relay especially — takes
/// seconds to establish; a single-shot probe reads "still handshaking" as
/// "not supported", found live), then confirm the ssh child ITSELF is still
/// running. The second check closes a live-found race: a chained relay
/// whose login-side bind clashed can die (ExitOnForwardFailure) moments
/// AFTER a stale relay on the same port answered the probe for it.
///
/// Returns the effective mux ownership on success. `wait_for_port` can observe
/// the listener in the tiny interval before the mux client exits 0; a
/// successful exit after the authenticated answer therefore upgrades the
/// result to delegated instead of falsely rejecting a healthy forward.
async fn tunnel_proven(
    port: u16,
    token: &str,
    deadline_secs: u64,
    mux: bool,
    child: &mut transport::ForwardChild,
) -> Option<bool> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(deadline_secs);
    loop {
        if http_alive_authed(port, token).await {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    match child.try_wait() {
        Ok(None) => Some(mux),
        // A direct `ssh -N` never exits successfully while it owns a live
        // forward. Success here means the ControlMaster accepted ownership,
        // even if `wait_for_port` saw the listener a scheduling tick first.
        Ok(Some(status)) if status.success() => Some(true),
        Ok(Some(_)) | Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The only test that sets the process-wide value: a name nothing else
    /// reads, so the other tests' children are unaffected.
    #[test]
    fn every_ssh_and_scp_child_gets_the_child_env() {
        let key = std::ffi::OsString::from("CHIMAERA_TEST_SSH_CHILD_ENV");
        assert!(set_ssh_child_env(vec![(key.clone(), "on".into())]));
        assert!(!set_ssh_child_env(Vec::new()), "set once");
        for program in ["ssh", "scp"] {
            let cmd = transport_command(program);
            let got = cmd
                .as_std()
                .get_envs()
                .find(|(k, _)| *k == key.as_os_str())
                .and_then(|(_, v)| v);
            assert_eq!(got, Some(std::ffi::OsStr::new("on")), "{program}");
        }
    }

    #[test]
    fn a_tunnel_port_is_never_one_held_on_ipv6_loopback() {
        // Something holds a port on [::1] only (where browsers look first for
        // `*.localhost`): it is not offered as a tunnel's local end.
        let Ok(held) = std::net::TcpListener::bind(("::1", 0)) else {
            return; // no IPv6 loopback on this host
        };
        let port = held.local_addr().unwrap().port();
        assert!(!super::loopback_free(port));
        assert!(!super::v6_loopback_free(port));
        let picked = super::ephemeral_port().unwrap();
        assert_ne!(picked, port);
        assert!(super::loopback_free(picked));
        // Asked for by name, it is refused rather than half-held.
        assert!(pick_local_port(Some(port), 1).is_err());
    }

    /// The probe and start-wait frame the manifest on BOTH sides and print
    /// the pid they tested: noise around the frame (an echoing ~/.bashrc) is
    /// ignored, a cut-off frame, a pid that disagrees with the manifest, or a
    /// missing verdict is an error — never a silent "dead" that would start a
    /// second daemon — and a corrupt manifest is a fresh start only when
    /// nothing was found alive in it.
    #[test]
    fn probe_output_is_parsed_strictly_between_markers() {
        let manifest = serde_json::to_string_pretty(&fake_manifest(Some("b.1"), 42)).unwrap();
        let framed = |trailer: &str| {
            format!(
                "noise from ~/.bashrc\n{MANIFEST_BEGIN}\n{manifest}\n{MANIFEST_END}\n{trailer}more noise\n"
            )
        };
        let p = parse_probe_output(&framed("pid=42\nalive\n"))
            .unwrap()
            .expect("manifest");
        assert_eq!(p.manifest.pid, 42);
        assert!(p.alive);
        assert!(
            p.here(),
            "a host that doesn't name its node is taken at its word"
        );
        let p = parse_probe_output(&framed("pid=42\ndead\n"))
            .unwrap()
            .expect("manifest");
        assert!(!p.alive);
        // The node trailer: the fake manifest was written on "host".
        let p = parse_probe_output(&framed("pid=42\nnode=HOST\nhost=host\ndns=same\nalive\n"))
            .unwrap()
            .expect("manifest");
        assert!(p.here(), "node names are case-insensitive");
        assert_eq!(p.manifest_node_resolves, None);
        let p = parse_probe_output(&framed("pid=42\nnode=ln02\nhost=host\ndns=gone\ndead\n"))
            .unwrap()
            .expect("manifest");
        assert!(!p.here(), "written on another node");
        assert_eq!(p.node, "ln02");
        assert_eq!(p.manifest_node_resolves, Some(false));
        let p = parse_probe_output(&framed(
            "pid=42\nnode=ln02\nhost=host\ndns=found 10.0.0.1 fe80::1%eth0 ::1\ndead\n",
        ))
        .unwrap()
        .expect("manifest");
        assert_eq!(p.manifest_node_resolves, Some(true));
        assert_eq!(
            p.manifest_node_addrs,
            vec![
                "10.0.0.1".parse::<std::net::IpAddr>().unwrap(),
                "::1".parse().unwrap()
            ],
            "numeric addresses; a scoped link-local is skipped"
        );
        let p = parse_probe_output(&framed("pid=42\nnode=ln02\nhost=host\ndns=unknown\ndead\n"))
            .unwrap()
            .expect("manifest");
        assert_eq!(p.manifest_node_resolves, None);
        assert!(
            parse_probe_output(&framed("pid=42\nnode=ln02\nhost=other\ndns=gone\ndead\n")).is_err(),
            "the resolver was asked about a name serde doesn't see — never a \"gone\" for it"
        );
        assert!(
            parse_probe_output("only noise\n").unwrap().is_none(),
            "no begin marker = no manifest"
        );
        assert!(
            parse_probe_output(&format!("{MANIFEST_BEGIN}\n{manifest}\n")).is_err(),
            "cut off before the end marker"
        );
        assert!(
            parse_probe_output(&framed("pid=43\nalive\n")).is_err(),
            "sed and serde disagree on the pid"
        );
        assert!(
            parse_probe_output(&framed("pid=\ndead\n")).is_err(),
            "sed found no pid"
        );
        assert!(
            parse_probe_output(&framed("pid=42\n")).is_err(),
            "no verdict"
        );
        let corrupt =
            |trailer: &str| format!("{MANIFEST_BEGIN}\n{{not json\n{MANIFEST_END}\n{trailer}");
        assert!(
            parse_probe_output(&corrupt("pid=\ndead\n"))
                .unwrap()
                .is_none(),
            "a corrupt manifest with nothing alive is a fresh start"
        );
        assert!(
            parse_probe_output(&corrupt("pid=42\nalive\n")).is_err(),
            "a corrupt manifest with a live pid is never a fresh start"
        );
        assert!(
            parse_probe_output(&corrupt("pid=42\nnode=ln02\nhost=ln01\ndns=found\ndead\n"))
                .is_err(),
            "nor one another node wrote — its pid was never tested there"
        );
        assert!(
            parse_probe_output(&corrupt("pid=42\nnode=ln01\nhost=ln01\ndns=same\ndead\n"))
                .unwrap()
                .is_none(),
            "a corrupt manifest this node wrote, nothing alive: a fresh start"
        );
        assert_eq!(
            parse_start_wait_output(&framed("pid=42\n")).unwrap().pid,
            42
        );
        assert!(parse_start_wait_output("nothing\n").is_err());
        assert!(parse_start_wait_output(&framed("pid=7\n")).is_err());
    }

    /// The remote pid and node-name extraction is a `sed` over the manifest;
    /// pin both patterns against serde's real pretty AND compact renderings
    /// with the host's own sed (BSD on macOS, GNU on Linux — both POSIX), so
    /// a renderer change can never silently make every daemon look dead, or
    /// every manifest look like another node's.
    #[cfg(unix)]
    #[test]
    fn manifest_pid_sed_matches_serde_pretty_and_compact() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-remote-pid-sed-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = fake_manifest(Some("b.1"), 4242);
        // The pattern takes the FIRST "pid" line: the real Manifest must stay
        // flat, or a nested pid would be picked instead of the daemon's.
        let pretty = serde_json::to_string_pretty(&manifest).unwrap();
        assert_eq!(
            pretty.lines().filter(|l| l.contains("\"pid\"")).count(),
            1,
            "Manifest must stay flat — a nested pid would be picked first:\n{pretty}"
        );
        for (name, text) in [
            (
                "pretty.json",
                serde_json::to_string_pretty(&manifest).unwrap(),
            ),
            ("compact.json", serde_json::to_string(&manifest).unwrap()),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("f={}; {SH_MANIFEST_PID}", path.display()))
                .output()
                .expect("run sh");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                "4242",
                "{name}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("f={}; {SH_MANIFEST_HOSTNAME}", path.display()))
                .output()
                .expect("run sh");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                manifest.hostname,
                "{name}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The LOGIN shells the wrapped remote commands get run through here —
    /// sshd hands `ssh host <cmd>` to `$SHELL -c`, so the tests do the same.
    /// The POSIX ones (`sh`: bash-in-POSIX-mode on macOS, dash on Debian CI;
    /// `dash` itself, the strictest), `bash`/`zsh`, and the hostile ones —
    /// `tcsh` (ships with macOS) and `fish` when installed — which read none
    /// of the script's syntax and reach it only through `sh_wrap`. Absent
    /// shells skip.
    #[cfg(unix)]
    fn login_shells() -> Vec<&'static str> {
        ["sh", "dash", "bash", "zsh", "tcsh", "fish"]
            .into_iter()
            .filter(|shell| {
                std::process::Command::new(shell)
                    .args(["-c", "true"])
                    .output()
                    .is_ok_and(|out| out.status.success())
            })
            .collect()
    }

    /// Run `script` exactly as a remote would: wrapped by `sh_wrap`, handed
    /// to `shell -c` the way sshd hands a command to the login shell.
    #[cfg(unix)]
    fn run_script(shell: &str, script: &str) -> std::process::Output {
        std::process::Command::new(shell)
            .args(["-c", &sh_wrap(script)])
            .output()
            .expect("spawn shell")
    }

    /// The relay's bootstrap is the one command line a relay connection
    /// hands the account's login shell, so it runs under each of them too
    /// (tcsh and fish read none of its syntax and reach it only through
    /// `sh_wrap`), behind a profile that prints first: a banner, and a line
    /// with no newline of its own. The marked lines are found past both,
    /// and the bytes after them are left for the relay.
    #[cfg(unix)]
    #[tokio::test]
    async fn relay_bootstrap_runs_under_every_login_shell_behind_a_noisy_profile() {
        use relay::bootstrap::{self, Step};
        use tokio::io::AsyncReadExt;
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-relay-shells-{}",
            std::process::id()
        ));
        // A stand-in chimaera: answers the probe, and as the "relay" echoes
        // one line of its stdin.
        let fake = format!(
            "#!/bin/sh\nif [ \"$2\" = --probe ]; then echo '{}'; exit 0; fi\n\
             IFS= read -r line; echo \"relay got:$line\"\n",
            bootstrap::probe_line()
        );
        // The relay's line goes in only after `ready`, as the client sends it.
        let run = |shell: &str, line: &str, binary: &[u8], relay: &[u8]| -> Vec<u8> {
            let mut cmd = std::process::Command::new(shell);
            cmd.args(["-c", line]);
            bootstrap::run_like_the_client(cmd, binary, relay)
        };
        for shell in login_shells() {
            let _ = std::fs::remove_dir_all(&dir);
            let bin = dir.join("bin").join("chimaera");
            // What sshd hands the login shell, after what its profile says.
            let line = format!(
                "echo 'Welcome to login.example.edu'; printf 'quota 3 of 9 used'; {}",
                sh_wrap(&bootstrap::script(bin.to_str().unwrap()))
            );

            // Nothing installed: it asks, takes the binary from stdin, and
            // installs it as the binary itself.
            let mut stdin = format!("{}\n", fake.len()).into_bytes();
            stdin.extend_from_slice(fake.as_bytes());
            let out = run(shell, &line, &stdin, b"first\n");
            let said = String::from_utf8_lossy(&out).into_owned();
            let mut reader = tokio::io::BufReader::new(&out[..]);
            assert!(
                matches!(
                    bootstrap::next_step(&mut reader).await,
                    Ok(Step::Need { beside: false, .. })
                ),
                "{shell}: {said}"
            );
            assert_eq!(
                bootstrap::next_step(&mut reader).await,
                Ok(Step::Ready),
                "{shell}: {said}"
            );
            let mut rest = String::new();
            reader.read_to_string(&mut rest).await.unwrap();
            assert_eq!(rest, "relay got:first\n", "{shell}: {said}");
            assert_eq!(std::fs::read_to_string(&bin).unwrap(), fake, "{shell}");

            // Installed: it is run as it is, and nothing is asked for.
            let out = run(shell, &line, b"", b"second\n");
            let said = String::from_utf8_lossy(&out).into_owned();
            let mut reader = tokio::io::BufReader::new(&out[..]);
            assert_eq!(
                bootstrap::next_step(&mut reader).await,
                Ok(Step::Ready),
                "{shell}: {said}"
            );
            let mut rest = String::new();
            reader.read_to_string(&mut rest).await.unwrap();
            assert_eq!(rest, "relay got:second\n", "{shell}: {said}");
        }
    }

    /// `sh_wrap`'s quoting is the one form every login shell reads the same:
    /// a script full of single quotes, double quotes, `$(…)`, `$((…))`,
    /// backslashes, and a `!` (csh history expansion — `tcsh -c "sh -c 'echo
    /// hello!world'"` dies with "Event not found") must reach `sh`
    /// byte-for-byte through each of them, tcsh and fish included.
    /// The scheduler check finds Slurm by walking the LOGIN shell's PATH —
    /// tools that exist only on a profile-managed PATH count, a partial
    /// toolset doesn't — and reports the submit command's directory. It runs
    /// under every login shell a cluster account may have (tcsh refuses
    /// `-lc`, so its PATH comes from `sh -l` / the shell itself).
    #[cfg(unix)]
    #[test]
    fn scheduler_check_walks_the_login_path_under_every_shell() {
        use std::os::unix::fs::PermissionsExt;
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-sched-{}",
            std::process::id()
        ));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let tool = |name: &str| {
            let p = bin.join(name);
            std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        for t in ["sbatch", "squeue", "scancel"] {
            tool(t);
        }
        let run = |shell: &str| {
            let path = format!("{}:/usr/bin:/bin", bin.display());
            let out = std::process::Command::new(shell)
                .args(["-c", &sh_wrap(&sh_scheduler())])
                .env("PATH", &path)
                .env("SHELL", "/nonexistent-shell")
                .env("HOME", &dir)
                .output()
                .expect("spawn shell");
            parse_scheduler_line(&String::from_utf8_lossy(&out.stdout))
        };
        for shell in login_shells() {
            let info = run(shell).expect("a verdict line");
            assert_eq!(info.kind, Scheduler::None, "{shell}: sinfo is missing");
        }
        tool("sinfo");
        for shell in login_shells() {
            let info = run(shell).expect("a verdict line");
            assert_eq!(info.kind, Scheduler::Slurm, "{shell}");
            assert_eq!(info.bindir, bin.display().to_string(), "{shell}");
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(
            parse_scheduler_line("noise\n---chimaera-sched--- slurm /opt/x;rm\n"),
            Some(SchedulerInfo {
                kind: Scheduler::Slurm,
                bindir: String::new()
            }),
            "a dir that isn't a plain path is dropped, never spliced into a later PATH"
        );
        assert_eq!(parse_scheduler_line("no verdict here"), None);
    }

    #[cfg(unix)]
    #[test]
    fn sh_wrap_survives_every_login_shell() {
        let script =
            r#"printf '%s\n' "a'b" 'c"d' $((1+2)) "$(printf '%s' '\(x\)')" '\1' hello!world"#;
        let shells = login_shells();
        // macOS ships tcsh: the hostile-login-shell case must really run here,
        // not silently skip.
        #[cfg(target_os = "macos")]
        assert!(shells.contains(&"tcsh"), "{shells:?}");
        for shell in shells {
            let out = run_script(shell, script);
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                "a'b\nc\"d\n3\n\\(x\\)\n\\1\nhello!world\n",
                "{shell}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// A pid that is certainly not alive: a child already reaped.
    #[cfg(unix)]
    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    /// Spawn `cmd` detached from this process (backgrounded by a throwaway
    /// shell that exits at once), returning its pid. The stop script's
    /// `kill -0` must see the process VANISH after SIGTERM, which a direct
    /// child of the test process never does — it lingers as a zombie until
    /// reaped. Orphaning it to init mirrors the daemon's setsid'd lifetime.
    #[cfg(unix)]
    fn spawn_orphan(cmd: &str) -> u32 {
        // The orphan must not inherit the pipe `output()` waits on, or the
        // throwaway shell's exit is invisible until the orphan itself ends.
        let out = std::process::Command::new("sh")
            .args(["-c", &format!("{cmd} >/dev/null 2>&1 </dev/null & echo $!")])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .expect("pid")
    }

    /// A manifest written on THIS machine, as the daemon here would.
    #[cfg(unix)]
    fn write_manifest(path: &Path, pid: u32) {
        write_manifest_on(path, pid, &uname_n());
    }

    /// A manifest as the daemon on `node` would have written it.
    #[cfg(unix)]
    fn write_manifest_on(path: &Path, pid: u32, node: &str) {
        let manifest = Manifest {
            hostname: node.to_string(),
            ..fake_manifest(Some("b.1"), pid)
        };
        std::fs::write(path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    }

    /// `uname -n` — what the remote scripts compare a manifest against. The
    /// daemon records `gethostname(2)`; the two must agree on one machine.
    #[cfg(unix)]
    fn uname_n() -> String {
        let out = std::process::Command::new("uname")
            .arg("-n")
            .output()
            .unwrap();
        let node = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(
            Some(node.clone()),
            chimaera_core::this_node(),
            "uname -n vs gethostname"
        );
        node
    }

    /// The resolver control in the probe: a node that can't resolve its own
    /// name never answers `found`/`gone` (CI sandboxes may lack a self entry).
    #[cfg(unix)]
    fn own_name_resolves() -> bool {
        use std::net::ToSocketAddrs;
        (uname_n().as_str(), 22).to_socket_addrs().is_ok()
    }

    #[cfg(unix)]
    fn perl_available() -> bool {
        std::process::Command::new("perl")
            .args(["-MSocket=:addrinfo", "-e", "exit 0"])
            .output()
            .is_ok_and(|out| out.status.success())
    }

    /// The one-exec probe command through every login shell, against real
    /// files and pids: alive (this test process), dead (a reaped child), and
    /// absent (no manifest → nothing printed, exit 0).
    #[cfg(unix)]
    #[test]
    fn probe_script_runs_under_every_login_shell() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-probe-script-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("manifest.json");
        let script = probe_script(&path.display().to_string());
        for shell in login_shells() {
            write_manifest(&path, std::process::id());
            let out = run_script(shell, &script);
            assert!(
                out.status.success(),
                "{shell}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let p = parse_probe_output(&String::from_utf8_lossy(&out.stdout))
                .unwrap()
                .expect("manifest");
            assert_eq!(p.manifest.pid, std::process::id());
            assert!(p.alive, "{shell}: this process is alive");
            assert_eq!(p.node, uname_n(), "{shell}: the probe names its node");
            assert!(p.here(), "{shell}: written on this node");
            assert_eq!(
                p.manifest_node_resolves, None,
                "{shell}: no lookup when local"
            );

            write_manifest(&path, dead_pid());
            let out = run_script(shell, &script);
            let p = parse_probe_output(&String::from_utf8_lossy(&out.stdout))
                .unwrap()
                .expect("manifest");
            assert!(!p.alive, "{shell}: a reaped pid is dead");

            // Another node's record: its pid (alive HERE — this process) is
            // not the daemon's liveness, and its name is looked up.
            write_manifest_on(&path, std::process::id(), "localhost");
            let out = run_script(shell, &script);
            let p = parse_probe_output(&String::from_utf8_lossy(&out.stdout))
                .unwrap()
                .expect("manifest");
            assert!(!p.here(), "{shell}: written on another node");
            if perl_available() && own_name_resolves() {
                assert_eq!(
                    p.manifest_node_resolves,
                    Some(true),
                    "{shell}: localhost resolves"
                );
                assert!(
                    !p.manifest_node_addrs.is_empty(),
                    "{shell}: with its addresses"
                );
            }
            write_manifest_on(&path, dead_pid(), "chimaera-gone-node.invalid");
            let out = run_script(shell, &script);
            let p = parse_probe_output(&String::from_utf8_lossy(&out.stdout))
                .unwrap()
                .expect("manifest");
            assert!(!p.here());
            // `.invalid` never resolves (RFC 2606); only a resolver that
            // couldn't answer at all may leave it unknown — never "found".
            assert_ne!(p.manifest_node_resolves, Some(true), "{shell}");

            std::fs::remove_file(&path).unwrap();
            let out = run_script(shell, &script);
            assert!(out.status.success(), "{shell}: absent manifest exits 0");
            assert!(parse_probe_output(&String::from_utf8_lossy(&out.stdout))
                .unwrap()
                .is_none());
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The start-wait command through every login shell: prints the manifest
    /// as soon as one appears with a live pid (written mid-loop here, so the
    /// sleep path is exercised) and exits 1 at the deadline otherwise.
    #[cfg(unix)]
    #[test]
    fn start_wait_script_runs_under_every_login_shell() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-start-script-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("manifest.json");
        for shell in login_shells() {
            std::fs::remove_file(&path).ok();
            let child = std::process::Command::new(shell)
                .args([
                    "-c",
                    &sh_wrap(&start_wait_script(&path.display().to_string(), 6)),
                ])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            std::thread::sleep(Duration::from_millis(700));
            write_manifest(&path, std::process::id());
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{shell}: manifest appeared in time");
            let m = parse_start_wait_output(&String::from_utf8_lossy(&out.stdout)).unwrap();
            assert_eq!(m.pid, std::process::id());

            // A manifest whose pid is dead never satisfies the loop.
            write_manifest(&path, dead_pid());
            let out = run_script(shell, &start_wait_script(&path.display().to_string(), 2));
            assert_eq!(
                out.status.code(),
                Some(1),
                "{shell}: a dead pid must time out"
            );

            // Nor does another node's record, even when its pid happens to
            // be alive here: that is the file a fresh start replaces, not
            // the daemon it started.
            write_manifest_on(&path, std::process::id(), "other-login-node");
            let out = run_script(shell, &start_wait_script(&path.display().to_string(), 2));
            assert_eq!(
                out.status.code(),
                Some(1),
                "{shell}: another node's manifest must time out"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The stop command through every login shell: SIGTERM ends a cooperative
    /// process (exit 0); one that ignores SIGTERM reaches the deadline and
    /// reports the distinct still-alive code — never SIGKILL; a dead pid
    /// reports the signal failure.
    #[cfg(unix)]
    #[test]
    fn stop_script_runs_under_every_login_shell() {
        for shell in login_shells() {
            let victim = spawn_orphan("sleep 30");
            let out = run_script(shell, &stop_script(victim, 6));
            assert!(
                out.status.success(),
                "{shell}: {}",
                String::from_utf8_lossy(&out.stderr)
            );

            // `exec` keeps the pid: the ignored disposition survives into sleep.
            let stubborn = spawn_orphan("sh -c 'trap \"\" TERM; exec sleep 30'");
            std::thread::sleep(Duration::from_millis(200));
            let out = run_script(shell, &stop_script(stubborn, 2));
            assert_eq!(
                out.status.code(),
                Some(STOP_STILL_ALIVE_EXIT),
                "{shell}: still alive after the deadline"
            );
            let _ = run_script("sh", &format!("kill -9 {stubborn}"));

            let out = run_script(shell, &stop_script(dead_pid(), 2));
            assert_eq!(
                out.status.code(),
                Some(STOP_SIGNAL_FAILED_EXIT),
                "{shell}: SIGTERM to a dead pid fails"
            );
        }
    }

    /// A remote with no `sleep` at all must not spin through its tick budget
    /// in milliseconds and fabricate "still running" / "did not start": both
    /// wait loops exit the distinct no-sleep code instead. Run with a PATH
    /// holding only `sh`, so `sleep` (external) is missing while `sh -c`
    /// still resolves.
    #[cfg(unix)]
    #[test]
    fn wait_loops_report_a_missing_sleep_instead_of_spinning() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-no-sleep-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink("/bin/sh", dir.join("sh")).ok();
        let run = |script: &str| {
            std::process::Command::new("/bin/sh")
                .env("PATH", &dir)
                .args(["-c", &sh_wrap(script)])
                .output()
                .unwrap()
        };
        let stubborn = spawn_orphan("sh -c 'trap \"\" TERM; exec sleep 30'");
        std::thread::sleep(Duration::from_millis(200));
        let out = run(&stop_script(stubborn, 20));
        assert_eq!(
            out.status.code(),
            Some(NO_SLEEP_EXIT),
            "stop: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let _ = run_script("sh", &format!("kill -9 {stubborn}"));
        let out = run(&start_wait_script(
            &dir.join("absent.json").display().to_string(),
            30,
        ));
        assert_eq!(
            out.status.code(),
            Some(NO_SLEEP_EXIT),
            "start wait: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn child_stream_reader_fails_at_byte_cap() {
        let err = read_bounded(tokio::io::repeat(b'x'), 32, "test")
            .await
            .expect_err("infinite output must hit the byte ceiling");
        assert!(err.to_string().contains("32-byte limit"), "{err:#}");
    }

    /// Every ssh/scp call must carry the ControlMaster trio (so one auth
    /// covers the whole session; socket path uses ssh's short `%C` token),
    /// the trust-on-first-use host-key policy that lets a fresh install reach
    /// a never-seen host with no tty, and the liveness bounds that keep a
    /// dead link (laptop sleep) from leaving zombie masters and forwards.
    /// A deep isolated CHIMAERA_HOME (the dev app) must not blow the ~104-byte
    /// unix-socket path limit: the socket falls back to a short /tmp dir keyed
    /// by the home, still ending in `/cm` (so `…/cm/%C` holds), and distinct
    /// homes never collide (a dev master never rides the real app's).
    #[cfg(unix)]
    #[test]
    fn control_dir_stays_under_sun_path_for_a_deep_home() {
        use std::path::Path;
        // Normal home: unchanged — data_dir/cm.
        let normal = control_dir(Path::new("/Users/x/.chimaera"));
        assert!(
            normal.to_string_lossy().ends_with("/.chimaera/cm"),
            "{}",
            normal.display()
        );

        // Deep isolated home (a worktree CHIMAERA_HOME) overshoots → /tmp fallback.
        let deep = control_dir(Path::new(
            "/Users/martinkjellberg/dev/chimaera/.claude/worktrees/magical-colden-00b63c/.chimaera-dev-app/data",
        ));
        assert!(deep.starts_with("/tmp/"), "{}", deep.display());
        assert!(deep.ends_with("cm"), "{}", deep.display());
        // dir + '/' + the 40-char %C expansion + OpenSSH's temporary suffix
        // must clear the ~104-byte cap.
        assert!(
            deep.as_os_str().len() + 1 + 40 + 1 + 16 <= 104,
            "{}",
            deep.display()
        );
        // A different deep home resolves to a different socket dir.
        let other = control_dir(Path::new(
            "/Users/martinkjellberg/dev/chimaera/.claude/worktrees/some-other-worktree-abcdef/.chimaera-dev-app/data",
        ));
        assert_ne!(other, deep);

        // The isolated native app's normal state dir is shorter than a deep
        // worktree but still too long once OpenSSH's temporary suffix is
        // included.
        let app_home = control_dir(Path::new(
            "/Users/martinkjellberg/.chimaera-dev-app/chimaera/data",
        ));
        assert!(app_home.starts_with("/tmp/"), "{}", app_home.display());
        assert!(
            app_home.as_os_str().len() + 1 + 40 + 1 + 16 <= 104,
            "{}",
            app_home.display()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_ssh_opts_never_multiplex() {
        let opts = ssh_opts("cluster");
        assert_eq!(
            &opts[..4],
            ["-o", "ControlMaster=no", "-o", "ControlPath=none"]
        );
        assert!(
            !opts
                .iter()
                .any(|o| o.contains("ControlPersist") || o.contains("ControlMaster=auto")),
            "{opts:?}"
        );
        assert_eq!(control_path(), "none");
    }

    /// What OpenSSH_for_Windows 9.5p2 offers by default, as its `ssh -G`
    /// prints it.
    const DEFAULT_MACS: &str = "umac-64-etm@openssh.com,umac-128-etm@openssh.com,\
        hmac-sha2-256-etm@openssh.com,hmac-sha2-512-etm@openssh.com,umac-64@openssh.com,\
        umac-128@openssh.com,hmac-sha2-256,hmac-sha2-512";

    #[test]
    fn the_mac_option_drops_only_what_the_windows_client_gets_wrong() {
        // Not learned: out of ssh's default list.
        assert_eq!(
            mac_option(None).as_deref(),
            Some("MACs=-umac-128-etm@openssh.com,umac-128@openssh.com")
        );
        // Learned: the same list, in the same order, without the two.
        assert_eq!(
            mac_option(Some(DEFAULT_MACS)).as_deref(),
            Some(
                "MACs=umac-64-etm@openssh.com,hmac-sha2-256-etm@openssh.com,\
                 hmac-sha2-512-etm@openssh.com,umac-64@openssh.com,hmac-sha2-256,hmac-sha2-512"
            )
        );
        // The user's own list: kept when it is already clear of them …
        assert_eq!(
            mac_option(Some("hmac-sha2-512,hmac-sha2-256-etm@openssh.com")),
            None
        );
        // … trimmed, order kept, when it is not …
        assert_eq!(
            mac_option(Some("umac-128@openssh.com, hmac-sha2-512,hmac-sha2-256")).as_deref(),
            Some("MACs=hmac-sha2-512,hmac-sha2-256")
        );
        // … and left alone when nothing else is in it.
        assert_eq!(mac_option(Some("umac-128-etm@openssh.com")), None);
        assert_eq!(mac_option(Some("")), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn only_windows_gets_a_mac_option() {
        assert!(mac_opts("never-learned.example.edu").is_empty());
        assert!(!ssh_opts("never-learned.example.edu")
            .iter()
            .any(|opt| opt.starts_with("MACs")));
    }

    #[cfg(windows)]
    #[test]
    fn every_windows_ssh_carries_the_mac_option() {
        let args = |command: &Command| -> Vec<String> {
            command
                .as_std()
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        let follows_o = |argv: &[String], option: &str| {
            argv.windows(2)
                .any(|pair| pair[0] == "-o" && pair[1] == option)
        };
        let removed = "MACs=-umac-128-etm@openssh.com,umac-128@openssh.com";
        let host = "never-learned-macs.example.edu";
        assert!(follows_o(&ssh_opts(host), removed), "{:?}", ssh_opts(host));
        assert!(follows_o(&args(&ssh_base(host)), removed));
        assert!(follows_o(&args(&scp_cmd(host)), removed));
        assert!(follows_o(&interactive_ssh_argv(host), removed));
        assert!(follows_o(
            &args(&node_ssh_base(host, &Route::Alias)),
            removed
        ));
        // The relay rung's node ssh: the same node leg, another first leg.
        assert!(follows_o(
            &args(&transport::relay_node_ssh(
                host,
                40000,
                "node1",
                "40001:127.0.0.1:40002",
                "user@node1"
            )),
            removed
        ));
        // The inner ssh of a ProxyCommand is one more client.
        assert!(
            master_proxy_command(host, None).contains(&format!("\"{removed}\"")),
            "{}",
            master_proxy_command(host, None)
        );

        // Learned from `ssh -G`: the host's own list, minus the two.
        let learned = "learned-macs.example.edu";
        HOST_MACS
            .lock()
            .unwrap()
            .insert(learned.to_string(), DEFAULT_MACS.to_string());
        let opts = ssh_opts(learned);
        let option = opts
            .iter()
            .find(|opt| opt.starts_with("MACs="))
            .expect("a MACs option");
        assert!(option.starts_with("MACs=umac-64-etm@openssh.com,hmac-sha2-256-etm"));
        assert!(!option.contains("umac-128"), "{option}");

        // A list of the user's that is already clear: not a word from us.
        let own = "own-macs.example.edu";
        HOST_MACS
            .lock()
            .unwrap()
            .insert(own.to_string(), "hmac-sha2-512".to_string());
        assert!(!ssh_opts(own).iter().any(|opt| opt.starts_with("MACs")));
    }

    #[cfg(windows)]
    #[test]
    fn windows_proxy_command_quotes_for_cmd() {
        let proxy = master_proxy_command("pool", None);
        assert!(proxy.ends_with(r#"-W %h:%p "pool""#), "{proxy}");
        // cmd.exe metacharacters cannot be escaped: the rung fails closed.
        assert!(master_proxy_command("a&b", None).ends_with("-W %h:%p chimaera-invalid-alias"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_mux_control_operations_find_nothing() {
        assert!(!clear_wedged_master_via("cluster", &Route::Alias, 1).await);
        cancel_master_forward("cluster", &Route::Alias, "1:127.0.0.1:2").await;
    }

    #[cfg(unix)]
    #[test]
    fn ssh_opts_multiplex_and_accept_new_hosts() {
        let opts = ssh_opts("cluster");
        assert_eq!(opts[0], "-o");
        assert_eq!(opts[1], "ControlMaster=auto");
        assert_eq!(opts[2], "-o");
        assert!(opts[3].starts_with("ControlPath="), "{}", opts[3]);
        assert!(opts[3].ends_with("/cm/%C"), "{}", opts[3]);
        assert_eq!(opts[4], "-o");
        assert_eq!(opts[5], "ControlPersist=10m");
        assert_eq!(opts[6], "-o");
        assert_eq!(opts[7], "StrictHostKeyChecking=accept-new");
        assert_eq!(opts[8], "-o");
        assert_eq!(opts[9], "ConnectTimeout=15");
        assert_eq!(opts[10], "-o");
        assert_eq!(opts[11], "ServerAliveInterval=15");
        assert_eq!(opts[12], "-o");
        assert_eq!(opts[13], "ServerAliveCountMax=3");
        assert_eq!(opts[14], "-o");
        // The documented one-line revert if a fast-LAN flow ever regresses
        // (docs/design/perf-remote-plan.md R5) — pinned so dropping or reordering
        // it is a visible, deliberate change.
        assert_eq!(opts[15], "Compression=yes");
        assert_eq!(opts.len(), 16, "pin the whole option list");
    }

    #[test]
    fn ssh_and_scp_children_carry_their_askpass_alias() {
        fn alias(command: &Command) -> Option<String> {
            command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == ASKPASS_ALIAS_ENV)
                .and_then(|(_, value)| value)
                .map(|value| value.to_string_lossy().into_owned())
        }

        assert_eq!(alias(&ssh_base("cluster")), Some("cluster".into()));
        assert_eq!(alias(&scp_cmd("remote-2")), Some("remote-2".into()));
        assert_eq!(
            alias(&node_ssh_base("login.example.edu", &Route::Alias)),
            Some("login.example.edu".into())
        );
    }

    /// The fresh-port retry in the app keys off this downcast; if the tunnel
    /// errors stop carrying the marker, every failure would re-run the whole
    /// connect (and re-prompt 2FA).
    #[test]
    fn tunnel_phase_errors_downcast_through_anyhow() {
        let err: anyhow::Error = TunnelPhaseError("bind clash".into()).into();
        assert!(err.downcast_ref::<TunnelPhaseError>().is_some());
        assert_eq!(format!("{err}"), "bind clash");
        let other = anyhow::anyhow!("auth failed");
        assert!(other.downcast_ref::<TunnelPhaseError>().is_none());
    }

    /// The whole point of the HTTP probe: a listener that accepts but never
    /// answers (a dead ssh forward after laptop sleep looks exactly like
    /// this) is DOWN, while anything that answers HTTP is up. A bare TCP
    /// connect can't tell them apart — that regression made reconnect a
    /// silent no-op.
    #[tokio::test]
    async fn http_alive_requires_a_response_not_just_an_accept() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Accepts and holds the socket open, never writing: down.
        let silent = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let silent_port = silent.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = silent.accept().await {
                held.push(s); // keep it open so this mimics a live-but-dead forward
            }
        });
        assert!(
            !http_alive(silent_port).await,
            "accept-only listener must read as down"
        );

        // Answers any bytes with an HTTP status line: up (even a 401 proves
        // the daemon end-to-end).
        let http = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let http_port = http.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = http.accept().await {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n")
                    .await;
            }
        });
        assert!(
            http_alive(http_port).await,
            "an HTTP answer must read as up"
        );

        // Nothing listening at all: down.
        let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let free_port = free.local_addr().unwrap().port();
        drop(free);
        assert!(
            !http_alive(free_port).await,
            "closed port must read as down"
        );
    }

    #[tokio::test]
    async fn http_alive_authed_probes_health_with_endpoint_identity() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut chunk = [0u8; 512];
                    let n = stream.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..n]);
                    if request.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8(request).unwrap();
                assert!(
                    request.starts_with("GET /api/v1/health HTTP/1.1\r\n"),
                    "liveness must use the cheap health route: {request:?}"
                );
                let status = if request.contains("\r\nAuthorization: Bearer right-token\r\n") {
                    "200 OK"
                } else {
                    "401 Unauthorized"
                };
                stream
                    .write_all(format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
            }
        });

        assert!(http_alive_authed(port, "right-token").await);
        assert!(
            !http_alive_authed(port, "wrong-token").await,
            "an HTTP answer from the wrong endpoint identity is not live"
        );
        server.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tunnel_proof_detects_mux_exit_after_listener_readiness() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 512];
            let _ = stream.read(&mut request).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let mut exited = Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap();
        exited.wait().await.unwrap();
        let mut exited = transport::ForwardChild::from(exited);

        assert_eq!(
            tunnel_proven(port, "token", 1, false, &mut exited).await,
            Some(true),
            "a successful exit after the listener appeared is mux delegation"
        );
        server.await.unwrap();
    }

    /// The remote-home fragments are load-bearing shell strings: every remote
    /// side effect derives from them, so this pins both roots — especially the
    /// dev asymmetry (`CHIMAERA_HOME` relocates the daemon's data to
    /// `<home>/data`, so its manifest/log sit one level deeper than the real
    /// home's) and that scoping rides an ENV PREFIX, never a flag on the
    /// load-bearing `chimaera serve` string.
    #[test]
    fn remote_home_fragments_split_real_and_dev() {
        use RemoteHome::{Dev, Real};
        assert_eq!(Real.manifest_path(), "$HOME/.chimaera/manifest.json");
        assert_eq!(
            Dev.manifest_path(),
            "$HOME/.chimaera-dev/data/manifest.json"
        );
        assert_eq!(Real.log_path(), "$HOME/.chimaera/logs/serve.log");
        assert_eq!(Dev.log_path(), "$HOME/.chimaera-dev/data/logs/serve.log");
        assert_eq!(Real.bin_path(), "$HOME/.chimaera/bin/chimaera");
        assert_eq!(Dev.bin_path(), "$HOME/.chimaera-dev/bin/chimaera");
        assert_eq!(Real.serve_env(), "");
        assert_eq!(Dev.serve_env(), "CHIMAERA_HOME=$HOME/.chimaera-dev ");
        // scp destinations are $HOME-relative: scp expands no shell variables.
        assert!(!Real.scp_staged_bin().contains('$'));
        assert!(!Dev.scp_staged_bin().contains('$'));
        // The two roots must be disjoint — a dev path may never alias a real
        // one (".chimaera-dev" starts with ".chimaera", so check the boundary).
        assert!(!Dev.dir().starts_with(&format!("{}/", Real.dir())));
        assert_ne!(Dev.dir(), Real.dir());
        // The build is the only selector: tests run on the unstamped 0.0.1
        // sentinel, so `current()` must resolve Dev here — a release build
        // (stamped version) resolves Real by the same predicate.
        assert!(chimaera_core::is_dev_build());
        assert_eq!(RemoteHome::current(), RemoteHome::Dev);
    }

    #[test]
    fn dist_names_map_targets() {
        assert_eq!(dist_name("linux", "x86_64"), "chimaera-x86_64-linux-musl");
        assert_eq!(dist_name("linux", "aarch64"), "chimaera-aarch64-linux-musl");
        assert_eq!(dist_name("darwin", "arm64"), "chimaera-arm64-darwin");
    }

    /// The auto-fetch path must map detected targets to the exact asset names
    /// the release workflow publishes, and skip targets we don't build.
    #[test]
    fn release_triples_match_published_assets() {
        assert_eq!(
            release_triple("linux", "x86_64"),
            Some("x86_64-unknown-linux-musl")
        );
        assert_eq!(
            release_triple("linux", "aarch64"),
            Some("aarch64-unknown-linux-musl")
        );
        // Some clusters' uname reports arm64 for 64-bit ARM.
        assert_eq!(
            release_triple("linux", "arm64"),
            Some("aarch64-unknown-linux-musl")
        );
        assert_eq!(
            release_triple("darwin", "arm64"),
            Some("aarch64-apple-darwin")
        );
        // Not published → no guess.
        assert_eq!(release_triple("darwin", "x86_64"), None);
        assert_eq!(release_triple("windows", "x86_64"), None);
    }

    #[test]
    fn repo_slug_drives_the_release_api() {
        assert_eq!(
            repo_slug().as_deref(),
            Some("martinappberg/chimaera"),
            "owner/repo feeds the api.github.com releases url"
        );
    }

    /// The download cache is keyed by version so an app upgrade never
    /// redeploys a stale cached daemon (which would loop the update check).
    #[test]
    fn download_cache_is_versioned() {
        let a = download_cache_path("x86_64-unknown-linux-musl", "0.1.1");
        let b = download_cache_path("x86_64-unknown-linux-musl", "0.1.2");
        assert_ne!(a, b);
        assert!(a.ends_with("chimaera-x86_64-unknown-linux-musl-0.1.1"));
        assert!(a.starts_with(dist_dir()));
    }

    #[test]
    fn local_port_prefers_remote_port_when_free() {
        // Bind a port to force the fallback path.
        let holder = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let held = holder.local_addr().unwrap().port();
        let picked = pick_local_port(None, held).unwrap();
        assert_ne!(picked, held, "held port must not be picked");
        // An explicit port is taken as given (one this test knows is free).
        let free = {
            let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            probe.local_addr().unwrap().port()
        };
        if v6_loopback_free(free) {
            assert_eq!(pick_local_port(Some(free), held).unwrap(), free);
        }
    }

    /// The full reuse/update/attach-outdated policy, with session counts a
    /// caller would have fetched (or failed to fetch — `None` = busy).
    #[test]
    fn update_decision_matrix() {
        const OURS: &str = "ff52221.100";
        // Same source (timestamps differ across targets): reuse.
        assert_eq!(
            update_decision(OURS, Some("ff52221.999"), None, false),
            Decision::Reuse
        );
        assert_eq!(
            update_decision(OURS, Some(OURS), Some(3), false),
            Decision::Reuse
        );
        // Different build + provably idle: safe to replace.
        assert_eq!(
            update_decision(OURS, Some("d4e587f.50"), Some(0), false),
            Decision::Update
        );
        // Missing build id = ancient: same rules as a mismatch.
        assert_eq!(
            update_decision(OURS, None, Some(0), false),
            Decision::Update
        );
        // Live sessions, or a count we couldn't get: never silently kill.
        assert_eq!(
            update_decision(OURS, Some("d4e587f.50"), Some(2), false),
            Decision::ConnectOutdated
        );
        assert_eq!(
            update_decision(OURS, Some("d4e587f.50"), None, false),
            Decision::ConnectOutdated
        );
        assert_eq!(
            update_decision(OURS, None, None, false),
            Decision::ConnectOutdated
        );
        // Force (--update-daemon) replaces regardless of sessions or build.
        assert_eq!(
            update_decision(OURS, Some("d4e587f.50"), Some(7), true),
            Decision::Update
        );
        assert_eq!(update_decision(OURS, None, None, true), Decision::Update);
        assert_eq!(
            update_decision(OURS, Some(OURS), Some(0), true),
            Decision::Update
        );
    }

    /// Session counting only trusts the expected shape and only counts
    /// `alive: true` (the list also carries finished sessions).
    #[test]
    fn count_alive_sessions_parses_payloads() {
        assert_eq!(count_alive_sessions("[]"), Some(0));
        assert_eq!(
            count_alive_sessions(
                r#"[
                    {"id": "a", "alive": true},
                    {"id": "b", "alive": false},
                    {"id": "c", "alive": true}
                ]"#
            ),
            Some(2)
        );
        // Not the sessions payload => unknown, never zero.
        assert_eq!(count_alive_sessions(""), None);
        assert_eq!(count_alive_sessions("unauthorized"), None);
        assert_eq!(count_alive_sessions(r#"[{"id":"d"}]"#), None);
        assert_eq!(count_alive_sessions(r#"{"error": "no"}"#), None);
    }

    /// The real-home reuse check keys on this parse: a dev (0.0.1) version
    /// must be recognized so a stranded dev binary gets replaced, and shell
    /// noise must never read as a version (that would wrongly skip a deploy).
    #[test]
    fn cli_version_parses_only_the_expected_shape() {
        assert_eq!(parse_cli_version("chimaera 0.1.7\n"), Some("0.1.7".into()));
        assert_eq!(parse_cli_version("\nchimaera 0.0.1"), Some("0.0.1".into()));
        assert!(chimaera_core::version_is_dev("0.0.1"));
        assert_eq!(parse_cli_version("bash: chimaera: command not found"), None);
        assert_eq!(parse_cli_version("chimaera"), None);
        assert_eq!(parse_cli_version(""), None);
    }

    // --- resolve_daemon characterization (fake side effects) ----------------
    //
    // The crate can't be live-verified (no remote host in CI), so these pin
    // the connect DECISION phase against a fake RemoteOps: the ordered call log
    // proves which side effects fire (and their order — the Update arm's
    // resolve-before-stop guard), and a phase-label capture proves the progress
    // emits. SshOps delegates verbatim, so what holds for the fake holds live.

    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    /// One recorded [`RemoteOps`] call, in order.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Call {
        RemoteProbe,
        RemoteSessionsCount,
        ResolveLocalBinary,
        StopRemote,
        DeployBinary,
        StartRemote,
        EnsureRemoteBinary,
    }

    /// What a scripted probe answers along one route.
    type ProbeScript = Box<dyn Fn(&Route) -> anyhow::Result<ProbeRun>>;

    /// A scripted [`RemoteOps`] that records its ordered call log — each call
    /// with the route it ran along — and returns canned outcomes: no ssh, no
    /// host, no real binary.
    struct FakeOps {
        home: RemoteHome,
        matches_binary: bool,
        busy_after_upload: bool,
        log: RefCell<Vec<(Call, Route)>>,
        route: RefCell<Route>,
        probe_manifest: Option<Manifest>,
        alive: bool,
        sessions: Option<usize>,
        resolved_bin: PathBuf,
        start_manifest: Manifest,
        /// Overrides the default probe (the manifest, written on the node
        /// the probe lands on) — for multi-node scenarios.
        probe: Option<ProbeScript>,
        /// Where "this machine" resolves any node name.
        local: Vec<std::net::IpAddr>,
        /// What the detecting probe reports.
        scheduler: Scheduler,
        /// `deploy_binary` fails (a full quota, a link drop mid-scp).
        deploy_fails: bool,
        /// The host's installed binary is the one being deployed; a
        /// successful `deploy_binary` makes it so.
        installed: std::cell::Cell<bool>,
        /// The recount after an upload cannot run (the link dropped).
        recount_fails: bool,
    }

    impl FakeOps {
        fn base() -> Self {
            FakeOps {
                home: RemoteHome::Real,
                matches_binary: false,
                busy_after_upload: false,
                log: RefCell::new(Vec::new()),
                route: RefCell::new(Route::Alias),
                probe_manifest: None,
                alive: false,
                sessions: None,
                resolved_bin: PathBuf::from("/unused"),
                start_manifest: fake_manifest(Some(chimaera_core::BUILD_ID), 999),
                probe: None,
                local: vec![CLUSTER_ADDR],
                scheduler: Scheduler::None,
                deploy_fails: false,
                installed: std::cell::Cell::new(false),
                recount_fails: false,
            }
        }
        fn record(&self, c: Call) {
            let route = self.route.borrow().clone();
            self.log.borrow_mut().push((c, route));
        }
        fn calls(&self) -> Vec<Call> {
            self.log.borrow().iter().map(|(c, _)| *c).collect()
        }
        fn routed(&self) -> Vec<(Call, Route)> {
            self.log.borrow().clone()
        }
    }

    impl RemoteOps for FakeOps {
        fn home(&self) -> RemoteHome {
            self.home
        }
        async fn matches_dev_binary(&self, _: &str, _: u32, _: Option<&Path>) -> bool {
            self.matches_binary
        }
        fn route(&self, _host: &str) -> Route {
            self.route.borrow().clone()
        }
        fn set_route(&self, _host: &str, route: Route) {
            *self.route.borrow_mut() = route;
        }
        async fn local_addrs(&self, _node: &str) -> Vec<std::net::IpAddr> {
            self.local.clone()
        }
        async fn remote_probe(&self, _host: &str, _detect: bool) -> anyhow::Result<ProbeRun> {
            self.record(Call::RemoteProbe);
            if let Some(probe) = &self.probe {
                return probe(&self.route.borrow());
            }
            Ok(ProbeRun::Ran(self.probe_manifest.clone().map(|m| Probe {
                node: m.hostname.clone(),
                manifest: m,
                alive: self.alive,
                manifest_node_resolves: None,
                manifest_node_addrs: Vec::new(),
            })))
        }
        fn scheduler(&self, _host: &str) -> Scheduler {
            self.scheduler
        }
        async fn remote_sessions_count(
            &self,
            _host: &str,
            _manifest: &Manifest,
        ) -> anyhow::Result<Option<usize>> {
            self.record(Call::RemoteSessionsCount);
            let after_upload = self.calls().contains(&Call::DeployBinary);
            anyhow::ensure!(
                !(self.recount_fails && after_upload),
                "ssh session count: connection closed"
            );
            if self.busy_after_upload && after_upload {
                return Ok(Some(1));
            }
            Ok(self.sessions)
        }
        async fn resolve_local_binary(
            &self,
            _host: &str,
            _binary: Option<&Path>,
            _progress: &impl Fn(Phase),
        ) -> anyhow::Result<PathBuf> {
            self.record(Call::ResolveLocalBinary);
            anyhow::ensure!(
                self.resolved_bin != Path::new("FAIL"),
                "replacement unavailable"
            );
            Ok(self.resolved_bin.clone())
        }
        async fn installed_binary_matches(&self, _host: &str, _path: &Path) -> bool {
            self.installed.get()
        }
        async fn deploy_binary(
            &self,
            _host: &str,
            _path: &Path,
            _progress: &impl Fn(Phase),
        ) -> anyhow::Result<()> {
            self.record(Call::DeployBinary);
            anyhow::ensure!(!self.deploy_fails, "scp failed: disk quota exceeded");
            self.installed.set(true);
            Ok(())
        }
        async fn start_remote(&self, _host: &str) -> anyhow::Result<Manifest> {
            self.record(Call::StartRemote);
            Ok(self.start_manifest.clone())
        }
        async fn restart_remote(
            &self,
            _host: &str,
            _pid: u32,
            progress: &impl Fn(Phase),
        ) -> anyhow::Result<Manifest> {
            self.record(Call::StopRemote);
            progress(Phase::Starting);
            self.start_remote("host").await
        }
        async fn ensure_remote_binary(
            &self,
            _host: &str,
            _binary: Option<&Path>,
            _progress: &impl Fn(Phase),
        ) -> anyhow::Result<()> {
            self.record(Call::EnsureRemoteBinary);
            Ok(())
        }
    }

    fn fake_manifest(build: Option<&str>, pid: u32) -> Manifest {
        Manifest {
            hostname: "host".into(),
            port: 4600,
            token: "token".into(),
            pid,
            version: "0.0.1".into(),
            started_at: 0,
            build: build.map(str::to_string),
            slurm_job_id: None,
            runtime_leases: false,
        }
    }

    /// Drive `resolve_daemon` against `fake`, returning its result and the
    /// ordered list of phase labels emitted via the progress sink.
    async fn run_resolve(
        fake: &FakeOps,
        update_daemon: bool,
    ) -> ((Manifest, bool, Option<usize>), Vec<&'static str>) {
        let (out, phases) = try_resolve(fake, update_daemon).await;
        (out.expect("resolve_daemon"), phases)
    }

    async fn try_resolve(
        fake: &FakeOps,
        update_daemon: bool,
    ) -> (
        anyhow::Result<(Manifest, bool, Option<usize>)>,
        Vec<&'static str>,
    ) {
        let phases = RefCell::new(Vec::<&'static str>::new());
        let progress = |p: Phase| {
            phases.borrow_mut().push(match p {
                Phase::Probing => "probing",
                Phase::Routing { .. } => "routing",
                Phase::Updating => "updating",
                Phase::Downloading { .. } => "downloading",
                Phase::Installing { .. } => "installing",
                Phase::Starting => "starting",
                Phase::Tunneling { .. } => "tunneling",
            });
        };
        let opts = ConnectOpts {
            update_daemon,
            ..Default::default()
        };
        let out = resolve_daemon(fake, "host", &opts, &progress).await;
        (out, phases.into_inner())
    }

    /// Reuse: a matching build with no forced update attaches to the running
    /// daemon as-is — the session count is skipped (it can't change the
    /// decision), nothing is stopped/deployed/started, and the only phase is
    /// the initial probe.
    #[tokio::test]
    async fn resolve_daemon_never_starts_or_attaches_on_a_cluster() {
        // Nothing running: a plain host would get a fresh daemon; a cluster
        // gets nothing at all — one probe, then the typed answer.
        let fake = FakeOps {
            scheduler: Scheduler::Slurm,
            ..FakeOps::base()
        };
        let (out, phases) = try_resolve(&fake, false).await;
        let err = out.expect_err("a cluster is not connected to");
        let cluster = err.downcast_ref::<ClusterHost>().expect("ClusterHost");
        assert_eq!(cluster.scheduler, Scheduler::Slurm);
        assert!(cluster.login_daemon.is_none());
        assert_eq!(fake.calls(), vec![Call::RemoteProbe]);
        assert_eq!(phases, vec!["probing"]);

        // A daemon an earlier connect left on the login node is reported —
        // never attached to, updated, or stopped by a connect.
        let fake = FakeOps {
            scheduler: Scheduler::Slurm,
            probe_manifest: Some(fake_manifest(Some("old.1"), 42)),
            alive: true,
            sessions: Some(0),
            ..FakeOps::base()
        };
        let (out, _) = try_resolve(&fake, true).await;
        let err = out.expect_err("still a cluster");
        let found = err
            .downcast_ref::<ClusterHost>()
            .and_then(|c| c.login_daemon.clone())
            .expect("the old daemon is reported");
        assert_eq!((found.pid, found.alive), (42, Some(true)));
        assert_eq!(
            fake.calls(),
            vec![
                Call::RemoteProbe,
                Call::ResolveLocalBinary,
                Call::DeployBinary
            ],
            "repair replaces the executable without stopping or starting a login daemon"
        );
    }

    /// The warned override: a cluster the user allowed is a regular remote.
    #[tokio::test]
    async fn resolve_daemon_on_a_host_said_not_to_be_a_cluster_behaves_like_any_host() {
        let fake = FakeOps {
            scheduler: Scheduler::Slurm,
            ..FakeOps::base()
        };
        let opts = ConnectOpts {
            not_cluster: true,
            ..Default::default()
        };
        let (manifest, _, _) = resolve_daemon(&fake, "host", &opts, &|_| {})
            .await
            .expect("started");
        assert_eq!(manifest.pid, 999);
    }

    #[tokio::test]
    async fn resolve_daemon_on_an_allowed_cluster_behaves_like_any_host() {
        let fake = FakeOps {
            scheduler: Scheduler::Slurm,
            ..FakeOps::base()
        };
        let opts = ConnectOpts {
            login_serve: true,
            ..Default::default()
        };
        let (manifest, _, _) = resolve_daemon(&fake, "host", &opts, &|_| {})
            .await
            .expect("started");
        assert_eq!(manifest.pid, 999);
        assert_eq!(
            fake.calls(),
            vec![
                Call::RemoteProbe,
                Call::EnsureRemoteBinary,
                Call::StartRemote
            ]
        );
    }

    #[tokio::test]
    async fn repair_redeploys_when_no_daemon_is_running_and_resolves_before_mutation() {
        let fake = FakeOps::base();
        let (result, _) = try_resolve(&fake, true).await;
        assert!(result.is_ok());
        assert_eq!(
            fake.calls(),
            vec![
                Call::RemoteProbe,
                Call::ResolveLocalBinary,
                Call::DeployBinary,
                Call::StartRemote
            ]
        );
        let failed = FakeOps {
            resolved_bin: PathBuf::from("FAIL"),
            ..FakeOps::base()
        };
        let (result, _) = try_resolve(&failed, true).await;
        assert!(result.is_err());
        assert_eq!(
            failed.calls(),
            vec![Call::RemoteProbe, Call::ResolveLocalBinary]
        );
    }

    #[tokio::test]
    async fn resolve_daemon_reuses_matching_build() {
        let fake = FakeOps {
            probe_manifest: Some(fake_manifest(Some(chimaera_core::BUILD_ID), 42)),
            alive: true,
            sessions: Some(3),
            resolved_bin: PathBuf::from("/unused"),
            start_manifest: fake_manifest(Some(chimaera_core::BUILD_ID), 999),
            ..FakeOps::base()
        };
        let ((manifest, outdated, live), phases) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 42, "returns the probed daemon");
        assert!(!outdated);
        assert_eq!(live, None);
        assert_eq!(fake.calls(), vec![Call::RemoteProbe]);
        assert_eq!(phases, vec!["probing"]);
    }

    /// Update: a build mismatch with a provably idle daemon (sessions == 0)
    /// replaces it — and CRITICALLY resolves the replacement binary BEFORE
    /// stopping the old daemon, so a failed fetch never strands the host.
    /// Returns the freshly started daemon's manifest, not outdated.
    #[tokio::test]
    async fn resolve_daemon_update_resolves_binary_before_stop() {
        let fake = FakeOps {
            // No build id = ancient = mismatch against any real BUILD_ID.
            probe_manifest: Some(fake_manifest(None, 42)),
            alive: true,
            sessions: Some(0),
            resolved_bin: PathBuf::from("/tmp/chimaera"),
            start_manifest: fake_manifest(Some(chimaera_core::BUILD_ID), 999),
            ..FakeOps::base()
        };
        let ((manifest, outdated, live), phases) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 999, "returns the freshly started daemon");
        assert!(!outdated);
        assert_eq!(live, None);
        assert_eq!(
            fake.calls(),
            vec![
                Call::RemoteProbe,
                Call::RemoteSessionsCount,
                Call::ResolveLocalBinary,
                Call::DeployBinary,
                Call::RemoteSessionsCount,
                Call::StopRemote,
                Call::StartRemote,
            ],
            "resolve and stage the binary before stopping the daemon"
        );
        assert_eq!(phases, vec!["probing", "updating", "starting"]);
    }

    /// Update via `--update-daemon`: force replaces even a matching build with
    /// live sessions, still fetching the count first (for the log line). Same
    /// resolve-before-stop ordering as the mismatch path.
    #[tokio::test]
    async fn resolve_daemon_force_update_ignores_live_sessions() {
        let fake = FakeOps {
            probe_manifest: Some(fake_manifest(Some(chimaera_core::BUILD_ID), 42)),
            alive: true,
            sessions: Some(5),
            resolved_bin: PathBuf::from("/tmp/chimaera"),
            start_manifest: fake_manifest(Some(chimaera_core::BUILD_ID), 999),
            ..FakeOps::base()
        };
        let ((manifest, outdated, _live), phases) = run_resolve(&fake, true).await;
        assert_eq!(manifest.pid, 999);
        assert!(!outdated);
        assert_eq!(
            fake.calls(),
            vec![
                Call::RemoteProbe,
                Call::RemoteSessionsCount,
                Call::ResolveLocalBinary,
                Call::DeployBinary,
                Call::StopRemote,
                Call::StartRemote,
            ]
        );
        assert_eq!(phases, vec!["probing", "updating", "starting"]);
    }

    #[tokio::test]
    async fn work_started_during_upload_defers_the_restart() {
        let fake = FakeOps {
            alive: true,
            sessions: Some(0),
            busy_after_upload: true,
            probe_manifest: Some(fake_manifest(None, 42)),
            ..FakeOps::base()
        };
        let ((m, stale, live), _) = run_resolve(&fake, false).await;
        assert_eq!(m.pid, 42);
        assert!(stale);
        assert_eq!(live, Some(1));
        assert!(!fake.calls().contains(&Call::StopRemote));
    }

    /// After a deferral the host already holds this build: the next idle
    /// round copies nothing and still replaces the old daemon.
    #[tokio::test]
    async fn a_deferred_update_does_not_upload_the_same_build_again() {
        let first = FakeOps {
            alive: true,
            sessions: Some(0),
            busy_after_upload: true,
            probe_manifest: Some(fake_manifest(None, 42)),
            ..FakeOps::base()
        };
        let ((m, stale, _), _) = run_resolve(&first, false).await;
        assert_eq!((m.pid, stale), (42, true));
        assert!(first.installed.get(), "the first round installed the build");

        let next = FakeOps {
            alive: true,
            sessions: Some(0),
            probe_manifest: Some(fake_manifest(None, 42)),
            installed: std::cell::Cell::new(first.installed.get()),
            ..FakeOps::base()
        };
        let ((m, stale, _), phases) = run_resolve(&next, false).await;
        assert_eq!(m.pid, 999, "the idle host is restarted on the new build");
        assert!(!stale);
        assert_eq!(
            next.calls(),
            vec![
                Call::RemoteProbe,
                Call::RemoteSessionsCount,
                Call::ResolveLocalBinary,
                Call::RemoteSessionsCount,
                Call::StopRemote,
                Call::StartRemote,
            ],
            "no upload"
        );
        assert_eq!(phases, vec!["probing", "updating", "starting"]);

        // An explicit update copies regardless.
        let forced = FakeOps {
            alive: true,
            sessions: Some(0),
            probe_manifest: Some(fake_manifest(None, 42)),
            installed: std::cell::Cell::new(true),
            ..FakeOps::base()
        };
        run_resolve(&forced, true).await;
        assert!(forced.calls().contains(&Call::DeployBinary));
    }

    /// A recount that cannot run after a long upload keeps the running
    /// daemon and connects to it as outdated, instead of failing the connect.
    #[tokio::test]
    async fn a_failed_recount_after_the_upload_defers_the_restart() {
        let fake = FakeOps {
            alive: true,
            sessions: Some(0),
            recount_fails: true,
            probe_manifest: Some(fake_manifest(None, 42)),
            ..FakeOps::base()
        };
        let ((m, stale, live), _) = run_resolve(&fake, false).await;
        assert_eq!(m.pid, 42);
        assert!(stale);
        assert_eq!(live, None);
        assert!(!fake.calls().contains(&Call::StopRemote));
    }

    /// A caller dropped after the stop began still gets the daemon started:
    /// the pair runs on its own task.
    #[tokio::test]
    async fn a_restart_finishes_when_its_caller_is_dropped() {
        let (go, wait) = tokio::sync::oneshot::channel::<()>();
        let (done, started) = tokio::sync::oneshot::channel::<()>();
        let starting = std::cell::Cell::new(false);
        let progress = |p: Phase| starting.set(matches!(p, Phase::Starting));
        let restart = restart_detached(
            "host",
            async { anyhow::Ok(()) },
            async move {
                wait.await.ok();
                let _ = done.send(());
                anyhow::Ok(fake_manifest(None, 7))
            },
            &progress,
        );
        // Dropped while the start waits: a cancelled connect.
        let dropped = tokio::time::timeout(Duration::from_millis(200), restart).await;
        assert!(dropped.is_err(), "the start was still waiting");
        assert!(starting.get(), "the stop had finished");
        go.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), started)
            .await
            .expect("the start ran after its caller was dropped")
            .unwrap();
    }

    /// A stop that fails starts nothing, and says why.
    #[tokio::test]
    async fn a_failed_stop_starts_nothing() {
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        let out = restart_detached(
            "host",
            async { Err::<(), _>(anyhow::anyhow!("the daemon is still running")) },
            async move {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                anyhow::Ok(fake_manifest(None, 7))
            },
            &|_| panic!("no phase after a failed stop"),
        )
        .await;
        assert!(out.unwrap_err().to_string().contains("still running"));
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn replacement_and_build_parity_are_separate() {
        for (home, pid, outdated) in [
            (RemoteHome::Dev, 43, false),
            (RemoteHome::Dev, 42, true),
            (RemoteHome::Real, 43, true),
        ] {
            let fake = FakeOps {
                home,
                alive: true,
                sessions: Some(3),
                probe_manifest: Some(fake_manifest(Some("old.1"), 42)),
                start_manifest: fake_manifest(Some("ci-merge.2"), pid),
                ..FakeOps::base()
            };
            let ((started, stale, live), _) = run_resolve(&fake, true).await;
            assert_eq!(started.pid, pid);
            assert_eq!(stale, outdated);
            assert_eq!(live, outdated.then_some(3));
        }
    }

    #[tokio::test]
    async fn a_matching_linux_artifact_survives_dev_reconnect_but_not_forced_repair() {
        let fake = FakeOps {
            home: RemoteHome::Dev,
            alive: true,
            sessions: Some(0),
            matches_binary: true,
            probe_manifest: Some(fake_manifest(Some("ci-merge.2"), 42)),
            ..FakeOps::base()
        };
        let ((m, stale, _), _) = run_resolve(&fake, false).await;
        assert_eq!(m.pid, 42);
        assert!(!stale);
        assert_eq!(fake.calls(), vec![Call::RemoteProbe]);
        let ((m, _, _), _) = run_resolve(&fake, true).await;
        assert_ne!(m.pid, 42);
    }

    /// Update whose stop went unconfirmed: the start-wait hands back the OLD
    /// daemon's manifest (same pid, old build) because the new one refused to
    /// start beside it. That is a working daemon, so connect — but report it
    /// as outdated with its live count, never as a completed update.
    #[tokio::test]
    async fn resolve_daemon_update_that_did_not_replace_reports_outdated() {
        let fake = FakeOps {
            probe_manifest: Some(fake_manifest(Some("old.1"), 42)),
            alive: true,
            sessions: Some(0),
            resolved_bin: PathBuf::from("/tmp/chimaera"),
            start_manifest: fake_manifest(Some("old.1"), 42),
            ..FakeOps::base()
        };
        let ((manifest, outdated, live), phases) = run_resolve(&fake, false).await;
        assert_eq!(
            manifest.pid, 42,
            "connects to the daemon that is actually serving"
        );
        assert!(
            outdated,
            "an update that left the old build serving is not a success"
        );
        assert_eq!(live, Some(0));
        assert_eq!(phases, vec!["probing", "updating", "starting"]);
    }

    /// ConnectOutdated: a build mismatch with live sessions and no forced
    /// update attaches to the old daemon as-is — surfacing the mismatch and the
    /// live count, with no stop/deploy/start and only the probe phase.
    #[tokio::test]
    async fn resolve_daemon_connects_outdated_with_live_sessions() {
        let fake = FakeOps {
            probe_manifest: Some(fake_manifest(None, 42)),
            alive: true,
            sessions: Some(2),
            resolved_bin: PathBuf::from("/unused"),
            start_manifest: fake_manifest(Some(chimaera_core::BUILD_ID), 999),
            ..FakeOps::base()
        };
        let ((manifest, outdated, live), phases) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 42, "attaches to the old daemon");
        assert!(outdated);
        assert_eq!(live, Some(2));
        assert_eq!(
            fake.calls(),
            vec![Call::RemoteProbe, Call::RemoteSessionsCount]
        );
        assert_eq!(phases, vec!["probing"]);
    }

    /// Fresh start (no manifest): the one-exec probe reports nothing running,
    /// then ensure-binary and start a new daemon.
    #[tokio::test]
    async fn resolve_daemon_fresh_start_when_no_manifest() {
        let fake = FakeOps {
            probe_manifest: None,
            // Unused here: with no manifest the fake probe reports nothing.
            alive: false,
            sessions: None,
            resolved_bin: PathBuf::from("/unused"),
            start_manifest: fake_manifest(Some(chimaera_core::BUILD_ID), 999),
            ..FakeOps::base()
        };
        let ((manifest, outdated, live), phases) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 999);
        assert!(!outdated);
        assert_eq!(live, None);
        assert_eq!(
            fake.calls(),
            vec![
                Call::RemoteProbe,
                Call::EnsureRemoteBinary,
                Call::StartRemote
            ]
        );
        assert_eq!(phases, vec!["probing", "starting"]);
    }

    /// Fresh start (stale manifest, dead pid): the probe returns a manifest
    /// whose pid is dead, which falls through to the same fresh-start path.
    #[tokio::test]
    async fn resolve_daemon_fresh_start_when_manifest_pid_dead() {
        let fake = FakeOps {
            probe_manifest: Some(fake_manifest(Some(chimaera_core::BUILD_ID), 42)),
            alive: false,
            sessions: None,
            resolved_bin: PathBuf::from("/unused"),
            start_manifest: fake_manifest(Some(chimaera_core::BUILD_ID), 999),
            ..FakeOps::base()
        };
        let ((manifest, _outdated, _live), phases) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 999);
        assert_eq!(
            fake.calls(),
            vec![
                Call::RemoteProbe,
                Call::EnsureRemoteBinary,
                Call::StartRemote,
            ]
        );
        assert_eq!(phases, vec!["probing", "starting"]);
    }

    // --- round-robin login nodes ------------------------------------------
    //
    // A pool alias ("login.cluster.edu" → ln01..lnNN) over one shared $HOME:
    // the daemon runs on ln01, a fresh ControlMaster landed on ln02. Before
    // the node was compared, the ln02 probe's `kill -0` (an unrelated process
    // table) read "dead" and connect started a second daemon on ln02 — over
    // the same manifest and session ledger, orphaning ln01's daemon and
    // resuming its sessions a second time.

    const LN01: &str = "ln01.cluster.edu";
    const LN02: &str = "ln02.cluster.edu";
    /// Where the cluster resolves a routed node's name; the fake's "this
    /// machine" agrees unless a test says otherwise.
    const CLUSTER_ADDR: std::net::IpAddr =
        std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1));

    /// The daemon's manifest, written on `node`.
    fn manifest_on(node: &str, build: Option<&str>, pid: u32) -> Manifest {
        Manifest {
            hostname: node.to_string(),
            ..fake_manifest(build, pid)
        }
    }

    /// `manifest` as seen by a probe that ran on `node`.
    fn seen_from(
        node: &str,
        manifest: &Manifest,
        alive: bool,
        resolves: Option<bool>,
    ) -> anyhow::Result<ProbeRun> {
        Ok(ProbeRun::Ran(Some(Probe {
            manifest: manifest.clone(),
            node: node.to_string(),
            alive,
            manifest_node_resolves: resolves,
            manifest_node_addrs: match resolves {
                Some(true) => vec![CLUSTER_ADDR],
                _ => Vec::new(),
            },
        })))
    }

    fn ssh_failed(stderr: &str) -> anyhow::Result<ProbeRun> {
        Ok(ProbeRun::Failed(ProbeFailure {
            status: "exit status: 255".to_string(),
            stderr: stderr.to_string(),
        }))
    }

    /// The pool alias lands on ln02; `node_route` answers for every routed
    /// probe.
    fn pool(
        daemon: Manifest,
        landed_kill0: bool,
        resolves: Option<bool>,
        node_route: impl Fn(&Route, &Manifest) -> anyhow::Result<ProbeRun> + 'static,
    ) -> FakeOps {
        FakeOps {
            probe: Some(Box::new(move |route| match route {
                Route::Alias => seen_from(LN02, &daemon, landed_kill0, resolves),
                route => node_route(route, &daemon),
            })),
            ..FakeOps::base()
        }
    }

    /// THE bug: a manifest from another login node is never judged dead by
    /// the node the connection landed on. The routed probe on ln01 finds the
    /// daemon alive, so connect attaches to it — every later op (here none;
    /// see the update case) runs along the ln01 route, and nothing starts.
    #[tokio::test]
    async fn a_manifest_from_another_login_node_is_not_judged_from_this_one() {
        let fake = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            // ln02 has no pid 42 (or an unrelated one): the old verdict.
            false,
            Some(true),
            |route, m| match route {
                Route::Node(n) if n == LN01 => seen_from(LN01, m, true, None),
                other => panic!("unexpected route {other:?}"),
            },
        );
        let ((manifest, outdated, _), phases) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 42, "attaches to ln01's daemon");
        assert!(!outdated);
        assert_eq!(
            fake.routed(),
            vec![
                (Call::RemoteProbe, Route::Alias),
                (Call::RemoteProbe, Route::Node(LN01.into())),
            ],
            "no fresh start"
        );
        assert_eq!(
            *fake.route.borrow(),
            Route::Node(LN01.into()),
            "left routed"
        );
        assert_eq!(phases, vec!["probing", "routing"]);
    }

    /// Every op after the routing decision runs on the daemon's node: an
    /// idle outdated daemon on ln01 is counted, stopped, and restarted THERE.
    #[tokio::test]
    async fn a_routed_update_counts_stops_and_restarts_on_the_daemons_node() {
        let fake = FakeOps {
            sessions: Some(0),
            resolved_bin: PathBuf::from("/tmp/chimaera"),
            start_manifest: manifest_on(LN01, Some(chimaera_core::BUILD_ID), 999),
            ..pool(
                manifest_on(LN01, Some("old.1"), 42),
                false,
                Some(true),
                |_, m| seen_from(LN01, m, true, None),
            )
        };
        let ((manifest, outdated, _), phases) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 999);
        assert!(!outdated);
        let ln01 = Route::Node(LN01.into());
        assert_eq!(
            fake.routed(),
            vec![
                (Call::RemoteProbe, Route::Alias),
                (Call::RemoteProbe, ln01.clone()),
                (Call::RemoteSessionsCount, ln01.clone()),
                (Call::ResolveLocalBinary, ln01.clone()),
                (Call::DeployBinary, ln01.clone()),
                (Call::RemoteSessionsCount, ln01.clone()),
                (Call::StopRemote, ln01.clone()),
                (Call::StartRemote, ln01),
            ]
        );
        assert_eq!(phases, vec!["probing", "routing", "updating", "starting"]);
    }

    /// Provably dead ON its own node: the verdict now counts, and the fresh
    /// daemon starts on that node (the route stays there).
    #[tokio::test]
    async fn a_daemon_dead_on_its_own_node_is_replaced_there() {
        let fake = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            true, // ln02 has an unrelated pid 42 alive — irrelevant
            Some(true),
            |_, m| seen_from(LN01, m, false, None),
        );
        let ((manifest, ..), _) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 999);
        let ln01 = Route::Node(LN01.into());
        assert_eq!(
            fake.routed(),
            vec![
                (Call::RemoteProbe, Route::Alias),
                (Call::RemoteProbe, ln01.clone()),
                (Call::EnsureRemoteBinary, ln01.clone()),
                (Call::StartRemote, ln01),
            ]
        );
    }

    /// Unreachable is not dead: when ln01 can't be reached (here: the auth
    /// prompt was refused) nothing is started, the error says what is where
    /// and why, and no second route is tried — it would prompt again.
    #[tokio::test]
    async fn an_unreachable_daemon_node_is_an_error_never_a_fresh_start() {
        let fake = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            false,
            Some(true),
            |_, _| {
                ssh_failed(
                    "mkjellbe@ln01.cluster.edu: Permission denied (gssapi-with-mic,password).",
                )
            },
        );
        let (out, phases) = try_resolve(&fake, false).await;
        let err = format!("{:#}", out.expect_err("must not resolve"));
        assert!(
            err.contains("runs on login node ln01.cluster.edu (pid 42)"),
            "{err}"
        );
        assert!(err.contains("landed on ln02.cluster.edu"), "{err}");
        assert!(err.contains("Permission denied"), "{err}");
        assert!(err.contains("Nothing was started"), "{err}");
        assert!(
            !err.contains(".."),
            "ssh's own period is not doubled: {err}"
        );
        assert_eq!(
            fake.routed(),
            vec![
                (Call::RemoteProbe, Route::Alias),
                (Call::RemoteProbe, Route::Node(LN01.into())),
            ]
        );
        assert_eq!(*fake.route.borrow(), Route::Alias, "no half-learned route");
        assert_eq!(phases, vec!["probing", "routing"]);
    }

    /// Cancelling the sign-in prompt cancels the connect. A failed probe
    /// normally reads as "nothing running" and the start path carries on —
    /// version probe, download, scp — each a new ssh that asks again; a
    /// cancel must end it at the first probe, with no start of any kind.
    #[tokio::test]
    async fn a_cancelled_first_probe_stops_the_connect() {
        let fake = FakeOps {
            probe: Some(Box::new(|_| {
                ssh_failed(&format!("Last login: Mon\n{ASKPASS_CANCELLED}\n"))
            })),
            ..FakeOps::base()
        };
        let (out, phases) = try_resolve(&fake, false).await;
        assert_eq!(
            format!("{:#}", out.expect_err("a cancel is not a fresh start")),
            ASKPASS_CANCELLED
        );
        assert_eq!(fake.calls(), vec![Call::RemoteProbe], "nothing else runs");
        assert_eq!(phases, vec!["probing"]);
    }

    /// The same on a learned node route: probing afresh would dial the alias
    /// and raise a second prompt. The route itself says nothing about a
    /// cancel, so it is kept.
    #[tokio::test]
    async fn a_cancelled_probe_on_a_learned_route_does_not_prompt_along_the_alias() {
        let fake = FakeOps {
            route: RefCell::new(Route::Node(LN01.into())),
            probe: Some(Box::new(|_| ssh_failed(ASKPASS_CANCELLED))),
            ..FakeOps::base()
        };
        let (out, _) = try_resolve(&fake, false).await;
        assert_eq!(format!("{:#}", out.unwrap_err()), ASKPASS_CANCELLED);
        assert_eq!(
            fake.routed(),
            vec![(Call::RemoteProbe, Route::Node(LN01.into()))]
        );
        assert_eq!(*fake.route.borrow(), Route::Node(LN01.into()));
    }

    /// A known cluster's scheduler is cached from an earlier connect, so a
    /// cancelled reconnect must stop before the cluster branch reads it: that
    /// branch answers "a cluster" (a success that also forgets the host's
    /// saved windows) and, on an update, downloads and scps — each asking again.
    #[tokio::test]
    async fn a_cancelled_probe_on_a_known_cluster_is_a_cancel_not_a_cluster() {
        let fake = FakeOps {
            scheduler: Scheduler::Slurm,
            probe: Some(Box::new(|_| ssh_failed(ASKPASS_CANCELLED))),
            ..FakeOps::base()
        };
        let (out, _) = try_resolve(&fake, true).await;
        let err = out.expect_err("a cancel is not a cluster");
        assert!(err.downcast_ref::<ClusterHost>().is_none(), "{err:#}");
        assert_eq!(format!("{err:#}"), ASKPASS_CANCELLED);
        assert_eq!(fake.calls(), vec![Call::RemoteProbe], "nothing else runs");
    }

    /// The prompt for the daemon's own node is the second one a pool alias
    /// raises. Refusing it is a cancel, not "ln01 could not be reached" with
    /// advice to delete a manifest that is fine — and it is not retried along
    /// another route.
    #[tokio::test]
    async fn a_cancelled_prompt_for_the_daemons_node_is_a_cancel_not_an_unreachable_node() {
        let fake = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            false,
            Some(true),
            |_, _| ssh_failed(ASKPASS_CANCELLED),
        );
        let (out, phases) = try_resolve(&fake, false).await;
        assert_eq!(
            format!("{:#}", out.expect_err("a cancel is not a start")),
            ASKPASS_CANCELLED
        );
        assert_eq!(
            fake.routed(),
            vec![
                (Call::RemoteProbe, Route::Alias),
                (Call::RemoteProbe, Route::Node(LN01.into())),
            ]
        );
        assert_eq!(*fake.route.borrow(), Route::Alias, "no half-learned route");
        assert_eq!(phases, vec!["probing", "routing"]);
    }

    /// A direct dial that never reached ln01's sshd (the name doesn't
    /// resolve here, a firewall) falls back to reaching it from inside the
    /// cluster, through the alias's own master.
    #[tokio::test]
    async fn a_node_this_machine_cannot_dial_is_reached_through_the_alias() {
        let fake = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            false,
            Some(true),
            |route, m| match route {
                Route::Node(_) => {
                    ssh_failed("ssh: connect to host ln01.cluster.edu port 22: Operation timed out")
                }
                Route::NodeViaAlias(_) => seen_from(LN01, m, true, None),
                Route::Alias => unreachable!(),
            },
        );
        let ((manifest, ..), _) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 42);
        assert_eq!(
            fake.routed(),
            vec![
                (Call::RemoteProbe, Route::Alias),
                (Call::RemoteProbe, Route::Node(LN01.into())),
                (Call::RemoteProbe, Route::NodeViaAlias(LN01.into())),
            ]
        );
        assert_eq!(*fake.route.borrow(), Route::NodeViaAlias(LN01.into()));
    }

    /// Both routes failing is the same honest error.
    #[tokio::test]
    async fn no_route_to_the_daemons_node_is_an_error() {
        let fake = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            false,
            Some(true),
            |_, _| {
                ssh_failed("ssh: Could not resolve hostname ln01.cluster.edu: nodename nor servname provided")
            },
        );
        let (out, _) = try_resolve(&fake, false).await;
        assert!(format!("{:#}", out.unwrap_err()).contains("could not reach ln01.cluster.edu"));
        assert_eq!(
            fake.calls(),
            vec![Call::RemoteProbe; 3],
            "alias + both routes, no start"
        );
        assert_eq!(*fake.route.borrow(), Route::Alias);
    }

    /// A routed probe that finds no manifest is confirmed from the node we
    /// landed on: really gone → a fresh start there; still there → the dial
    /// reached a machine that doesn't share this home, and nothing starts.
    #[tokio::test]
    async fn a_manifest_missing_over_the_route_is_confirmed_where_we_landed() {
        let gone = FakeOps {
            probe: Some(Box::new({
                let seen = std::cell::Cell::new(0);
                move |route| {
                    seen.set(seen.get() + 1);
                    match (route, seen.get()) {
                        (Route::Alias, 1) => seen_from(
                            LN02,
                            &manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
                            false,
                            Some(true),
                        ),
                        (Route::Node(_), _) | (Route::Alias, _) => Ok(ProbeRun::Ran(None)),
                        (other, _) => panic!("dialed {other:?}"),
                    }
                }
            })),
            ..FakeOps::base()
        };
        let ((manifest, ..), _) = run_resolve(&gone, false).await;
        assert_eq!(manifest.pid, 999, "stopped meanwhile: a fresh start");
        assert_eq!(
            gone.routed(),
            vec![
                (Call::RemoteProbe, Route::Alias),
                (Call::RemoteProbe, Route::Node(LN01.into())),
                (Call::RemoteProbe, Route::Alias),
                (Call::EnsureRemoteBinary, Route::Alias),
                (Call::StartRemote, Route::Alias),
            ]
        );

        let elsewhere = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            false,
            Some(true),
            |_, _| Ok(ProbeRun::Ran(None)),
        );
        let (out, _) = try_resolve(&elsewhere, false).await;
        assert!(
            format!("{:#}", out.unwrap_err()).contains("doesn't see host's manifest"),
            "a machine without the shared home is never where a daemon starts"
        );
        assert_eq!(elsewhere.calls(), vec![Call::RemoteProbe; 3]);
    }

    /// A name this machine resolves somewhere else than the cluster does is
    /// never dialed from here (a search domain can turn it into an unrelated
    /// host — and hand that host the password); it only travels inside the
    /// cluster.
    #[tokio::test]
    async fn a_node_this_machine_resolves_elsewhere_is_only_reached_inside_the_cluster() {
        let fake = FakeOps {
            local: vec!["203.0.113.9".parse().unwrap()],
            ..pool(
                manifest_on("login1", Some(chimaera_core::BUILD_ID), 42),
                false,
                Some(true),
                |route, m| match route {
                    Route::NodeViaAlias(n) if n == "login1" => seen_from("login1", m, true, None),
                    other => panic!("dialed {other:?}"),
                },
            )
        };
        let ((manifest, ..), _) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 42);
        assert_eq!(*fake.route.borrow(), Route::NodeViaAlias("login1".into()));
    }

    /// The user's ssh config can send the direct dial anywhere (a
    /// ProxyCommand with a fixed target ignores `HostName`). Landing back on
    /// the node we started from proves nothing about the name there — the
    /// in-cluster route decides, and here finds the daemon alive on ln01.
    #[tokio::test]
    async fn a_direct_dial_redirected_back_here_is_not_a_renamed_host() {
        let fake = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            false,
            Some(true),
            |route, m| match route {
                Route::Node(_) => seen_from(LN02, m, false, Some(true)),
                Route::NodeViaAlias(_) => seen_from(LN01, m, true, None),
                Route::Alias => unreachable!(),
            },
        );
        let ((manifest, ..), _) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 42, "attaches to ln01's live daemon");
        assert_eq!(
            fake.calls(),
            vec![Call::RemoteProbe; 3],
            "no fresh start from ln02's verdict"
        );
        assert_eq!(*fake.route.borrow(), Route::NodeViaAlias(LN01.into()));
    }

    /// The node's name no longer exists in the cluster (decommissioned or
    /// renamed): its daemon went with it, so a fresh start on the landed node
    /// is safe — and the only case a foreign manifest yields one unrouted.
    #[tokio::test]
    async fn a_daemon_whose_node_no_longer_exists_is_replaced_where_we_landed() {
        let fake = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            false,
            Some(false),
            |route, _| panic!("dialed {route:?} for a node that doesn't resolve"),
        );
        let ((manifest, ..), phases) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 999);
        assert_eq!(
            fake.routed(),
            vec![
                (Call::RemoteProbe, Route::Alias),
                (Call::EnsureRemoteBinary, Route::Alias),
                (Call::StartRemote, Route::Alias),
            ]
        );
        assert_eq!(phases, vec!["probing", "starting"]);
    }

    /// A renamed host: the manifest's old name still leads to the node we
    /// landed on, so the landed probe's verdict was local after all.
    #[tokio::test]
    async fn a_renamed_host_keeps_its_local_verdict() {
        let fake = pool(
            manifest_on("old-name.cluster.edu", Some(chimaera_core::BUILD_ID), 42),
            true,
            Some(true),
            |_, m| seen_from(LN02, m, true, None),
        );
        let ((manifest, ..), _) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 42);
        assert_eq!(*fake.route.borrow(), Route::Alias, "one node — no route");
        assert_eq!(
            fake.routed().last().map(|(_, route)| route.clone()),
            Some(Route::NodeViaAlias("old-name.cluster.edu".into())),
            "only the in-cluster route may prove a rename"
        );
    }

    /// A manifest's node name is data from a remote disk: anything but a
    /// plain host name is refused before it reaches ssh's argv or a
    /// ProxyCommand's shell.
    #[tokio::test]
    async fn a_hostile_node_name_is_never_dialed() {
        let fake = pool(
            manifest_on("ln01;touch${IFS}/tmp/x", Some(chimaera_core::BUILD_ID), 42),
            false,
            Some(true),
            |route, _| panic!("dialed {route:?}"),
        );
        let (out, _) = try_resolve(&fake, false).await;
        assert!(format!("{:#}", out.unwrap_err()).contains("not a plain host name"));
        assert_eq!(fake.calls(), vec![Call::RemoteProbe]);
    }

    /// A route learned by an earlier connect goes first — straight to the
    /// daemon's node, no detour through wherever the pool lands.
    #[tokio::test]
    async fn a_learned_route_is_probed_first() {
        let fake = pool(
            manifest_on(LN01, Some(chimaera_core::BUILD_ID), 42),
            false,
            Some(true),
            |_, m| seen_from(LN01, m, true, None),
        );
        *fake.route.borrow_mut() = Route::Node(LN01.into());
        let ((manifest, ..), phases) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 42);
        assert_eq!(
            fake.routed(),
            vec![(Call::RemoteProbe, Route::Node(LN01.into()))]
        );
        assert_eq!(phases, vec!["probing"]);
    }

    /// A learned route that no longer answers starts over from the alias —
    /// here the daemon has since been started on the node the alias lands on.
    #[tokio::test]
    async fn a_stale_learned_route_starts_over() {
        let fake = FakeOps {
            probe: Some(Box::new(|route| match route {
                Route::Node(_) => {
                    ssh_failed("ssh: connect to host ln01.cluster.edu port 22: No route to host")
                }
                _ => seen_from(
                    LN02,
                    &manifest_on(LN02, Some(chimaera_core::BUILD_ID), 77),
                    true,
                    None,
                ),
            })),
            ..FakeOps::base()
        };
        *fake.route.borrow_mut() = Route::Node(LN01.into());
        let ((manifest, ..), _) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 77);
        assert_eq!(
            fake.routed(),
            vec![
                (Call::RemoteProbe, Route::Node(LN01.into())),
                (Call::RemoteProbe, Route::Alias),
            ]
        );
        assert_eq!(*fake.route.borrow(), Route::Alias);
    }

    /// The route's ssh options: a node route overrides only `HostName`; the
    /// via-alias route adds a `-W` first leg over the alias's own master,
    /// with its `%` escaped for the outer ssh's expansion.
    #[cfg(unix)]
    #[test]
    fn route_options_pin_the_node() {
        assert!(route_opts("pool", &Route::Alias).is_empty());
        assert_eq!(
            route_opts("pool", &Route::Node(LN01.into())),
            vec!["-o".to_string(), format!("HostName={LN01}")]
        );
        let via = route_opts("pool", &Route::NodeViaAlias(LN01.into()));
        assert_eq!(via[..2], ["-o".to_string(), format!("HostName={LN01}")]);
        assert_eq!(via[2], "-o");
        let proxy = via[3]
            .strip_prefix("ProxyCommand=")
            .expect("a ProxyCommand");
        assert!(proxy.starts_with("ssh "), "{proxy}");
        assert!(proxy.ends_with(" -W %h:%p 'pool'"), "{proxy}");
        assert!(
            proxy.contains("%%C"),
            "ControlPath token survives the outer expansion: {proxy}"
        );
        assert!(
            !proxy.contains("HostName"),
            "the first leg is the alias's own master: {proxy}"
        );
        assert!(master_proxy_command("pool", Some(LN01)).contains(&format!("-o HostName={LN01}")));
        // The alias reaches a local shell and ssh's own `%` expansion.
        assert!(master_proxy_command("a;b%h'c", None).ends_with(r"-W %h:%p 'a;b%%h'\''c'"));
    }

    #[test]
    fn node_names_are_validated_before_ssh_sees_them() {
        for ok in [LN01, "login1", "login-a.cluster.example", "node_7"] {
            assert!(valid_node_name(ok), "{ok}");
        }
        for bad in [
            "",
            "-oProxyCommand=x",
            ".hidden",
            "a b",
            "a;b",
            "$(id)",
            "a%C",
            "a\"b",
        ] {
            assert!(!valid_node_name(bad), "{bad}");
        }
        let (a, b): (std::net::IpAddr, std::net::IpAddr) = (
            "10.0.0.1".parse().unwrap(),
            "171.67.99.169".parse().unwrap(),
        );
        assert_eq!(
            routes_to(LN01, &[a, b], &[b]),
            vec![Route::Node(LN01.into()), Route::NodeViaAlias(LN01.into())],
            "the direct dial reaches an address the cluster means"
        );
        assert_eq!(
            routes_to("sh04-ln03", &[a], &[b]),
            vec![Route::NodeViaAlias("sh04-ln03".into())],
            "resolved elsewhere here (a cluster's bare names: 10.x inside, public outside)"
        );
        assert_eq!(
            routes_to(LN01, &[a], &[]),
            vec![Route::NodeViaAlias(LN01.into())]
        );
        assert_eq!(
            routes_to(LN01, &[], &[a]),
            vec![Route::NodeViaAlias(LN01.into())]
        );
    }

    #[test]
    fn only_network_level_failures_try_another_route() {
        let failure = |stderr: &str| ProbeFailure {
            status: "exit status: 255".to_string(),
            stderr: stderr.to_string(),
        };
        for net in [
            "ssh: Could not resolve hostname ln01: Name or service not known",
            "ssh: connect to host ln01 port 22: Connection timed out",
            "ssh: connect to host ln01 port 22: Connection refused",
            "kex_exchange_identification: read: Connection reset by peer",
            "Connection timed out during banner exchange",
        ] {
            assert!(failure(net).network_level(), "{net}");
        }
        for auth in [
            "u@ln01: Permission denied (gssapi-with-mic,password).",
            "Host key verification failed.",
            "Received disconnect from 1.2.3.4 port 22:2: Too many authentication failures",
        ] {
            assert!(!failure(auth).network_level(), "{auth}");
        }
        assert_eq!(
            failure("Welcome to the cluster\nu@ln01: Permission denied (password).\n").to_string(),
            "u@ln01: Permission denied (password).",
            "ssh's own last line, not the banner"
        );
    }

    // --- failures that end a connect, and the binary paths -----------------

    /// A probe that failed says nothing about the host: the scheduler cached
    /// from an earlier connect must not answer "a cluster, connected" (the app
    /// would stamp it connected and drop its saved windows), and "nothing
    /// running" must not start a daemon. One probe, then the error.
    #[tokio::test]
    async fn a_failed_first_probe_never_answers_from_the_cached_scheduler() {
        for scheduler in [Scheduler::Slurm, Scheduler::None] {
            let fake = FakeOps {
                scheduler,
                probe: Some(Box::new(|_| {
                    ssh_failed(
                        "ssh: connect to host login.example.edu port 22: Operation timed out",
                    )
                })),
                ..FakeOps::base()
            };
            let (out, _) = try_resolve(&fake, false).await;
            let err = out.expect_err("an unreachable host is an error");
            assert!(err.downcast_ref::<ClusterHost>().is_none(), "{err:#}");
            assert!(
                format!("{err:#}").starts_with("could not reach host: ssh: connect to host"),
                "{err:#}"
            );
            assert_eq!(fake.calls(), vec![Call::RemoteProbe], "{scheduler:?}");
        }
    }

    /// A changed host key, a refused sign-in, or too many keys ends the
    /// connect at the first probe with a plain message: no version probe, no
    /// download, no second route — each would dial (and prompt) again.
    #[tokio::test]
    async fn a_fatal_probe_failure_stops_the_connect_at_once() {
        for (stderr, says) in [
            ("@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\nHost key verification failed.", "never edits known_hosts"),
            ("u@login.example.edu: Permission denied (publickey,password).", "refused the sign-in"),
            ("Received disconnect from 10.0.0.1 port 22:2: Too many authentication failures\nDisconnected from 10.0.0.1 port 22", "too many sign-in attempts"),
        ] {
            for learned in [Route::Alias, Route::Node(LN01.into())] {
                let fake = FakeOps {
                    route: RefCell::new(learned.clone()),
                    probe: Some(Box::new(move |_| ssh_failed(stderr))),
                    ..FakeOps::base()
                };
                let (out, _) = try_resolve(&fake, true).await;
                let err = format!("{:#}", out.expect_err("fatal"));
                assert!(err.contains(says), "{err}");
                assert_eq!(
                    fake.routed(),
                    vec![(Call::RemoteProbe, learned)],
                    "nothing else dials: {err}"
                );
            }
        }
    }

    #[test]
    fn fatal_ssh_failures_are_named_plainly() {
        let host_key = fatal_ssh_failure("cluster", "Host key verification failed.").unwrap();
        assert!(host_key.contains("cluster's host key"), "{host_key}");
        let denied = fatal_ssh_failure_with(
            "cluster",
            "Welcome!\nu@cluster: Permission denied (publickey).\n",
            |_| None,
        )
        .unwrap();
        assert_eq!(
            denied,
            "cluster refused the sign-in (u@cluster: Permission denied (publickey)). Check the \
             user, key or password ssh uses for it."
        );
        for not_fatal in [
            "ssh: connect to host cluster port 22: Connection refused",
            "kex_exchange_identification: read: Connection reset by peer",
            ASKPASS_CANCELLED,
            "Permission denied, please try again.",
            // A remote tool's error, not ssh's sign-in verdict.
            "chimaera: reading ~/.chimaera: Permission denied (os error 13)",
            "",
        ] {
            assert_eq!(fatal_ssh_failure("cluster", not_fatal), None, "{not_fatal}");
        }
    }

    /// A public key among the refused methods gets the machine's hint on a
    /// line of its own; any other refusal, or no hint, leaves the plain one.
    #[test]
    fn a_refused_public_key_carries_the_agent_hint() {
        let hint = |host: &str| Some(format!("hint for {host}"));
        for stderr in [
            "u@cluster: Permission denied (publickey).",
            "u@cluster: Permission denied (publickey,password).",
            "u@cluster: Permission denied (gssapi-with-mic,publickey,keyboard-interactive).",
        ] {
            let why = fatal_ssh_failure_with("cluster", stderr, hint).unwrap();
            let (plain, extra) = why.split_once('\n').expect(&why);
            assert!(plain.starts_with("cluster refused the sign-in ("), "{why}");
            assert!(plain.ends_with("ssh uses for it."), "{why}");
            assert_eq!(extra, "hint for cluster", "{why}");
        }
        for stderr in [
            "u@cluster: Permission denied (password).",
            "u@cluster: Permission denied (gssapi-with-mic,keyboard-interactive).",
            "u@cluster: Permission denied (publickey-hostbound-v00@openssh.com).",
        ] {
            let why = fatal_ssh_failure_with("cluster", stderr, |_| panic!("hint read")).unwrap();
            assert!(!why.contains('\n'), "{why}");
        }
        let why = fatal_ssh_failure_with(
            "cluster",
            "u@cluster: Permission denied (publickey).",
            |_| None,
        )
        .unwrap();
        assert!(!why.contains('\n'), "{why}");
        // Not a refusal: the hint is never read.
        let host_key =
            fatal_ssh_failure_with("cluster", "Host key verification failed.", |_| panic!())
                .unwrap();
        assert!(host_key.contains("host key"), "{host_key}");
    }

    /// The update uploads the new binary while the old daemon still serves
    /// (it keeps its inode across the rename): an upload that fails leaves it
    /// running — the stop never happens.
    #[tokio::test]
    async fn a_failed_upload_never_stops_the_running_daemon() {
        let fake = FakeOps {
            probe_manifest: Some(fake_manifest(Some("old.1"), 42)),
            alive: true,
            sessions: Some(0),
            resolved_bin: PathBuf::from("/tmp/chimaera"),
            deploy_fails: true,
            ..FakeOps::base()
        };
        let (out, _) = try_resolve(&fake, false).await;
        assert!(format!("{:#}", out.unwrap_err()).contains("quota"));
        assert_eq!(
            fake.calls(),
            vec![
                Call::RemoteProbe,
                Call::RemoteSessionsCount,
                Call::ResolveLocalBinary,
                Call::DeployBinary,
            ],
            "no StopRemote after a failed upload"
        );
    }

    /// A fresh start that came up as another build (an installed release
    /// that could not be replaced, an explicit `--binary`) is outdated, not
    /// current.
    #[tokio::test]
    async fn a_fresh_start_of_another_build_is_reported_outdated() {
        let fake = FakeOps {
            start_manifest: fake_manifest(Some("old.1"), 999),
            ..FakeOps::base()
        };
        let ((manifest, outdated, live), _) = run_resolve(&fake, false).await;
        assert_eq!(manifest.pid, 999);
        assert!(outdated, "a mismatched daemon is never reported as current");
        assert_eq!(live, None);
    }

    #[tokio::test]
    async fn a_fresh_dev_start_accepts_the_selected_artifact() {
        let fake = FakeOps {
            home: RemoteHome::Dev,
            matches_binary: true,
            start_manifest: fake_manifest(Some("separate.1"), 999),
            ..FakeOps::base()
        };
        let ((_, outdated, _), _) = run_resolve(&fake, false).await;
        assert!(!outdated);
    }

    #[test]
    fn installed_binary_action_upgrades_another_release() {
        use InstalledBinary::*;
        assert_eq!(installed_binary_action(None, "1.2.0"), Install);
        assert_eq!(installed_binary_action(Some("0.0.1"), "1.2.0"), Install);
        assert_eq!(installed_binary_action(Some("1.2.0"), "1.2.0"), Keep);
        assert_eq!(installed_binary_action(Some("1.1.0"), "1.2.0"), Upgrade);
        assert_eq!(installed_binary_action(Some("1.3.0"), "1.2.0"), Upgrade);
    }

    #[test]
    fn release_metadata_parse_tells_missing_from_refused() {
        let parse =
            |v: serde_json::Value| parse_release_meta(&v, "chimaera-x86_64-unknown-linux-musl");
        assert!(parse(serde_json::json!({"message": "Not Found"}))
            .unwrap()
            .is_none());
        let refused = parse(serde_json::json!({"message": "API rate limit exceeded"})).unwrap_err();
        assert!(refused.to_string().contains("rate limit"), "{refused}");
        let release =
            |assets: serde_json::Value| serde_json::json!({"tag_name": "v1.2.3", "assets": assets});
        assert!(parse(release(serde_json::json!([{"name": "other"}])))
            .unwrap()
            .is_none());
        let ok = parse(release(serde_json::json!([{
            "name": "chimaera-x86_64-unknown-linux-musl",
            "browser_download_url": "https://example.invalid/a",
            "digest": "sha256:abc"
        }])))
        .unwrap()
        .unwrap();
        assert_eq!(
            (ok.version.as_str(), ok.url.as_str(), ok.sha256.as_str()),
            ("1.2.3", "https://example.invalid/a", "abc")
        );
        let no_digest = parse(release(serde_json::json!([{
            "name": "chimaera-x86_64-unknown-linux-musl",
            "browser_download_url": "https://example.invalid/a"
        }])))
        .unwrap_err();
        assert!(no_digest.to_string().contains("no checksum"), "{no_digest}");
    }

    #[tokio::test]
    async fn sha256_file_streams_the_known_digest() {
        let path =
            chimaera_core::test_support::temp_path(format!("chimaera-sha-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            sha256_file(&path).await.unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::remove_file(&path).ok();
    }

    #[cfg(unix)]
    #[test]
    fn ssh_failure_line_is_sshs_own_last_line() {
        use std::os::unix::process::ExitStatusExt;
        let status = std::process::ExitStatus::from_raw(255 << 8);
        assert_eq!(
            ssh_failure_line(
                b"Welcome to the cluster\n\nssh: Could not resolve hostname x\n\n",
                &status
            ),
            "ssh: Could not resolve hostname x"
        );
        assert_eq!(
            ssh_failure_line(b"  \n", &status),
            format!("ssh exited {status}")
        );
    }

    #[cfg(unix)]
    #[test]
    fn interactive_and_node_proxy_commands_ride_the_right_master() {
        let argv = interactive_ssh_argv("login.example.edu");
        assert_eq!(argv.first().map(String::as_str), Some("ssh"));
        assert!(argv.contains(&"ControlMaster=auto".to_string()), "{argv:?}");
        assert_eq!(&argv[argv.len() - 2..], ["-t", "login.example.edu"]);
        let pinned = node_proxy_command("login.example.edu", &Route::Node(LN01.into()));
        assert!(pinned.contains(&format!("-o HostName={LN01}")), "{pinned}");
        for route in [Route::Alias, Route::NodeViaAlias(LN01.into())] {
            let proxy = node_proxy_command("login.example.edu", &route);
            assert!(!proxy.contains("HostName="), "{route:?}: {proxy}");
            assert!(proxy.ends_with("-W %h:%p 'login.example.edu'"), "{proxy}");
        }
    }

    /// A user whose own config says `StrictHostKeyChecking yes` keeps it:
    /// the TOFU option (a command-line `-o` beats the config file) is left
    /// out for that alias only, on every path that dials it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stricter_user_host_key_setting_wins() {
        assert_eq!(
            ssh_g_value(
                "user jane\nstricthostkeychecking true\nport 22\n",
                "stricthostkeychecking"
            ),
            Some("true")
        );
        assert_eq!(ssh_g_value("user jane\n", "stricthostkeychecking"), None);
        for (value, stricter) in [
            (Some("true"), true),
            (Some("yes"), true),
            (Some("ask"), false),
            (Some("accept-new"), false),
            (Some("false"), false),
            (None, false),
        ] {
            assert_eq!(stricter_than_tofu(value), stricter, "{value:?}");
        }

        let has_tofu =
            |args: Vec<String>| args.iter().any(|a| a.starts_with("StrictHostKeyChecking"));
        let fake = FakeSsh::install(
            "strict",
            r#"case "$*" in *strict.example.edu*) printf 'user jane\nstricthostkeychecking true\nmacs hmac-sha2-512,umac-128@openssh.com\n';; *) printf 'stricthostkeychecking ask\n';; esac"#,
        );
        learn_ssh_config("strict.example.edu").await;
        learn_ssh_config("tofu.example.edu").await;
        learn_ssh_config("strict.example.edu").await;
        assert_eq!(
            fake.calls().len(),
            2,
            "learned once per alias: {:?}",
            fake.calls()
        );
        assert!(!has_tofu(ssh_opts("strict.example.edu")));
        // The same pass learns the MACs list (only Windows acts on it).
        assert_eq!(
            HOST_MACS
                .lock()
                .unwrap()
                .get("strict.example.edu")
                .map(String::as_str),
            Some("hmac-sha2-512,umac-128@openssh.com")
        );
        assert!(!HOST_MACS.lock().unwrap().contains_key("tofu.example.edu"));
        let node = node_ssh_base("strict.example.edu", &Route::Alias);
        assert!(!has_tofu(
            node.as_std()
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        ));
        assert!(has_tofu(ssh_opts("tofu.example.edu")));
        assert!(
            has_tofu(ssh_opts("never-learned.example.edu")),
            "the default stays TOFU"
        );
    }

    /// The `/tmp` control-dir fallback is a name any local user can create
    /// first; a directory open to others is refused (no multiplexing beats a
    /// socket dir someone else controls), a fresh one is made private.
    #[cfg(unix)]
    #[test]
    fn the_shared_control_dir_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-cm-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let fresh = root.join("chimaera-fresh").join("cm");
        assert!(prepare_control_dir(&fresh, Some(&root)));
        for dir in [fresh.parent().unwrap(), fresh.as_path()] {
            let mode = std::fs::metadata(dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
        }
        let planted = root.join("chimaera-planted");
        std::fs::create_dir(&planted).unwrap();
        std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(!prepare_control_dir(&planted.join("cm"), Some(&root)));
        assert!(!planted.join("cm").exists(), "nothing created inside it");
        // What an earlier build made (ours, 0755: nobody else could write
        // into it) is tightened and kept, so its master keeps working.
        let earlier = root.join("chimaera-earlier");
        std::fs::create_dir_all(earlier.join("cm")).unwrap();
        for dir in [earlier.as_path(), &earlier.join("cm")] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(prepare_control_dir(&earlier.join("cm"), Some(&root)));
        let mode = std::fs::metadata(&earlier).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_dir_all(&root).ok();
    }

    /// The daemon start line reaches `sh` through every login shell — tcsh
    /// reads a bare `>> log 2>&1` as a syntax error — and its fallback ends
    /// 0 under dash, where `disown` does not exist.
    #[cfg(unix)]
    #[test]
    fn start_line_runs_under_every_login_shell() {
        use std::os::unix::fs::PermissionsExt;
        let exe = |path: &Path, body: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let line = start_line(RemoteHome::Real, true);
        // As sshd runs it (the login shell, through `sh_wrap`), and as each
        // POSIX shell that can be the remote's `/bin/sh` reads it.
        let mut runs: Vec<(String, String)> = login_shells()
            .into_iter()
            .map(|shell| (shell.to_string(), sh_wrap(&line)))
            .collect();
        runs.extend(
            ["sh", "dash", "bash"]
                .into_iter()
                .filter(|shell| login_shells().contains(shell))
                .map(|shell| (format!("{shell} (as /bin/sh)"), line.clone())),
        );
        for (fallback, daemonize) in [
            // `serve --daemonize` works: one start, nothing in the background.
            (false, "echo \"$CHIMAERA_NOT_A_CLUSTER $*\" > \"$HOME/started\"; exit 0"),
            // A pre-flag binary rejects it: the setsid/nohup fallback runs.
            (true, "case \"$*\" in *--daemonize*) exit 2;; esac; echo \"$CHIMAERA_NOT_A_CLUSTER $*\" > \"$HOME/started\""),
        ] {
            for (i, (label, script)) in runs.iter().enumerate() {
                let shell = label.split(' ').next().unwrap();
                let home = chimaera_core::test_support::temp_path(format!(
                    "chimaera-start-{}-{i}-{fallback}",
                    std::process::id()
                ));
                let _ = std::fs::remove_dir_all(&home);
                exe(&home.join(".chimaera/bin/chimaera"), daemonize);
                // macOS has no setsid(1); the fallback only needs one that execs.
                exe(&home.join("tools/setsid"), "exec \"$@\"");
                let out = std::process::Command::new(shell)
                    .args(["-c", script])
                    .env("HOME", &home)
                    .env("PATH", format!("{}:/usr/bin:/bin", home.join("tools").display()))
                    .output()
                    .expect("spawn shell");
                assert!(
                    out.status.success(),
                    "{label} fallback={fallback}: {} {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr)
                );
                let started = home.join("started");
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while !started.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let args = std::fs::read_to_string(&started).unwrap_or_default();
                let want = if fallback { "1 serve\n" } else { "1 serve --daemonize\n" };
                assert_eq!(args, want, "{label} fallback={fallback}");
                assert!(home.join(".chimaera/logs").is_dir(), "{label}");
                std::fs::remove_dir_all(&home).ok();
            }
        }
    }

    /// The staged upload replaces the installed binary only when it is all
    /// there and answers `--version` as chimaera; anything else is removed
    /// and the installed one stays, under every login shell.
    #[cfg(unix)]
    #[test]
    fn install_staged_script_replaces_only_a_working_copy() {
        use std::os::unix::fs::PermissionsExt;
        let installed = "#!/bin/sh\necho 'chimaera 1.0.0'\n";
        for shell in login_shells() {
            let dir = chimaera_core::test_support::temp_path(format!(
                "chimaera-install-{}-{shell}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let bin = dir.join("chimaera");
            let staged = dir.join("chimaera.new");
            let run = |body: &str, size_delta: i64| {
                std::fs::write(&bin, installed).unwrap();
                std::fs::write(&staged, body).unwrap();
                std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o644)).unwrap();
                let size = (body.len() as i64 + size_delta) as u64;
                run_script(
                    shell,
                    &install_staged_script(&bin.display().to_string(), size),
                )
            };
            let good = "#!/bin/sh\necho 'chimaera 2.0.0'\n";
            let out = run(good, 0);
            assert!(
                out.status.success(),
                "{shell}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(std::fs::read_to_string(&bin).unwrap(), good, "{shell}");
            assert!(!staged.exists(), "{shell}");

            for (body, delta, why) in [
                (good, 1, "copied"),
                ("#!/bin/sh\necho 'sh: 1: Syntax error'\n", 0, "Syntax error"),
                ("#!/bin/sh\nexit 1\n", 0, "no output"),
            ] {
                let out = run(body, delta);
                assert_eq!(
                    out.status.code(),
                    Some(STAGED_BINARY_BROKEN_EXIT),
                    "{shell} {why}"
                );
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains(why),
                    "{shell}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert_eq!(
                    std::fs::read_to_string(&bin).unwrap(),
                    installed,
                    "{shell} {why}: untouched"
                );
                assert!(!staged.exists(), "{shell} {why}: removed");
            }
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    // --- the fake transport: ssh/scp argv and exit codes, no network --------

    /// Points this thread's ssh/scp at a script that logs its argv (one line
    /// per call, the program first) and then runs `body`.
    #[cfg(unix)]
    struct FakeSsh {
        dir: PathBuf,
    }

    #[cfg(unix)]
    impl FakeSsh {
        fn install(tag: &str, body: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = chimaera_core::test_support::temp_path(format!(
                "chimaera-fake-ssh-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let script = dir.join("transport");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n{body}\n",
                    dir.join("argv.log").display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            FAKE_TRANSPORT.with(|f| *f.borrow_mut() = Some(script));
            FakeSsh { dir }
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.join("argv.log"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }
    }

    #[cfg(unix)]
    impl Drop for FakeSsh {
        fn drop(&mut self) {
            FAKE_TRANSPORT.with(|f| *f.borrow_mut() = None);
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    /// `stop_remote`'s exit code is its wire: gone, still running, and a wait
    /// whose ssh dropped — decided by one non-interactive `kill -0`.
    #[cfg(unix)]
    #[tokio::test]
    async fn stop_remote_maps_the_wait_exit_codes() {
        let host = "stop.example.edu";
        {
            let _fake = FakeSsh::install("stop-gone", "exit 0");
            stop_remote(host, 42).await.expect("gone");
        }
        {
            let _fake = FakeSsh::install("stop-alive", "exit 4");
            let err = stop_remote(host, 42).await.unwrap_err().to_string();
            assert!(err.contains("still running"), "{err}");
        }
        {
            let fake = FakeSsh::install(
                "stop-dropped",
                r#"case "$*" in *BatchMode=yes*) exit 1;; esac; exit 255"#,
            );
            stop_remote(host, 42)
                .await
                .expect("the re-check found it gone");
            let calls = fake.calls();
            assert_eq!(calls.len(), 2, "{calls:?}");
            assert!(
                calls[1].contains("BatchMode=yes"),
                "the re-check never prompts: {}",
                calls[1]
            );
        }
        {
            let _fake = FakeSsh::install(
                "stop-dropped-alive",
                r#"case "$*" in *BatchMode=yes*) exit 0;; esac; exit 255"#,
            );
            assert!(stop_remote(host, 42).await.is_err());
        }
    }

    /// The start line reaches the remote through `sh_wrap` (a tcsh or fish
    /// login shell can't read it bare), then the one wait exec hands back the
    /// manifest.
    #[cfg(unix)]
    #[tokio::test]
    async fn start_remote_sends_a_wrapped_start_line_then_waits_once() {
        let manifest = serde_json::to_string(&fake_manifest(Some("b.1"), 999)).unwrap();
        let fake = FakeSsh::install(
            "start",
            &format!(
                "case \"$*\" in *serve*) exit 0;; esac; \
                 printf '\\n%s\\n%s\\n%s\\npid=999\\n' '{MANIFEST_BEGIN}' '{manifest}' '{MANIFEST_END}'"
            ),
        );
        let started = start_remote("start.example.edu", RemoteHome::Real, false)
            .await
            .unwrap();
        assert_eq!(started.pid, 999);
        let calls = fake.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(
            calls[0].contains("start.example.edu sh -c 'mkdir -p $HOME/.chimaera/logs; "),
            "{}",
            calls[0]
        );
        assert!(
            calls[1].contains("start.example.edu sh -c '"),
            "{}",
            calls[1]
        );
    }

    /// The tunnel never prompts (`BatchMode`) and never reads stdin; a
    /// refused sign-in read off its stderr is a plain error — not a
    /// `TunnelPhaseError`, which the library and the app retry on a fresh
    /// port — while a bind clash still is one, with ssh's line attached.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_tunnel_is_not_retried_but_a_bind_clash_is() {
        let host = "tunnel.example.edu";
        let local = ephemeral_port().unwrap();
        {
            let fake = FakeSsh::install(
                "tunnel-denied",
                "echo 'jane@tunnel.example.edu: Permission denied (publickey).' >&2; exit 255",
            );
            let err = open_proven_tunnel(host, local, 4600, "token")
                .await
                .unwrap_err();
            assert!(err.downcast_ref::<TunnelPhaseError>().is_none(), "{err:#}");
            assert!(
                format!("{err:#}").contains("refused the sign-in"),
                "{err:#}"
            );
            let calls = fake.calls();
            assert_eq!(
                calls.len(),
                1,
                "no -O cancel for a forward never registered: {calls:?}"
            );
            assert!(calls[0].starts_with("ssh "), "{}", calls[0]);
            assert!(calls[0].contains("BatchMode=yes"), "{}", calls[0]);
            assert!(
                calls[0].contains(&format!("-N -L {local}:127.0.0.1:4600 {host}")),
                "{}",
                calls[0]
            );
        }
        {
            let _fake = FakeSsh::install(
                "tunnel-bind",
                "echo 'bind [127.0.0.1]:1: Address already in use' >&2; exit 255",
            );
            let err = open_proven_tunnel(host, local, 4600, "token")
                .await
                .unwrap_err();
            let phase = err.downcast_ref::<TunnelPhaseError>().expect("retryable");
            assert!(phase.0.contains("Address already in use"), "{}", phase.0);
        }
    }

    /// A direct node forward whose mux client handed the forward to the
    /// master but whose listener never came up is cancelled on that master
    /// (by its exact spec) — dropping the child leaves the master holding
    /// the local port. A child that failed outright registered nothing, so
    /// nothing is cancelled.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_delegated_forward_that_never_listened_is_cancelled_on_the_master() {
        let host = "cancel.example.edu";
        let local = ephemeral_port().unwrap();
        let spec = format!("{local}:node01:9999");
        {
            let fake = FakeSsh::install("cancel-delegated", "exit 0");
            let forward = spawn_direct_node_tunnel(host, &Route::Alias, "node01", local, 9999)
                .await
                .unwrap();
            assert!(
                prove_forward(host, &Route::Alias, local, &spec, forward, "t", 1, 1)
                    .await
                    .is_err()
            );
            let calls = fake.calls();
            assert_eq!(calls.len(), 2, "{calls:?}");
            assert!(
                calls[0].contains(&format!("-N -L {spec} {host}")),
                "{}",
                calls[0]
            );
            assert!(
                calls[1].contains(&format!("-O cancel -L {spec} {host}")),
                "{}",
                calls[1]
            );
        }
        {
            let fake = FakeSsh::install("cancel-failed", "exit 255");
            let forward = spawn_direct_node_tunnel(host, &Route::Alias, "node01", local, 9999)
                .await
                .unwrap();
            assert!(
                prove_forward(host, &Route::Alias, local, &spec, forward, "t", 1, 1)
                    .await
                    .is_err()
            );
            assert_eq!(fake.calls().len(), 1, "{:?}", fake.calls());
        }
    }
}
