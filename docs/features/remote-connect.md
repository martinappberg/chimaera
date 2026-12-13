# Remote connect (SSH orchestration)

`chimaera connect <host>` brings up a Chimaera daemon on a remote ssh host — a dev server or
an HPC login node — and forwards a local port to it, so the same UI drives work on the machine
that owns it. The daemon is auto-deployed, the ssh multiplexing and auth are handled for you,
and the native app uses the exact same library. This is what makes Chimaera an HPC tool and not
just a local one.

**Where it lives (shared):** the library is `crates/chimaera-remote/src/{lib.rs,hosts.rs}`
(thorough in-code docs), with the two ssh transports behind `transport.rs` and the relay in
`relay/`; the CLI driver is `crates/chimaera/src/connect.rs`; the native app's
host management wraps it in `crates/chimaera-app/src/shell/connect.rs` + `askpass.rs`. UI:
`web-ui/src/lib/net/native.ts` (the Tauri bridge), `web-ui/src/lib/workspace/{AskpassModal,
ReauthOverlay}.svelte`, and the remote-hosts section of `HomeScreen.svelte`. CI exercises both transports against loopback sshd.
The decision phase uses a fake `RemoteOps` for repeatable failure cases. See also [native-app.md](native-app.md) for the windows/host-management UI.

Opening a connected host reuses its tunnel. The remote daemon serves the UI, and a
new tunnel port starts with an empty browser cache. The UI build includes gzip copies
of the startup scripts and styles, including Home, so the first open transfers fewer
bytes without making the login node compress them. Subsequent opens on the same port
can reuse the cached files. The entry document is always fetched afresh.

## Connection settings and repair

**Automatic updates.** When the desktop app relaunches after an update, it reconnects to
previously connected, still-saved hosts, including ones without an open window. Other hosts
are checked on their next connection. A configured Slurm cluster refreshes the binary for
future jobs without restarting running jobs.

For a different daemon build, the app checks for work before deployment and again before
stopping the daemon. An integrated shell at a prompt can restart if it owns the foreground
and has no jobs that depend on it. Restorable chats can restart between turns if the sleep checks
pass and no child processes are detected. Active or scheduled work, plugin jobs, an agent
install or update in progress (a launch's background update included), a sign-in in progress,
agent terminals and uncertain results defer the restart. An older daemon that ignores the probe
option counts all live sessions.

On Unix the probe checks process parents and groups, and on Linux each shell's session, including on
cluster login nodes with older versions of `ps`. An incomplete process list defers the update.

On Linux, a single-process background job such as `nohup sleep 300 &` can keep running
through a restart. It must be a direct child of a ready shell that leads a separate
process group, or a job a subshell left in that shell's session (`(nohup job > out.log 2>&1 &)`),
ignore hangups and have only regular files or `/dev/null` open, including all
three standard streams. A job such as `(job > /dev/tty &)` still writes to the terminal
and defers the update. The daemon checks the process itself, regardless of its command
name. Pipelines, stopped jobs, agent children and uncertain results still defer the update.
It also defers if it would need to inspect more than 16 jobs or 32 descriptors per job.
The fresh shell has no job-control history for a surviving process. An application can
still depend on other services or the lifetime of a cluster allocation.

While connected, the desktop app checks a deferred update every 30 seconds through the
tunnel. It waits for saved edits and an idle host, then retries without forcing a restart.
A retry copies the binary only when the host's installed one differs from it (sha256), so a
host whose restart keeps being deferred is not sent the same build every 30 seconds. A recount
after the copy that cannot run (a link that dropped during it) defers like a busy one. Once the
old daemon is being stopped, the stop and the new start run to the end even if the connect is
cancelled or the app stops waiting, so the host is never left without a daemon.
Opening the remote window offers **Keep working** or **Restart and update**. The latter can
end background commands and watchers. Chats and tabs can return, but shell processes start
fresh. Older remote UIs retain their own update controls until upgraded.

For separate development builds on Linux the client can compare the running executable
under `/proc` with the selected artifact by SHA-256. A new PID after deployment and a
different build stamp are separate facts. The same PID still indicates an incomplete restart,
and release builds still require a matching build.

Every saved remote's Home row has a **⋯** connection-settings action. Detected clusters
also show the scheduled-jobs/login-host switch on first connection; see
[cluster setup](compute.md#detection-and-cluster-mode).

**Repair Chimaera…** opens an inline confirmation in this dialog. It reinstalls the
current app's daemon executable through `connect_host(updateDaemon: true)`, preserving
workspaces, settings, saved chats, and agent installations. Regular remotes restart their
daemon; the confirmation explains that running agents and shells stop. A cluster in
scheduled-job mode only replaces its executable: no login daemon starts or stops, and
running jobs continue on their current inode. New jobs use the repaired build. Failures
stay in the dialog with a retry; success is reported only after the connect operation
completes. Repair does not fix SSH credentials or cluster policy restrictions.

Implementation: `RemoteSettingsDialog.svelte` + `HomeScreen.svelte`, the existing native
connect flight, and `resolve_daemon`'s explicit-update paths (including missing daemons
and cluster-only connections). Replacement resolution precedes any daemon stop.

## The connect flow

- **What & when.** Connect to (and stand up a daemon on) a remote host, then open a tunnelled
  window onto it.
- **How it's used (CLI).** `chimaera connect <host> [--local-port N] [--binary PATH] [--no-open]
  [--update-daemon] [--transport relay|controlmaster|direct|default]`. The tunnel's local end is the remote port when it is free locally on both
  `127.0.0.1` and `[::1]`, else a free one; a `--local-port` another process holds on `[::1]` is
  refused, since the window's browser panes look there first for their app origins
  ([browser pane](browser-pane.md#app-origins-each-app-on-an-origin-of-its-own)). Progress phases (probing / updating / downloading / installing /
  starting / tunneling) stream to the UI. In the native app, **Add machine** on the home screen does
  the same and lists that host's workspaces inline.
- **Where it lives.** `chimaera-remote/src/lib.rs` (`connect`, `resolve_daemon`, `Tunnel`,
  `deploy_binary`, `start_remote`, `fetch_release_binary`, `spawn_tunnel`), `hosts.rs`
  (`HostsStore`, `normalize_alias`).
- **The steps.** (1) **Normalize** the alias (strip a typed `ssh ` prefix, reject flags/whitespace).
  (2) **Probe** (`resolve_daemon` → `remote_probe`): ONE ssh exec runs a POSIX-sh script — sent as
  `sh -c '…'`, because sshd hands the command to the user's *login* shell, which may be tcsh or
  fish — that prints `~/.chimaera/manifest.json` between begin/end markers (an echoing `~/.bashrc`
  cannot corrupt it) plus the pid it tested and a `kill -0` verdict; the client cross-checks that
  pid against the manifest, and a disagreement is an error, never "dead" (every separate exec
  through the ControlMaster costs a channel-open RTT and a remote fork — ~300-500 ms on a loaded
  login node). The same exec reports the node it ran on; a manifest written on another node is
  located there first (see *Login-node pools* below) → *Reuse* if a matching-build daemon runs;
  if builds differ, count live sessions and *Update* if provably idle (or `--update-daemon`), else
  *ConnectOutdated*; no daemon → *fresh start*.
  (3) **Resolve the binary** to deploy — explicit `--binary`, else auto-fetch the matching
  musl/darwin release build (sha256-verified); the `~/.chimaera/dist/` stash feeds **dev connects
  only** (a stash build is the `0.0.1` sentinel, which relocates its state to `~/.chimaera-dev` and
  can never serve the real home) — always **before**
  stopping any running daemon (a failed fetch must never strand a host with no daemon). (4) **Deploy**
  via `scp` (staged `.new` + `mv -f`, renamed only once the copy has every byte and answers
  `--version` as chimaera; an update uploads while the old daemon still serves, then stops it, so a
  failed upload leaves it running), **start** (`chimaera serve --daemonize`, which forks +
  `setsid(2)`s in-process so it needs no util-linux `setsid`/`nohup` and works on any POSIX remote —
  Linux, macOS, BSD; falls back to `setsid nohup … & disown` for a pre-flag remote binary; the
  start line rides `sh -c` like every other script, so a tcsh or fish login shell can run it; then ONE
  more exec runs a remote POSIX-sh loop that waits ≤15 s for the manifest + a live pid and prints
  it framed — not 15 client-side polls; a dropped ssh channel retries the wait once, and a host with
  no usable `sleep` is reported as such instead of the loop spinning to a false verdict).
  (5) **Tunnel** (`ssh -N -L` with `ExitOnForwardFailure`), wait for the local listener, then
  require a bearer-authenticated health 200 through that exact forward before publishing
  `connected` and opening `http://127.0.0.1:{port}/#token={token}&host={alias}`. A listener that
  merely accepts is not ready.

## Clusters: nothing on the login node

- **What.** The same probe exec also reports whether the host's login shell reaches a
  batch scheduler (Slurm, PBS, LSF). On such a host `connect` starts, updates and attaches
  to nothing: it answers a typed `ClusterHost` (`crates/chimaera-remote/src/lib.rs`),
  which the app shows as a cluster row and the CLI explains. Workspaces there run as Slurm
  jobs instead — see [compute.md](compute.md).
- **Every automatic path inherits it** — launch restore, reconnect after sleep or a 401, a
  job window healing its connection — because they all go through the one connect flight.
- **The override** "Run Chimaera on the login node" (per host, `hosts.json` `login_serve`;
  the CLI's `--login-node`) turns a cluster back into a regular remote, for clusters whose
  admins allow it. Off unless set; an older build rewriting `hosts.json` turns it off.
  The CLI and the app change `hosts.json` under one lock (`hosts.json.lock`), each change
  re-read from disk first, so neither writes back a stale copy over the other's.

## One connection per host: the two transports

Everything chimaera does on a host — the probe, the binary copy, the daemon start, the tunnel,
every cluster command, the hop to a compute node — shares one authenticated ssh connection, so a
password or 2FA host asks **once** per connect. Two transports do the sharing, behind one
interface (`crates/chimaera-remote/src/transport.rs`); callers ask for a command's output, a
file copy, a port forward or a long-lived command and never build an ssh command line.

- **ControlMaster** (the default on macOS and Linux). Each call is its own `ssh`/`scp` process
  riding one OpenSSH master per host. Details under *One ControlMaster per host* below.
- **Relay** (the default on Windows, whose built-in OpenSSH has no ControlMaster; opt-in
  elsewhere). The client runs **one** long-lived `ssh <host>`, whose remote command is a small
  `sh` script that becomes `chimaera relay`. Commands, file copies and tunnels are streams
  multiplexed over that connection's stdin and stdout. The login is still the system `ssh`, so
  `~/.ssh/config` (ProxyJump, keys, 2FA) applies unchanged. A command the relay refuses exits 126
  with the reason on stderr, as a shell does, and the connection stays up.
- **Direct**: one ssh login per call (`ControlMaster=no`, `ControlPath=none`). What Windows did
  before the relay; kept as a way out for a host where the relay cannot run. Password and 2FA
  hosts prompt once per call.

**Choosing.** `chimaera connect <host> --transport relay|controlmaster|direct` saves the choice
on the host (`"transport"` in `hosts.json`, the file the app reads too; `default` forgets it).
Each process reads a host's choice once: an app that is already running keeps the transport it
started with, and takes a choice the CLI saved the next time it starts. The
`CHIMAERA_SSH_TRANSPORT` environment variable overrides it for one process. Asking for
`controlmaster` on Windows gets `direct`. A build from before the relay does not know the
field and drops it when it next saves the host list (as an older build drops `login_serve`):
the host is back on its platform's default until the choice is made again.

**What the relay is.** `chimaera relay` is a hidden subcommand of the same binary. It serves the
one ssh that started it and nothing else: it listens on no socket (the protocol has no stream
kind that listens, binds or accepts), runs commands through the login shell as sshd does, sleeps
in `read` while idle (no timers, one thread), and exits when the connection closes, hanging up
whatever it was still running. A daemon started through it has detached and keeps running. On a
cluster it is the one chimaera process on the login node while a window is connected, beside the
read-only `browse`.

**How the relay starts.** The script checks `<home>/bin/chimaera relay --probe`. If the host has
no chimaera, or one too old to relay for this client, the script asks for one and the client
sends it over the same connection — the release asset `connect` would deploy (sha256 verified)
or `--binary` — so a first connect is still one sign-in. An older daemon binary is left in
place and the relay copy goes beside it (`bin/chimaera-relay`): replacing a daemon's binary
stays the connect flow's decision. The script says which of the two places it used, and only a
build that became `bin/chimaera` itself counts as the connect's binary in place: beside an older
one, the connect still installs its own before it starts a daemon from there. Both ends
announce the protocol versions they speak and settle on the newest one they share.

**How long a copy may take.** Sending the binary, like any copy over the relay, has no limit
on its whole duration: it fails only once nothing has moved for two minutes, and the log says
how far it has come every half minute. A dev build sends its file once: the fresh start's own
redeploy is skipped when this connection's start just put that very file at the daemon's own
path. A copy (`put`) is written to a file of its own beside the target and takes the target's
name once every byte is there, so one cut short leaves what was there untouched. Its own file
is removed when the copy fails or the connection ends (the relay waits a few seconds for that
before it exits); what a relay killed outright leaves is removed by the next relay to start on
that host, or, when that relay ran on another login node of a shared home, once it has not
been written to for an hour.

**The ssh that ships with Windows and its stdin.** Everything the client sends rides the one
ssh's stdin. Windows' own `ssh.exe` reads an ordinary piped stdin on a new thread per read, a
few KiB at a time: 0.13–0.3 MB/s on a loopback sshd with no network in the way (a first copy
of an 80 MB build to a real host took over eight minutes). Its own `scp` gets megabytes a
second through the same ssh by handing it a pipe opened for overlapped I/O and saying so in an
environment variable the port's programs pass their children. The relay's ssh is started the
same way (`ssh_stdin.rs`): 4–9 MB/s on that loopback. An ssh that does not know the variable
ignores it. What ssh writes back was never slow (6 MB/s through an ordinary pipe).

**What rides it.** Commands (`exec`: stdin, stdout, stderr, exit code, the output caps of an
ssh call). The binary copy (`put`). The tunnel to the daemon, the direct forward to a compute
node, and the first leg of an ssh into a compute node (`tcp`: a local listener in the client
whose connections become streams the relay dials out for — the node ssh checks the node's host
key under its own name, with no `ProxyCommand`). An attached job's `srun` (a long-lived `exec`;
the relay hangs it up when its stream or the connection ends). Each stream has its own
flow-control window and interactive streams are written before file copies, so a keystroke
never waits behind the rest of a copy: only behind what the copy had already put on the link,
at most one 256 KiB window (about two seconds on a 130 KB/s uplink, unnoticeable on a fast
one).

**A command's deadline** counts from the call, as an ssh call's does. A background call that
never prompts gets its connection inside its deadline too (the wait behind another caller's
sign-in, and a dial of its own). A call that may prompt waits at most its deadline behind
somebody else's sign-in or binary copy, then fails as timed out; a sign-in of its own is not
cut short by the command's few seconds and is bounded separately (the login, a copy that
still moves, the relay's start).

**Where the relay connects.** sshd honors a site's forwarding settings (`AllowTcpForwarding`,
`PermitOpen`, `DisableForwarding`); the relay is a process of the user's that those do not
reach, so it is deliberately not a port forwarder to anywhere. It connects only to: the login
host's own loopback on unprivileged ports (the user's daemon); port 22 of any host (a login or
compute node's sshd, where the ssh that follows still authenticates); and unprivileged ports on
the nodes this account's own jobs run on, as the cluster folder's `j/<job>/host.json` names
them (a job-host and its workspaces). Anything else is refused with a message that says so,
and the connection goes on. A node the relay has not seen in those records is looked for in a
fresh read before it is refused (reads are at least two seconds apart, so the answer can take
that long), so a job that started a moment ago is found; the refusal then says the node is not
one of the account's job nodes and to try again if its job has only just started. Only the 100
newest job folders are read. On a site with ssh forwarding turned off the relay therefore still
carries those three, which `ssh -L` there would not. On the client, the listener a compute-node
ssh dials as its first leg is on `127.0.0.1`, takes that one connection and closes: it is not
a way to the node for anything else on the machine.

**A refused stream is not a dropped connection.** When the relay says no to one command (it
could not start it, too many streams are open), the call returns exit status 126 and "the relay
on <host> refused the command: …", not ssh's 255, so nothing retries or reports it as an
unreachable host.

**When it drops.** The relay holds no state. A dropped connection fails every stream at once
and closes the forwards (their local listeners go with it, so nothing keeps accepting on a
dead link); the daemon and its sessions are untouched. The next call dials again — one prompt —
and the tunnel is proven with an authenticated request as always. A failure is reported the way
a failed `ssh` is (exit 255 with ssh's own words), so a refused sign-in, a cancelled prompt and
a changed host key read the same over both transports. When ssh did not fail by itself (a stall,
a relay that would not start), the reason is chimaera's own and a login banner is never shown
as it; a relay that cannot be installed says what the host said (a full disk, a binary that
does not run there).

**Who shares a sign-in.** Calls that arrive while a connection is being raised wait for it and
share its result. If it fails, they get the same answer and nobody prompts again, with one
exception: a background call that could not prompt (a poll) never answers for a click that
can. A connect cancelled half way through its sign-in tells the calls queued behind it that
the sign-in was cancelled, so none of them opens a prompt in its place.

**How long it stays.** A connection is closed 10 minutes after its last use (a short command
every minute keeps it, as it keeps a ControlMaster). *Disconnect* closes the tunnel and leaves
the connection to that timer, so a reconnect within it does not sign in again. Quitting the
app closes every connection: no ssh of the app's and no `chimaera relay` on a host outlives it.
On Windows that holds for an app that is killed or crashes as well: each ssh the transport
holds is in a job the system ends with the app, together with anything that ssh started (a
`ProxyCommand`, a `ProxyJump`'s own ssh).

**Limits.** The relay connection belongs to the process that opened it: the app signs in once
per host, but each `chimaera` CLI command signs in once (a ControlMaster outlives the command
that raised it). The CLI opens no terminals; `ssh <host>` is the user's own.
A login-node pool routes as before: a pinned node gets its own relay connection, and a node
reached through the alias rides the alias's connection. Design and reasons:
[SSH relay](../design/ssh-relay-plan.md).

**Login-node terminals ride the connection.** The app's login-node terminal
([clusters](compute.md)) is a stream on the host's relay connection (protocol 2's `pty`
stream): the relay starts the login shell on a pseudo-terminal of its own, and resizes
and hangs it up when the window does. The terminal session the daemon runs locally holds a
small bridge (the app's own executable, `--relay-terminal`; behind `cmd.exe` on Windows)
that reaches the app over a one-use, token-gated loopback endpoint and puts the console in
raw mode; the token is in a 0600 file the bridge removes, never in argv. Opening it asks for
nothing. When the host's chimaera is older than protocol 2 the relay has no terminals, and
the terminal is an `ssh -t` in the local PTY that signs in itself, as before, until the
host's chimaera is updated and the connection is dialed again. Over the ControlMaster and
Direct transports the terminal is always `ssh -t`.

**On Windows**, Chimaera keeps the built-in OpenSSH client off the two umac-128 MACs, which that client
(OpenSSH_for_Windows 9.5p2) computes wrongly: against a server that picks one, the connection ended
before sign-in with "Corrupted MAC on input". Every ssh and scp Chimaera starts there carries a `MACs`
option: the host's own effective list (a `MACs` line in your ssh config included) without those two.

**On Windows**, askpass uses the app exe itself as `SSH_ASKPASS` (`SSH_ASKPASS_REQUIRE=force`)
over a token-gated loopback relay (the askpass helper's, unrelated to the ssh relay above), the token compared in constant time (`chimaera_core::tokens_equal`, as every other token check) and the helper's wait for the reply capped at about 3 min 20 s, past the relay's own 3 minute prompt timeout, after which ssh ends as a cancel. The
"one ControlMaster per host" behavior below describes the ControlMaster transport.

**On Windows**, a sign-in refused with `publickey` among its methods says why when this machine's
agents explain it, on a line under the plain refusal (`key_agent.rs`). The built-in OpenSSH gets
agent keys only from the OpenSSH Authentication Agent service (`ssh-agent`), which a fresh install
leaves disabled, and it never reads Pageant unless `IdentityAgent` points at Pageant's named pipe. So
when Pageant runs and the host's `IdentityAgent` (or `SSH_AUTH_SOCK`) isn't Pageant's, the hint names
Pageant's `--openssh-config` option and its pipe; otherwise, when no agent of the user's own is set and
the service is disabled or stopped, it gives the PowerShell that starts it. It reads the service's
registry `Start` value and the `\\.\pipe\` listing: no administrator, and nothing is changed.
`IdentityAgent none` or a running service leaves the plain refusal. Mac and Linux are unchanged.

## Key behaviors & gotchas

- **One ControlMaster per host** (the ControlMaster transport). Every ssh/scp call rides one chimaera-owned master
  (`ControlMaster=auto`, `ControlPersist=10m`, `Compression=yes`): the user authenticates **once**
  (password or 2FA/Duo, inherited from `~/.ssh/config` — the ssh client is never reimplemented),
  and every subsequent command/tunnel/window multiplexes it. Compression is negotiated at master
  creation — a master that predates the upgrade (alive, or within its 10m persist window) keeps
  running uncompressed until it expires; mux clients can't change it.
- **In-app auth.** ssh has no tty under the native shell, so an `SSH_ASKPASS` relay surfaces the raw
  prompt (password, keyboard-interactive Duo passcode) in `AskpassModal.svelte`; a prompt that names
  no password takes a code macOS offers from Mail or Messages, such as a texted Duo passcode
  ([native app](native-app.md#mailed-codes-stay-out-of-text-fields-macos)). Prompts **queue**
  (ssh asks sequentially). Every ssh/scp child stamps its host alias into the relay, so a remote
  window sees auth only for its own host; a local home window remains the fallback for startup
  restore or a first connection made before any remote window exists. The native shell enforces
  that boundary on targeted events, pending-list reads, and answers using the immutable host scope
  it registered when the window opened — a daemon-served page cannot widen it client-side. Startup
  registers a home fallback before launching restored remote connects when only local workspace
  windows were persisted, so an early password or 2FA prompt always has an eligible surface.
  When another host is still connecting or updating, opening a connected remote or its workspace
  leaves local Home in place for later prompts. Chimaera focuses or creates a separate window
  scoped to the requested host. If an SSH prompt for another host is already waiting, Home asks
  the user to finish it first.
  A local Home that enters a local workspace while an SSH flight or prompt is active first creates a
  successor Home; only after that succeeds does the promoted workbench lose cross-host fallback
  access and hand any visible pending prompt to the successor. If the successor cannot be created,
  promotion is rolled back so authentication is never stranded. Local workspace windows therefore
  never retain the fallback identity, and cross-daemon navigation stays non-privileged until the
  allowed destination document commits; page reports may update workspace state but cannot rewrite
  the shell-registered host.
  Compute windows store their login-host askpass identity separately from the composite per-job
  tunnel key, so the shape of an ordinary SSH alias can never imply access to another host's prompt.
- **Cancel means cancel.** OpenSSH reads a failed askpass as an *empty answer* and asks again —
  three times per auth method, then the next method — so no exit status or output can end a
  prompt; only ending ssh itself does. A cancelled (or timed-out) prompt gets an explicit
  `cancelled` relay reply — a secret always ends in a newline and that never does, so Enter on a
  prompt (an empty secret) stays an answer, and a relay that refused or died, replying nothing,
  is no cancel: ssh keeps its old "no answer" — the helper exits 75, and its shim (unix
  `askpass.sh`) sends `SIGTERM` to the ssh that ran it after leaving
  `authentication cancelled` on stderr. Only Escape or the modal's cancel button cancels; a
  click on the backdrop does not, since a cancel now ends the attempt. `resolve_daemon` and `locate` read that line
  off a probe's failure — the first probe (before the cached scheduler is consulted, so a known
  cluster cannot land as "connected"), a learned route's, and a pool alias's node probe — and
  stop the connect: an unreachable host reads as "nothing running" and would carry on into a
  fresh ssh (version probe, release download, scp), each asking again.
  The row shows "authentication cancelled"; there is no automatic retry, only the normal Retry.
- **A prompt ends with the ssh that asked.** On Windows a server that closes a sign-in left
  unanswered (about two minutes on the hosts tried) ends ssh and the row shows the failure; the
  prompt used to stay on screen until its own 3 minute timeout, taking a code that went nowhere.
  The same held for any ssh the app ended on a deadline while it was asking. The helper names the
  process that asked (its parent on Windows; on unix the shim's parent, passed as
  `CHIMAERA_ASKPASS_ASKER`) in a `chimaera-askpass-scope-v2` request, and the relay looks once a
  second whether it still runs: when it is gone the prompt is withdrawn in every window showing it
  and the helper gets no reply, so it ends no one. An asker that was never seen running, or a
  request in the older frame, keeps the timeout alone. On unix an ssh that has exited is not
  reaped while the helper still holds its output: Linux counts such a zombie as gone; on macOS it
  still reads as running until the app collects it, and the prompt can stay until the timeout.
- **Liveness is an authenticated HTTP state machine, not a bare TCP connect.** After laptop sleep an
  ssh forward's local listener still accepts while the connection behind it is dead. Initial
  tunnel bring-up, native reuse, and monitoring all require a bearer-authenticated health 200
  (`http_alive_authed`), so a 401 or a foreign service on a recycled port cannot be mistaken for the
  intended daemon. The monitor probes hosts concurrently — one slow cluster cannot delay another —
  and needs three consecutive misses before publishing `down`; one timeout is only suspicion and a
  success resets it. The tick is a 3 s interval (missed ticks are delayed, never burst), and a down
  host's probe burns its 2 s timeout inside it; once a tunnel is confirmed down its probe interval
  doubles per miss up to 10 ticks (2 for compute-job keys, whose dismissed banner has no other
  recovery signal) so a dead host does not cost a failed probe every tick forever. Any success, a
  replacing connect flight, or an external proof restores the every-tick cadence; results from an
  endpoint replaced while its probe was in flight are discarded. Every successful connect
  republishes the tunnel's current port, token, and build even when it only reused a healthy tunnel,
  so a window holding credentials from before another window's reconnect can re-home.
- **WebSocket recovery is not SSH recovery.** `/ws/events` reconnects with its own backoff and the UI
  falls back to bounded polling while it is down. Losing that one socket cannot tear down a healthy
  SSH tunnel or show a host-level reconnect warning; only the shell's authenticated health state
  machine (or an authorization rejection) starts the coalesced SSH reconnect.
- **Disconnected windows preserve context, not capability.** Already-rendered tabs, file contents,
  and navigation remain readable during a confirmed outage so a network blip does not blank the
  user's work. The reconnect status says that explicitly; remote reads/writes resume only after the
  authenticated tunnel is back, and an actual reconnect failure surfaces Retry.
- **Login-node pools: the daemon's node wins.** An alias like `login.cluster.edu` often names a
  pool of login nodes (rotated per DNS lookup) that share `$HOME`. The ControlMaster keeps every
  command on the node it landed on, but a new master (after sleep, a `ControlPersist` expiry, an
  app relaunch) can land elsewhere — where the shared manifest's pid is meaningless. So the probe
  reports its node (`uname -n`), and when the manifest names another node, `locate` never judges
  it from the wrong one: it routes the alias to the manifest's node (the row shows "reaching the
  daemon on <node>…"; that node is a fresh ssh login, so a Duo cluster prompts once more) and
  takes the liveness verdict there. The learned `Route` is per alias and lives in the running
  app/CLI process — the tunnel, stops, session counts, compute tunnels, and wedge checks all
  follow it, and later reconnects in that process dial that node first; a relaunch relearns it
  (one more prompt on a Duo cluster). The node is dialed directly with the alias's own ssh config
  (`-o HostName=<node>`: user, keys, ProxyJump carry over) only when the laptop resolves its name
  to an address the cluster resolves it to — otherwise a search domain could reach, and send the
  password to, an unrelated host (a cluster's bare `login-b` can be a `10.x` address inside and public
  outside). Else, or if the direct dial never reaches an sshd, it goes through the alias's master
  as a `-W` leg, resolved inside the cluster. Only that in-cluster route can show a renamed host
  (the manifest's old name leading back to the node we landed on) — the user's ssh config may
  point the direct dial anywhere. A fresh start happens only when the daemon is provably dead
  **on its node**, or the node's name no longer resolves on the node we landed on (perl's
  `getaddrinfo` answering `EAI_NONAME` — not `getent`, which can't tell "no such name" from "DNS
  is down" — and only from a resolver that can resolve its own node's name). Anything else —
  auth refused, node down, firewalled (a RHEL `icmp-host-prohibited` reject reads as "No route to
  host", so that is not proof either) — is an error naming both nodes, and nothing starts: a
  second daemon would resume the same ledger's sessions next to the running one. A connected row
  routed this way reads `online · <node> · 127.0.0.1:<port>` (every `connected` event carries the
  node). The start-wait accepts only a manifest written on its own node, the daemon removes the
  manifest on shutdown only while it is still its own record, and `chimaera kill`/`status` on a
  node refuse to judge another node's record.
- **TOFU host keys.** `StrictHostKeyChecking=accept-new` lets a windowed app with no tty reach a
  never-seen host (it still refuses a *changed* key). An alias whose own ssh config says
  `StrictHostKeyChecking yes` (read once per process with `ssh -G`) keeps that: chimaera adds no
  option, and a host not yet in known_hosts fails. `ServerAliveInterval/CountMax` notice a dead
  link within ~45s.
- **A failed probe decides nothing.** If the first probe's ssh fails, the connect stops with ssh's
  own line ("could not reach <host>: …"): an earlier connect's cached scheduler never answers
  "a cluster, connected", and an exec that failed is never read as "nothing running" (that would
  start a daemon next to a live one, or on a login node). A refused host key, a refused sign-in or
  too many keys offered stops it at once with a plain message and no further dial; chimaera never
  edits known_hosts. The tunnel itself runs in `BatchMode` (the probe just used the master), so it
  never prompts; a refused sign-in there is not retried on another port.
- **A wedged ControlMaster is cleared before a reconnect.** After laptop sleep the master *process*
  is often alive on a dead TCP link, and every mux client queues on it until that ~45 s keepalive
  fires — a reconnect would wait most of a minute and then fail into a manual retry. The monitor's
  `down` verdict is kept in `wedge_suspects` until a connect succeeds (the tunnel itself is gone by
  the time the flight runs, and a retry after a failed flight or a launch-time restore must still
  clear it); a flight for a suspect — or with no live tunnel at all — runs `clear_wedged_master`
  BEFORE tearing the old tunnel down (that teardown's `-O cancel` would hang on the wedge): `ssh -O
  check` (a mux control request the master answers from its local event loop — instant even on a
  dead link; unanswered within 10 s = "could not tell", left alone), then a `BatchMode`
  `ssh host true` bounded at 15 s (one `ServerAliveInterval`) for a confirmed suspect, 30 s for a
  flight with no verdict at all (a launch restore, a click on a warm master) so a merely loaded
  node never costs a healthy master and its Duo session; a stall OR a fast failure →
  `ssh -O exit`, so the connect dials a fresh master (one prompt, like a first connect), and that
  alias's compute-job tunnels — their forwards rode the same master — are dropped and told `down`
  at once. A link that answers → left alone; a user-initiated connect over a healthy tunnel never
  pays this. An alias routed to its daemon's login node (below) has two masters — the node's and
  the alias's own — and both get the ladder, the node's first (its `-W` leg rides the other). **The false-positive cost is real**, which is why the bound is not tighter: a merely
  *loaded* login node (bash sourcing an NFS-backed module init under sshd — load 20 on 64 cores
  observed) can take seconds to run `true`, and that same load is what makes `/health` miss three
  times, i.e. a confirmed down. Misjudging a healthy master kills it: the next connect re-prompts
  (Duo) — the very thing the ControlMaster exists to avoid — and every compute-tunnel forward
  riding that master is dropped; compute windows then re-dial through the fresh master on their own
  reconnect flights. App only: the CLI `chimaera connect` has no health monitor and no
  confirmed-down verdict — a CLI reconnect to a slept host still waits out ssh's ~45 s keepalive.
- **A fresh start version-probes the installed binary** (`ensure_remote_binary` runs
  `~/.chimaera/bin/chimaera --version` over ssh): a dev (`0.0.1`) binary stranded in the real home —
  e.g. deployed by a pre-fix release that trusted the dist stash — is replaced with the release
  instead of reused, because started it would relocate to `~/.chimaera-dev` and the manifest poll
  would time out forever. Another release's binary is replaced with ours too (nothing is running
  yet); if ours can't be fetched or copied the installed one starts, and like any daemon of another
  build it is reported **outdated**, never as current.
- **Replacing the shared binary never breaks running agents.** Daemons and cluster jobs on the same
  home may be another build than the binary a connect installs, an older one included (two apps on
  different versions connecting to one cluster, a release pulled back). Their sessions' status line
  and SessionStart commands name each daemon's own build-named copy
  (`~/.chimaera/builds/<build id>/`, a separate copy on macOS and a hard link where possible elsewhere), so
  a replacement under them changes nothing; see
  [agents](agents.md#attention-hooks-claude-tui). A downgrade of `bin/chimaera` is therefore not
  refused while daemons or jobs on the home are live: refusing would leave the older app with no
  daemon it can talk to, and the pinned copies already keep the running ones whole.
- **Never force-kill a remote daemon.** `stop_remote` is SIGTERM-only (a daemon that won't die may
  hold sessions that mustn't be torn out — it errors honestly). SIGTERM and the ≤10 s wait for exit
  are one remote POSIX-sh exec whose exit code is the wire (0 = gone, a distinct code = still
  alive), not 20 client-side `kill -0` polls; if that exec's ssh drops mid-wait, one bounded
  `kill -0` re-check decides, and if even that cannot run the stop counts as done — it sits between
  "stop" and "deploy" in the update path, where an error would strand a stopped daemon with the old
  binary. `TunnelPhaseError` is downcast-distinguished so the app retries *only* tunnel-phase
  failures on a fresh port (re-running connect on an auth failure would re-prompt 2FA). Child
  control-plane output is collected concurrently under 8 MiB stdout / 1 MiB stderr and wall-clock
  limits; overflow or timeout kills and reaps the process. Fetched daemons are cached per
  triple-and-version.
- **Tunnel teardown cannot hold the app hostage.** Tunnel objects are removed from shared maps
  before any process/network wait, so one dead host cannot block health checks or commands for
  another. Child reaping gets a two-second ceiling; ControlMaster forward cancellation is
  non-interactive (`BatchMode`) with a ten-second outer deadline. Native liveness transitions carry
  a plain-language reason into a compact, non-blocking reconnect status; only an actual reconnect
  failure becomes a modal with Retry. Dismissing that modal downgrades it to a compact persistent
  Retry action instead of removing the disconnected window's only recovery path. A 401 in a native
  remote window follows that same scoped SSH recovery instead of showing the browser-only "paste a
  fresh URL" page; while its credentials remain rejected, the Retry action cannot disappear. A
  heal that lands on the same port + token never navigates, so that `connected` report releases
  the 401 latch in place and re-arms the automatic recovery for the next restart (a moved token
  is dead until its reload, so that path never releases it). A daemon that keeps rejecting the
  token cannot loop: an episode gets at most two automatic connect rounds, then the latch parks
  with the ambient Retry until a manual retry, with at least 30s between releases. A pending
  asset-transition notice (e.g. a build reload waiting on unsaved edits) never hides the
  reconnect surface; the strip stacks below it.
- **A daemon build change is a navigation boundary.** A reconnect reuses its local forward only
  while the daemon source build still matches the app. Replacing the remote daemon gets a fresh
  loopback port, which makes every already-open window re-home onto the new entry bundle instead of
  asking the new server for hashed JavaScript chunks from the previous release. Connected events
  also carry the build as a second guard for same-origin transitions, while the entry document
  carries its own build stamp so the first asynchronous health poll cannot race the handoff. A
  window with unsaved edits or memory-only chat input holds the navigation behind one visible
  notice instead of looping reload prompts or silently discarding local state. Each navigation is
  issued once and never re-issued per tick — navigation is asynchronous and a re-issue cancels the
  load in flight, which once left remote windows stuck on "reloading…" after a daemon update. Where
  the browser keeps the old page on a failed load (WebKit), the window retries after a 10s→30s
  backoff, shows a *retrying* state with a **reload now** action, and holds a retry that comes due
  while hidden until it is looked at. A forced "reload anyway" that met the beforeunload prompt
  returns to the notice instead; one blocked only by chat drafts carries the acknowledgement into
  its retries.

## Dev builds — the isolated dev daemon on a host

- **What & when.** Test THIS checkout's daemon against a real host without touching the daemon
  real users (or your other self) depend on. **Dev is dev, no toggle**: a dev build (the
  never-release-stamped `0.0.1` sentinel, `chimaera_core::is_dev_build`) *always* runs against a
  parallel `~/.chimaera-dev` — on the host (`RemoteHome::current()`) AND locally (a dev build
  with no `CHIMAERA_HOME` defaults its own state to `~/.chimaera-dev`). A release always targets
  `~/.chimaera`. Neither can reach the other's home.
- **How it's used.** Nothing to opt into: run a dev build (`just app-dev-isolated`, or the bare
  CLI) and `connect <host>` / `status <host>` operate on the dev homes; every host row in a dev
  app wears the amber `dev` pill. See the [develop skill](../../.claude/skills/develop/SKILL.md).
- **Where it lives.** `chimaera-remote/src/lib.rs` (`RemoteHome::current` — every remote
  path/command derives from it), `chimaera-core::is_dev_build` + `state_home` (the local
  default).
- **Key behaviors.**
  - **Total scoping.** The probed manifest (`~/.chimaera-dev/data/manifest.json` —
    `CHIMAERA_HOME` relocates the data dir), the installed binary (`~/.chimaera-dev/bin/`), the
    started daemon (`CHIMAERA_HOME=$HOME/.chimaera-dev` env prefix — `chimaera serve` stays a
    literal string), and the reuse/update decision all key off `RemoteHome`. The real daemon is
    never probed, stopped, or replaced.
  - **Never a release binary.** A dev connect deploys your build only: explicit `--binary`, else
    the `just dist` stash (also found at the real `~/.chimaera/dist` when the client runs
    isolated), else a hard error. Fresh starts always redeploy so a stale dev binary can't
    impersonate the build under test (but for the file a relay connection sent as it came up). Symmetrically, a dev app never offers release updates
    (`check_app_update` returns none) — an "update" would swap the build under test.
  - **No per-host or per-connect selector exists.** Dev-ness is the build's property, so
    auto-reconnect, window restore, and row clicks land on the same daemon by construction — a
    dev tunnel can never silently heal into the real daemon (this used to be a persisted
    `HostEntry.dev` flag + add-form toggle; leftover `"dev"` keys in hosts.json parse and are
    ignored).

## Remote host management (native app)

- **What & when.** From the unused local Home launcher: enter a connected host's page, browse its
  workspaces, and control its daemon. Connecting or selecting a host navigates that same launcher onto
  the remote detail page; **Back to Home** navigates it back to the local daemon. No extra host-detail
  window is created. Selecting a remote workspace promotes the launcher into an ordinary workbench;
  a later New Window opens a fresh Home without replacing it. The explicit new-window action opens
  another workbench directly.
- **How it's used.** Connected host rows enter the host page; the row's "…" menu offers **End sessions**
  (kill everything on the host; the daemon + tunnel stay up), **Disconnect** (tunnel down; sessions +
  daemon keep running), **Shut down** (end sessions *and* stop the daemon, then drop the tunnel — the
  real off switch), **Forget machine**, and **Connection settings**. A connected row says
  **Connected** with its login node, loopback port, and live-session count (including an
  active Mastermind); the remote detail masthead repeats that daemon reachability as an explicit
  online/offline badge. An outdated remote daemon offers an inline "update" that reconnects with
  `updateDaemon=true`.
- **Where it lives.** `crates/chimaera-app/src/shell/commands.rs` (`navigate_home`,
  `end_host_sessions`, `disconnect_host`, `shutdown_host`, `remote_workspaces`),
  `web-ui/src/lib/workspace/HomeScreen.svelte`; daemon side `DELETE /api/v1/sessions` and
  `POST /api/v1/shutdown` through the tunnel.

## Reauth overlay

- **What & when.** A blocking overlay when the daemon rejects a window's token (daemon restart / token
  expiry) — nothing behind it is trustworthy until re-auth.
- **Where it lives.** `web-ui/src/lib/workspace/ReauthOverlay.svelte` (`refreshTokenFromHash`, probes
  `GET /api/v1/health`, then a clean `location.reload()` on success). The token normally survives a
  graceful restart via the [handoff](lifecycle-and-persistence.md).

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Why the relay transport exists — _Intent pending_

_Shipped for issue #466 (part of #282); not yet captured from the maintainer. What must not
change about it, and whether it should become the default on macOS and Linux, are **pending**._

### Why connect works this way
_Captured 2026-07-09 — drafted from docs/design/README.md + code, confirmed live with the maintainer._

- **Problem it solves.** The no-root, single-static-binary, ssh-only deployment *is* the moat —
  stood up like code-server (claude + chimaerad user-side, authenticate once).
- **Deliberate (confirmed).** Reuse the user's own ssh client, never reimplement it; never
  force-kill a remote daemon (SIGTERM-only — it may hold sessions); HTTP-probe liveness, not TCP
  (survives laptop sleep); TOFU host keys for a tty-less app. Replacing a running daemon (possibly a
  colleague's, on a shared node) happens **only when it's provably idle, or explicitly forced** —
  this should stay in place. No E2E relay service (free-ride ssh).
- **Core vs addition.** The no-root ssh deployment is **core**; the exact policies above are
  deliberate and should hold, but like all additions can improve.
- **Do not change:** SIGTERM-only remote stop; resolve-the-binary-before-stopping-any-daemon.

### Dev builds — why it exists
_Captured 2026-07-09 (from the maintainer, in-session)._

- **Problem it solves:** "This is just for local development, not a new feature" — developer
  tooling so a checkout's build can be tested against a real host without endangering the real
  daemon. Not user-facing capability (and gated out of release builds accordingly).
- **How settled it is:** the *why* is settled, and so is **no togglability** (maintainer,
  same-day follow-up: "when you run a dev version it will always be the .chimaera-dev on both
  ends" — the per-host flag/toggle was removed for exactly this). The mechanism
  (`~/.chimaera-dev` layout, one dev home per host, the amber styling) is how it works *for
  now*, free to change.
- **Deliberate (confirmed):** the **dev-builds-only gate** (`is_dev_build`, the `0.0.1`
  sentinel — production clients must never offer or perform dev connects), and **never deploy a
  release binary as "dev"** (failing loudly without a local build beats silently testing the
  wrong code).
- **Do not change:** the isolation (a dev connect must never read, stop, or replace the real
  `~/.chimaera` daemon) and the gate above. Everything else here is an **addition** — improvable
  freely.

### Starting on any POSIX remote — why it works this way
_Captured 2026-07-15 (from the maintainer, in-session)._

- **Problem it solves.** "Runs on the host that owns the work — laptop, dev server, or HPC node"
  only held on GNU/Linux: the remote start line needed util-linux `setsid`/`nohup`, absent on
  macOS/BSD and on minimal Linux containers. The daemon binary was already portable (the same one
  that runs locally on macOS); only the launch incantation wasn't. Now `connect` can bring a daemon
  up on **any POSIX remote**.
- **How settled it is (core bet).** That a daemon **starts on any POSIX remote** is a **promise to
  keep** — host-tool independence in the remote-start path is load-bearing and must not silently
  regress to Linux-only again.
- **Deliberately open / where it may go (addition).** *How* it detaches — `chimaera serve
  --daemonize` forking + `setsid(2)` in-process before the tokio runtime — is the mechanism *for
  now*, not sacred; a future change may detach differently as long as the portability promise holds.
  And macOS/BSD remotes are **"don't gratuitously block them," not first-class**: the primary remote
  is still Linux/HPC login nodes, and no Intel-mac/BSD daemon *assets* are built yet (`release_triple`
  → `None`; connect asks for `--binary` / `just dist` there).
- **Do not change:** the **never-regress-a-provisioned-host** guarantee — the start line keeps the
  proven `setsid nohup … & disown` **fallback** (reached only when a pre-`--daemonize` binary, which
  by definition sits on a Linux host, rejects the flag) as cheap belt-and-suspenders. The portability
  promise above is the core bet; the fork+setsid mechanism and the remote-OS scope are additions,
  improvable freely.
