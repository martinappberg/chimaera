# chimaera-remote — SSH orchestration for `connect`

Orientation for coding agents. This crate drives the system `ssh`, `scp` and `curl`
to reach a Chimaera daemon on another host. It probes the host, deploys the binary,
starts or reuses the daemon, and opens port-forward tunnels. On a cluster it runs
the short Slurm commands and opens the second hop to a job's compute node. All of
that shares one ssh connection per host, over one of two transports: an OpenSSH
ControlMaster, or one ssh running `chimaera relay` (also in this crate).
Parent map: repo-root [AGENTS.md](../../AGENTS.md). Behavior: the
[remote connect](../../docs/features/remote-connect.md) and
[clusters](../../docs/features/compute.md) feature pages.

**Scope.** Two clients share this library: the CLI (`crates/chimaera/src/connect.rs`,
`status.rs`, `compute.rs`) and the native app (`crates/chimaera-app/src/shell/`,
`askpass.rs`). Both speak the same protocol to a host.

**Not owned here.** The daemon and `chimaera job-host` live in `chimaera-server`
([map](../chimaera-server/AGENTS.md)). The Slurm parsers, `LaunchSpec`, the job
script and the cluster-folder records live in `chimaera-core` (`slurm.rs`,
`cluster.rs`; [map](../chimaera-core/AGENTS.md)). The askpass UI and window
management live in the app ([map](../chimaera-app/AGENTS.md)). The browser-pane
proxy's compute-node hop lives in the server's `proxy.rs`.

## File map

| File | What it owns |
|---|---|
| `hosts.rs` | `HostEntry` + `HostsStore`: saved aliases in `~/.chimaera/hosts.json`. Each mutation is a locked read-modify-write (`hosts.json.lock`, shared by the CLI and the app). `normalize_alias` strips a typed `ssh ` prefix and refuses whitespace or a leading `-`. |
| `cluster.rs` | Cluster jobs and workspaces from the client: `overview`, `facts`, the cluster folder (`read_config`/`write_config`/`add_workspace`/`list_dir`), startup commands, `start_job`/`stop_job`/`record_end`, setups and agent rules, `ensure_cluster_binary`, and the job-host client (`host_status`/`host_open`/`host_close`). Sections follow its `// ---` headers. |
| `transport.rs` | The seam every remote call goes through: `TransportKind` (`ControlMaster` / `Relay` / `Direct`) and how it is chosen per alias (`transport_kind`: `CHIMAERA_SSH_TRANSPORT`, then the host's `transport` in `hosts.json`, then the platform default), `exec` (`ExecSpec`), `upload`, `forward`, `node_forward`, `spawn` (`RemoteChild`), `ForwardChild`, and the relay connection table (`relay_conn`, `dial`, `raise`, `clear_wedged_relay`, `disconnect`). |
| `relay/frame.rs` | The relay's wire: frame layout and limits, `Hello` and version agreement (`agree`), the `Open` stream kinds (`exec`, `tcp`, `put`), `Close`, `Reset`. |
| `relay/mux.rs` | The multiplexer both ends run: per-stream credit windows, the control → interactive → bulk writer, the stream limit and the receive ceiling, protocol errors that end the connection. Stream ids reach the relay in increasing order or it ends the connection, so the client takes an id and queues its `OPEN` under one lock (`Mux::open`): streams are opened from several threads at once. |
| `relay/server.rs` | `chimaera relay`, the remote end (`serve`): runs commands through the login shell in their own process group, dials out for `tcp`, writes `put` files, hangs up what it started when a stream or the connection ends. |
| `relay/client.rs` | The local end (`Client`): `exec`, `spawn`, `put`, `tunnel`, `ping`. |
| `ssh_stdin.rs` | How a relay's ssh is spawned so that it reads its stdin quickly on Windows (an overlapped named pipe plus the Windows OpenSSH port's own fd-state variable; a plain pipe elsewhere). |
| `relay/bootstrap.rs` | The POSIX `sh` script the one ssh runs to find or receive a chimaera and become the relay, and the parser for its marked lines. |
| `relay/mod.rs` | The handshake, the stream ↔ socket bridge, and `run_stdio` (the subcommand's entry: one thread, refuses a terminal). |
| `lib.rs` | Everything else, in the sections below. Unit tests are the `mod tests` at the end of the file (roughly its last third). |

`lib.rs` sections, in file order:

| Section | Main items |
|---|---|
| ssh processes | `ASKPASS_ALIAS_ENV`, `ASKPASS_CANCELLED`, `multiplexing`, `transport_command` (+ the test-only `FAKE_TRANSPORT`), bounded child output (`CHILD_STDOUT_MAX_BYTES`, `output_bounded`), `control_path`/`control_dir`/`prepare_control_dir`, `ssh_opts`, `mac_opts`/`mac_option` (Windows: no umac-128 MAC), `learn_ssh_config`, `ssh_base`/`scp_cmd`, `interactive_ssh_argv`. What `transport.rs` builds an ssh from. |
| `// --- Round-robin login nodes` | `Route` (`Alias`/`Node`/`NodeViaAlias`), the `ROUTES` map, `route_of`. |
| Connect types | `Phase`, `ConnectOpts`, `ClusterHost`, `LoginDaemon`, `RemoteHome`, `Decision` + `update_decision`, `TunnelPhaseError`, `Tunnel`. |
| Master health | `cancel_master_forward`, `clear_wedged_master`, `bounded_mux_ssh`, `http_alive`, `http_alive_authed`. |
| Decision phase | `RemoteOps` (trait) + `SshOps`, `locate`, `resolve_daemon`, `connect`, `raise_transport`, `locate_daemon`. |
| Probe | The framed-manifest scripts, `Probe`, `ProbeFailure`, `fatal_ssh_failure`, `remote_probe`, `detect_scheduler`, `scheduler_of`, `remote_sessions_count`, `stop_remote`. |
| Binary | `remote_target`, `dist_dir`, `release_triple`, `parse_release_meta`, `fetch_release_binary`, `resolve_local_binary` + `resolve_binary_for`, `deploy_binary` + `install_staged_script`, `ensure_remote_binary` + `installed_binary_action`, `start_line`, `start_remote`. |
| Tunnel | `pick_local_port`, `Forward` + `spawn_forward` + `StderrTail`, `spawn_tunnel`, `open_proven_tunnel`, `prove_forward`, `wait_for_port`, `ssh_run`, `SSH_ONESHOT_SECS`. |
| `// --- Workspace jobs` | `ComputeRung` (`Direct`/`SshAdopt`), `ComputeTunnel`, `master_proxy_command`, `node_ssh_base`, `connect_compute_node`, `tunnel_proven`. |

## State owners

All state is per process. A relaunch relearns it.

- **ControlMaster sockets.** `control_path` puts them at `data_dir()/cm/%C`. If that path is too long for `sun_path`, `control_dir` uses a short `/tmp/chimaera-<hash>/cm` instead. Both levels of that fallback must be ours and 0700 (`chimaera_core::ensure_private_dir`; a 0755 one we own is tightened); otherwise ssh runs with `ControlPath=none`.
- **`HOST_KEY_STRICT`.** Per alias, whether the user's `ssh -G` says `StrictHostKeyChecking yes`. Learned by `learn_ssh_config` at each public entry that dials; unlearned = TOFU.
- **`HOST_MACS`.** Per alias, the effective `MACs` list from the same `ssh -G`. Read only on Windows (`mac_opts`).
- **Windows ssh never negotiates a umac-128 MAC.** The client Windows ships (OpenSSH_for_Windows 9.5p2) computes `umac-128-etm@openssh.com` and `umac-128@openssh.com` wrongly and dies with "Corrupted MAC on input" before authentication against a server that picks one (no chacha20, aes-ctr first). `mac_opts` adds a `MACs=` option to every ssh and scp on Windows — in `ssh_opts` and in `node_ssh_base`, the one builder with its own list: the host's learned list without the two (so a `MACs` line of the user's keeps its choices), or `MACs=-…` against ssh's default when nothing was learned. A new ssh call that skips `ssh_opts` needs it too.
- **`ROUTES`.** The learned `Route` per alias. Tunnels, stops, session counts, compute tunnels and wedge checks all read it.
- **`SCHEDULERS`.** The scheduler the last detecting probe found per host.
- **The transport per alias.** `transport_kind(host)`; the host's saved choice is read from `hosts.json` once per process (`HOST_KINDS`) and replaced by `set_host_transport`, so a choice another process saves (the CLI's `connect --transport` while the app runs) reaches this one at its next start. A build that predates the `transport` field drops it when it rewrites `hosts.json`, as with `login_serve`. Windows has no ControlMaster, so asking for one there gets `Direct`. Whenever the transport is not `ControlMaster`, `multiplexing(host)` is false: `ssh_opts` emits `ControlMaster=no`/`ControlPath=none` and the `-O check/exit/cancel` operations return at once.
- **Relay connections.** `CONNS` in `transport.rs`: one per `(alias, route)`, owning its ssh child. The slot is locked across a dial (concurrent first calls share one login). A dial that fails answers the callers that were waiting on it and nobody after them; a refusal of a no-prompt (`BatchMode`) dial never answers a caller that may prompt; a dial dropped half way (a cancelled connect) answers its waiters as a cancelled sign-in, so none of them prompts in its place. A connection is closed 10 minutes after its last use (each hand-out counts, as each command does for `ControlPersist`). Nothing survives the process: a CLI command's relay connection ends with the command, and the app closes all of them at exit (`disconnect_all`; an ssh child is not ended with its parent on every platform). A copy over it (the bootstrap's binary, `upload`) is bounded by progress, never by total time: `while_moving` gives up after `STALL_SECS` with no byte moved. Spawn a relay's ssh through `ssh_stdin::spawn`, never with `Stdio::piped()` for stdin: Windows' ssh reads a plain piped stdin at 0.13–0.3 MB/s and the overlapped pipe at megabytes a second (the `#[ignore]`d test in `ssh_stdin.rs` re-measures it against an sshd). A connection remembers the file its bootstrap sent and where the script said it put it (`Conn.sent`; `bin/chimaera`, or `bin/chimaera-relay` beside an older build), and `ensure_remote_binary` skips its copy only for that same file at the daemon's own path: a build that went beside an older one is not the connect's binary in place. On Windows each long-lived ssh the transport holds (a relay's, a forward's) is in a job that ends with this process (`Owned`), so a killed app leaves no `ssh.exe` and nothing ssh started.
- **`HostsStore`.** The host list. Every mutation re-reads the file under `hosts.json.lock` (5 s bounded wait, then unlocked). It refuses to save when the file existed but could not be read.
- **`cluster.rs` caches.** `QUEUES` (queue per host, also saved to `data_dir()/cluster-queues/` so the 60 s floor holds across processes), `FLIGHTS` (one exec per host at a time), `FACTS` (discovery, `FACTS_TTL` = 24 h).
- **`Tunnel` / `ComputeTunnel`.** Each owns its `ForwardChild`: an ssh child, or over the relay a listener in this process whose connections are streams. A forward that the master holds stays bound until `close()` cancels it with `ssh -O cancel`; a relay forward is never held by anything else (`mux_delegated` is false) and ends with its connection.

## Invariants (breaking these is a review failure)

- **Never name a real cluster or site.** No cluster, site or institution names go in code, comments, tests or docs. Use generic examples (`cluster`, `login.example.edu`).
- **One connection per destination, through `transport.rs`.** A remote command, copy, forward or long-lived command goes through `transport::exec` / `upload` / `forward` / `spawn`, never an ssh command line built at the call site: that is what makes it work over both transports. Every ssh that is run goes through `ssh_opts` (`ControlMaster=auto`, `ControlPersist=10m` for the ControlMaster transport; `StrictHostKeyChecking=accept-new` unless the user's own config is stricter). A new connection can ask the user for a password or 2FA again.
- **A failed relay connection reads as a failed ssh.** Exit status 255 and a stderr whose last line is the reason, so `fatal_ssh_failure`, `ProbeFailure::cancelled` / `network_level` and the 255 retries need no second code path. The last line is ssh's own when ssh failed by itself (it exited 255 during the dial, or printed something after the connection came up); otherwise it is ours, and what ssh printed (a login banner, a known_hosts note) stays above it, never as the reason. Keep it that way when adding a call.
- **The relay never listens and serves one client.** Only the client opens streams; there is no stream kind that binds or accepts, and a second `HELLO` ends the relay. It exits when its stdin closes and hangs up the process groups it started. The frame header and `HELLO` never change shape; anything else changes behind a protocol version both ends agree on (`relay/frame.rs`).
- **The relay is not a forwarder to anywhere.** sshd's `AllowTcpForwarding` / `PermitOpen` / `DisableForwarding` do not reach a user process, so `relay/server.rs` keeps its own list (`Targets::allows`) and resets any other `tcp` stream: the relay host's loopback on ports ≥ 1024 (the daemon), port 22 of any host (a node's sshd, the first leg of an ssh), and ports ≥ 1024 on a node named by this account's `j/<job>/host.json` (`chimaera_core::cluster::job_host_nodes`; a job-host and its workspaces). A new call site that needs another target adds it there, with the reason. On the client, the listener an ssh dials as its first leg is `RelayForward::hop`: `127.0.0.1` only, one connection, then closed; a tunnel a browser uses is `RelayForward::listen`.
- **A relay refusal is not exit 255.** A stream the relay resets on a live connection (`StreamError::Refused`) reads as status 126 (`REFUSED_STATUS`) with "the relay on <host> refused the command: …"; 255 is only the connection.
- **An exec's deadline covers its wait for the connection.** `relay_exec`: a `batch` call gets its connection inside `secs` (the wait for the slot and a dial of its own); a call that may prompt waits at most `secs` for the slot, then dials outside the deadline under the dial's own bounds. A dial dropped by a batch caller's deadline answers its batch waiters with a plain failure, never as a cancelled sign-in.
- **The mux is bounded on every queue.** Per-stream windows; `MAX_BUFFERED` across streams (a frame past it resets that stream; the reader never pauses, or `WINDOW` and `PONG` would stop with it); `MAX_CONTROL_QUEUED` control frames waiting for the writer (past it the connection ends). Queue a control frame through `Shared::control`, never `ctrl.send`, and never with `streams` locked.
- **A `put` never writes its target in place.** It writes `<name>.part-<pid>-<n>` beside it and renames when every byte is there; any other end removes that file.
- **A failed probe decides nothing.** Only a probe that ran may read the cached scheduler or conclude "nothing running". A refused host key, a refused sign-in, or too many keys (`fatal_ssh_failure`) ends the connect at once with a plain message; chimaera never edits `known_hosts`.
- **Never reimplement the ssh client.** The user's `~/.ssh/config` (ProxyJump, keys, 2FA) applies because this crate runs the system `ssh`, over the relay too: the relay is what one ordinary ssh login runs. On Windows that is the built-in OpenSSH, which has no ControlMaster; the relay is how connections are shared there.
- **Set the askpass alias per child.** `ASKPASS_ALIAS_ENV` goes on each ssh/scp process. A process-global value would show one host's prompt in another host's window.
- **`connect` is the CLI's and the app's shared path.** Change it once, here. `RemoteOps` methods take `&impl Fn(Phase)`, not `&dyn`. A `dyn` makes the `connect` future `!Send` and breaks the app's `spawn`.
- **Resolve and upload the binary before you stop a daemon.** A failed fetch or upload must not leave a host without a daemon (the running one keeps its inode across the rename). `stop_remote` sends SIGTERM only and never SIGKILL.
- **Auto-deploy.** A release fetches the matching release asset and verifies its sha256 before running it. `deploy_binary` copies to `bin/chimaera.new` and renames it only when its size matches and it answers `--version` as chimaera. A running daemon or job keeps its old inode.
- **Dev builds never touch the real home.** `RemoteHome::current()` comes from the build (`is_dev_build`). A dev build uses `~/.chimaera-dev` and never deploys a release binary.
- **`chimaera serve` is a literal string.** A dev home is an env prefix (`serve_env`), never a flag.
- **Prove a tunnel with an authenticated HTTP response.** A bare TCP accept is not proof: after sleep, a dead forward still accepts. `open_proven_tunnel` and `tunnel_proven` require an authenticated 200.
- **Judge a manifest only on its own node.** In a login-node pool, `locate` routes to the manifest's node. If that node cannot be reached, it returns an error, not "dead". A second daemon would resume the same sessions.
- **Clusters run nothing on the login node.** Without `login_serve`, `connect` returns `ClusterHost` and starts nothing. (Over the relay transport, `chimaera relay` is there for as long as the client's connection is: no port, no timers, bounded memory, gone when the connection closes.) `cluster.rs` sends each script on stdin (`sh -s`), never in argv: argv is visible to every user of a shared node. Query `squeue` at most once per `SQUEUE_FLOOR` (60 s) per host.
- **The job-host second hop.** `connect_compute_node` tries `Direct` first: the login master forwards to `node:port`. Then it tries `SshAdopt`: ssh to the node, with the first leg relayed through the login master by `-W`. The `SshAdopt` leg uses `ControlPath=none`. If both fail, it returns an error and the job keeps running. Over the relay both rungs are `tcp` streams on the login connection: to `node:port`, and to the node's sshd (the node ssh dials a local listener with `HostKeyAlias=<node>`, so the node's key is still checked under its own name).
- **Bound every child.** Each exec has a wall-clock deadline and capped stdout/stderr, and stdin is `/dev/null` unless it feeds a script. A forward's stderr is drained into a 4 KiB tail. The login tunnel runs in `BatchMode`; a refused sign-in on it is a plain error, never a `TunnelPhaseError` (those are retried on a fresh port).
- **A tunnel's local end is free on both loopbacks.** `pick_local_port` takes a port free on `127.0.0.1` and on `[::1]` (where the host has IPv6), and refuses a `--local-port` another process holds on `[::1]` (a check before ssh binds, not a hold: ssh only warns when its `[::1]` bind fails): `ssh -L` with no bind address listens on both, and a browser tries `[::1]` first for the daemon's app origins (`<label>.localhost`, [browser pane](../../docs/features/browser-pane.md#app-origins-each-app-on-an-origin-of-its-own)).
- **Remote command lines are POSIX `sh`.** The login shell may be tcsh or fish, so every script, the start line included, goes through `sh_wrap`.
- **Shared-home writes are unique-temp + `mv`; compare-and-swaps run inside a `mkdir` lock; `job.json` changes field by field (`update_job`), never from a stale copy.**

## Checks

- `cargo test -p chimaera-remote`. The decision phase is tested through a fake `RemoteOps`. The ssh command lines are tested through `FakeSsh` (tests only): a script stands in for ssh/scp, logs each argv and answers with canned stderr and exit codes. The relay is tested without ssh, over in-process pipes (`relay/tests.rs`), and `transport.rs`'s tests run the seam against an in-process relay (`TEST_KIND`, `TEST_RELAY`); both run on every platform.
- `cargo test -p chimaera` adds the real `chimaera relay` process over its pipes (`tests/relay_process.rs`) and, on Unix, `connect` end to end against a local sshd over each transport (`tests/connect_sshd.rs`; skipped without a usable sshd unless `CHIMAERA_SSHD_E2E=1`, which CI sets). `stop_script`, `probe_script`, `start_wait_script`, `start_line` and `install_staged_script` run under every installed login shell.
- CI has no remote host beyond that loopback sshd. To verify a runtime change, connect a dev build to a real host: `just app-dev-isolated`, or the CLI's `connect <host>`. A dev build uses `~/.chimaera-dev` on both ends. Report what you ran and observed. See the [develop skill](../../.claude/skills/develop/SKILL.md).
