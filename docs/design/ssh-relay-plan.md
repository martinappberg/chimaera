# SSH relay: one connection per host, on every platform

> **Dated design record** (2026-12-05, issue #466, option (b) of #282 §8). Current
> behavior is in [remote connections](../features/remote-connect.md); the code map is
> [chimaera-remote](../../crates/chimaera-remote/AGENTS.md).

## Why

Every ssh and scp call in `chimaera-remote` rides one OpenSSH ControlMaster per host, so
a password or 2FA host asks once per connect. Windows' built-in OpenSSH has no
ControlMaster: there every call is a full login, which on a password or Duo host is a
prompt per call.

The relay transport keeps the one login and drops the dependency on ControlMaster: the
client opens **one** long-lived `ssh <host>` and runs `chimaera relay` on its stdio.
Everything else is a stream multiplexed over that connection. The login is still the
system `ssh`, so `~/.ssh/config` (ProxyJump, keys, agents, 2FA) applies unchanged.

## What each call site needs

| Call site (ControlMaster today) | Needs | Relay stream |
|---|---|---|
| Probe, start, stop, `uname`, install script, `--version`, session count, every `cluster.rs` script (`sh -s`) | exec with stdin, stdout, stderr, exit code | `exec` |
| `kill -0` re-check after a stop (`BatchMode`) | exec that never prompts | `exec` on the live connection; a new dial runs in `BatchMode` |
| Binary deploy (`scp` to `bin/chimaera.new`) | file upload | `put` |
| Login tunnel (`ssh -N -L local:127.0.0.1:port`) | local port forward to the daemon | local listener + one `tcp` stream per accepted connection |
| Compute node, direct rung (`-L local:node:port`) | forward to another host from the login node | same, `tcp` to `node:port` |
| Compute node, ssh-adopt rung (`ProxyCommand ssh -W`) | a byte pipe to `node:22` for a second ssh | local listener + `tcp` to `node:22`; the node ssh dials the listener with `HostKeyAlias=<node>`, so no `ProxyCommand` (and no cmd.exe quoting) |
| Login-node pool, `Route::NodeViaAlias` | the same `-W` first leg | same listener; the node's relay ssh dials it |
| Login-node pool, `Route::Node` | a connection to one node | its own relay connection (`-o HostName=<node>`) |
| Attached job (`ssh -tt … srun`) | long-lived command that is hung up when the client goes | `pty` with a `command`; the pty's master closing hangs it up, on reset, on exit and when the relay is killed |
| `-O check` + `ssh host true` + `-O exit` (wedge recovery) | "is the link alive", "drop it" | `ping` with the same bound; drop the connection |
| `-O cancel -L` | release a forward | drop the listener (it lives in the client process) |
| `ssh -G` (`learn_ssh_config`, `node_target`) | local config only | unchanged, no connection |
| Login-node terminal (`interactive_ssh_argv`) | a user-facing shell in a PTY, with resize | `pty` (protocol 2) through a local bridge; `ssh -t` in a PTY with an older relay (see *Login-node terminals*) |
| Askpass | one prompt per login | unchanged: the one relay ssh carries `CHIMAERA_ASKPASS_ALIAS` |

The daemon's own hops (the browser-pane proxy's `ssh -N -L` from a login node to a
compute node, the cluster lease code in daemon startup) run on the remote host and do
not use this transport.

## The interface

`crates/chimaera-remote/src/transport.rs` is the seam. Callers ask it for one of four
things and never build an ssh command line themselves:

- `exec(host, ExecSpec)` → `std::process::Output` (exit code, capped stdout/stderr).
  The spec carries the command, optional stdin, the deadline, the route, and whether a
  new connection may prompt.
- `upload(host, local, remote, secs)` → `Output`.
- `forward(host, route, local_port, target_host, target_port, …)` and
  `node_forward(…)` (the ssh-adopt rung) → a `ForwardChild` (ssh child or relay
  listener) with `try_wait` / `wait` / `start_kill`.
- `spawn(host, command, tty)` → a `RemoteChild` with piped stdout/stderr and `wait`.

Relay connections live in a process-wide table keyed by `(alias, route)`, the way
OpenSSH keys a ControlMaster by destination. The table's slot is locked across a dial,
so concurrent first calls share one login, and callers that were already waiting on a
dial that failed get its answer instead of dialing (and prompting) again. `connect`
raises the connection before its first probe, where it can show the binary being sent
and use `--binary`.

`TransportKind` picks the implementation per host alias: `ControlMaster` (the existing
code, the default on macOS and Linux), `Relay` (the default on Windows), or `Direct`
(one login per call; Windows' behavior before the relay, kept as an escape hatch).
`CHIMAERA_SSH_TRANSPORT=relay|controlmaster|direct` overrides for the process;
`"transport": "relay"` on a host's entry in `hosts.json` (the CLI's
`connect --transport`) overrides per host. A process reads that entry once per alias, so
a running app takes a choice the CLI saved at its next start; a build that predates the
field drops it when it rewrites the file.

A failed relay connection is reported as exit 255 with ssh's own stderr, which is what
a failed `ssh` gives today, so `fatal_ssh_failure`, the askpass-cancel check and the
"dropped channel" retries keep working without change. A stream the relay refuses on a
connection that is fine (a command it could not start, too many streams) is not that:
the call returns status 126 and "the relay on <host> refused the command: <why>", which
nothing retries as a dropped link.

**Deadlines.** An exec's deadline starts when it is called, as an ssh call's does. A
call that never prompts (`batch`) gets its connection inside it: the wait behind another
caller's dial and a dial of its own both count, and it fails with "timed out … waiting
for the connection". A call that may prompt waits at most its deadline behind another
caller's dial (a first connect can sit in a sign-in, or send a build, for minutes) and
then fails the same way; a dial of its own is outside the command's deadline and has
bounds of its own (the login, a copy that still moves, the relay's start), because a
command's ten seconds must not cut a password prompt short. A dial given up on by a
deadline is not a cancelled sign-in: the calls behind it that could have done no better
get a plain failure, and the next call dials again.

## Protocol

Frames, both directions: `len: u32 BE` (payload length), `type: u8`, `stream: u32 BE`,
payload. Data payloads are at most 16 KiB; control payloads (JSON) at most 64 KiB.

| Type | Direction | Payload |
|---|---|---|
| `HELLO` | both, first frame | `{"min","max","window","frame","version","build"}` |
| `OPEN` | client → relay | `{"kind":"exec"\|"tcp"\|"put"\|"pty", …}` (`pty`: protocol 2, with an optional `command`: the user's shell runs `-c <command>` on the pty instead of a login shell) |
| `OPENED` | relay → client | empty |
| `DATA`, `DATA_ERR` | both | raw bytes (`DATA_ERR` is an exec's stderr) |
| `EOF` | both | the sender's half is finished |
| `CLOSE` | relay → client | `{"code"}` or `{"signal"}` (an exec or pty), `{"bytes"}` (a put): the stream ended |
| `RESET` | both | `{"reason"}`: abort now |
| `WINDOW` | both | `u32` credit |
| `PING` / `PONG` | both | 8 opaque bytes |
| `RESIZE` | client → relay, protocol 2 | `{"cols","rows"}`: a `pty` stream's new size |

**Versions.** Each side sends `HELLO` with the range it speaks; both use
`min(max_a, max_b)` and fail with a plain message when the ranges do not meet. The
`HELLO` layout and the frame header never change. Unknown JSON fields are ignored and an
unknown stream `kind` is answered with `RESET`, so a newer client can probe for a
feature. Version 2 added the `pty` stream kind and the `RESIZE` frame; both ends speak
1–2. A frame type the agreed version does not have ends the connection (a version-1
relay would read `RESIZE` as a protocol error), so the client never sends `RESIZE`, and
never opens a `pty`, on a connection that agreed on 1: it answers the caller at once
that the relay has no terminals, without asking. A relay that agreed on 1 and is sent a
`pty` `OPEN` anyway (an older client never sends one) resets that stream and keeps
serving.

**Flow control.** Each stream has a credit window per direction (256 KiB, announced in
`HELLO`). A sender spends credit per data byte and waits when it has none; the receiver
returns credit as its consumer takes the bytes. A receiver therefore never buffers more
than one window per stream, and the reader task never waits on a slow consumer: it
keeps reading whatever the consumers do, because the `WINDOW` and `PONG` frames in the
same pipe are what every other stream, and the check that the link is alive, wait for.

**A copy ahead of a keystroke.** The writer takes control frames first, then frames of
interactive streams (`exec`, `tcp`, `pty`), then frames of bulk streams (`put`), and the bulk
queue holds one 16 KiB frame at a time; a waiting bulk frame goes out after 8 interactive ones in a row (`BULK_AFTER`), so busy interactive streams cannot starve a copy. A copy can have at most one window
unacknowledged, so a keystroke waits behind at most 256 KiB of copy data already inside
ssh, not behind the whole file. That is not nothing on a slow uplink: about two seconds
at 130 KB/s, a quarter second at 1 MiB/s. Interactive streams are not given a way past
bytes ssh already holds; the bound is the window. The price is copy throughput of one
window per round trip (2.5 MiB/s at 100 ms). The test for this copies through a link
throttled to 1 MiB/s while echoing on another stream, and holds the echo's worst round
trip to a fraction of the copy's own time.

**Where a `tcp` stream may go.** sshd connects where a `-L` asks unless the site's
`sshd_config` says otherwise (`AllowTcpForwarding`, `PermitOpen`, `DisableForwarding`).
The relay is a process of the user's and those settings do not reach it, so it must not
be a forwarder to anywhere. It connects to what chimaera itself opens and resets any
other `tcp` stream with a message that says so:

- the relay machine's own loopback (`localhost`, `127.0.0.0/8`, `::1`), ports 1024 and
  up: the user's daemon;
- port 22 of any host: the sshd of a login or compute node, as the first leg of an ssh
  that then authenticates there (what `ssh node` typed on the login node reaches);
- ports 1024 and up on a node that one of this account's job-hosts runs on, as the
  cluster folder's `j/<job>/host.json` records it (the newest 100 jobs; the relay finds
  the folder from its own install path): a job's job-host and the workspaces' daemons it
  starts.

The job folders are on a network filesystem, so they are read at most once every two
seconds, and only for a node the relay has not seen in them. A stream to such a node is
never refused from an older read: it waits out what is left of the two seconds and is
answered from a read that began after it was asked for (streams asked for together
share that read). So a job that started a moment ago is found, at the cost of up to two
seconds before a stream to a node that is really not one of the account's is refused.
That refusal names the reason and what to do: the node is none of the nodes the
account's 100 newest chimaera jobs run on by a read made just now, and if its job has
only just started, try again. A job older than the newest 100 job folders is not
listed, so a direct stream to its node is refused the same way; the ssh-adopt rung
(port 22 of the node) is not affected.

On a site that turns ssh forwarding off, the relay still carries these three, where a
ControlMaster's `-L` would be refused: that is a difference in behavior, kept to the
connections chimaera needs to work at all. The client's side of the compute-node hop is
a listener on `127.0.0.1` for the node ssh to dial. It takes one connection and closes
(a second dial is refused by the OS), and ends with that connection, so the port is not
another local user's way to the node for longer than the ssh takes to dial it.

**Only the client opens streams**, and only four kinds exist (`pty` from protocol 2). The relay has no stream
that listens, binds or accepts.

## Login-node terminals

The cluster page's login-node terminal is a daemon session (a local PTY the app's
terminal pane shows). Over the ControlMaster and Direct transports its program is
`ssh -t <host>`, as it always was. Over the relay, it rides the host's relay
connection instead, so opening it asks for nothing:

- **On the relay** (`relay/pty.rs`, Unix): a `pty` stream opens a pseudo-terminal at
  the size in its `OPEN` and starts the user's login shell on it (`-<shell>` as its
  `argv[0]`, in a session of its own with the pty as its controlling terminal, in the
  home directory, with `TERM` from the `OPEN` when it is a plain terminfo name and
  `xterm-256color` otherwise). `DATA` is typed into it; `RESIZE` sets its size (the
  kernel sends `SIGWINCH`); its output comes back as `DATA` (a pty has one output
  stream: no `DATA_ERR`). When the shell exits, the output still in the pty is sent
  (the same drain as an exec: output after the exit is cut only when nothing has come for two seconds, and time spent waiting for credit on a slow link never counts) and `CLOSE` carries its status. With a `command` the shell runs it as `sshd` runs `ssh -tt host <command>`, and the hangup below ends it. A `RESET` from the
  client, or the connection ending, hangs the session up (`SIGHUP` to its process
  group, then the pty's master closes, which hangs up anything left on it). The stream
  is interactive and has its two windows like any other; no buffer grows past them. A
  relay on Windows (not something chimaera deploys) resets a `pty` stream.
- **In the app** (`terminal_bridge.rs`): the daemon owns the terminal's PTY, the app
  owns the relay connection, and they are separate processes. When the app opens the
  terminal it starts a one-use endpoint: a listener on `127.0.0.1` (port chosen by the
  OS) and a ticket file in the runtime dir (`terminal-tickets/<32 hex>`, 0600 on Unix)
  that holds a 256-bit token. The session's program is the app's own executable with
  `--relay-terminal <port> <ticket>` (on Windows behind `cmd.exe /d /c`: a release
  build is a GUI program, so the bridge attaches to the console `cmd` was given by
  the ConPTY). argv carries the port and the ticket's name, never the token: the bridge
  reads the file, removes it, and presents the token in its first message, with the
  terminal's size. The endpoint compares it in constant time, closes its listener at the
  first good one, and only then opens the `pty` stream at that size. The listener and
  the ticket are gone after 60 s whether or not anything came; while it waits it holds
  at most 8 connections that have not yet spoken, each for at most 5 s.
- **The bridge** puts the console in raw mode (VT input on Windows), sends what is typed
  and each new size (`SIGWINCH` on Unix, the console's buffer-size events on Windows),
  writes the output, and exits with the remote shell's status (255 with the reason on
  the terminal when the terminal could not be opened). It starts no runtime, daemon or
  window. Closing the terminal ends the bridge, the endpoint drops the stream, and the
  relay hangs the shell up. Typing waits on the stream's window in a task of its own, so
  a far end that stops reading never stops the output.
- **Fallback.** The bootstrap uses whatever chimaera the host already has when its range
  meets the client's, so a host whose chimaera predates protocol 2 keeps answering
  version 1 until it is updated and the connection is dialed again. The app asks the
  live connection first (`transport::relay_has_terminals`) and, on version 1, opens the
  terminal as `ssh -t` (its own sign-in, as before). The same happens when the app's
  path cannot be passed through `cmd.exe` intact (it holds one of `&<>()@^|%!"`).

## Bootstrap

The one ssh runs a POSIX `sh` script (wrapped for tcsh and fish logins like every other
remote command). It prints one marked line and then becomes the relay:

1. If `<home>/bin/chimaera relay --probe` answers with a protocol range that meets the
   client's, print `ready` and `exec` it.
2. Else try `<home>/bin/chimaera-relay` the same way (see 3).
3. Else print `need <uname -sm> <bin|side>`, read a size line and exactly that many
   bytes from stdin into a temp file, check its size and that it answers
   `relay --probe`, rename it into place, print `ready` and `exec` it. The destination
   is `bin/chimaera` when the host has none (`bin`: the connect that follows finds its
   binary already installed), and `bin/chimaera-relay` when an older daemon binary is
   there (`side`): the daemon's own reuse/update decision is not touched by the relay.
   The last word is how the client knows which. Only a `bin` install lets the connect
   skip its own deploy; after a `side` install the old build is still what a daemon
   would be started from, so the connect deploys as if nothing had been sent.

The client sends nothing until it reads `ready`, so the shell can never swallow frame
bytes, and noise an echoing rc file prints before the marker is skipped. The binary sent
is the one `connect` would deploy (release asset with its sha256 verified, or a dev
build's own), so `<home>` follows the build like everything else.

## Reconnect

The relay holds no state. When the connection drops, every stream fails together and
the forwards close; the remote daemon and its sessions are untouched. The next call
dials again (one prompt on a password or 2FA host, as a new ControlMaster would), the
bootstrap finds the binary in place, and the tunnel is proven with an authenticated
request as before. ssh's own `ServerAliveInterval` notices a dead link; the app's wedge
check pings the relay under its usual bound and drops the connection when no answer
comes. An idle connection (no streams, no forwards) closes after 10 minutes, the
`ControlPersist` window.

## Limits the relay keeps

- No listening socket, ever; one client, the ssh that started it. A second `HELLO` ends
  it.
- No timers and no polling: it sleeps in `read` while idle. One thread.
- Memory: at most 256 streams, each with one 256 KiB window, and at most 16 MiB
  received but not yet consumed across all of them. A data frame that would pass that
  ceiling resets its own stream ("too much undelivered data is waiting on this
  connection"); the reader does not stop, so the other streams' credit and the ping
  keep flowing. A peer that sends past its window is cut off. Control frames waiting
  for the writer (`OPEN`, `OPENED`, `RESET`, `WINDOW`, `PING`, `PONG`) are counted too:
  each is owed for something bounded, so a healthy connection stays far below the
  limit, and at 8192 queued the peer is taken to be sending without reading and the connection ends.
- Where it connects: its own host's unprivileged loopback ports, any host's port 22,
  and unprivileged ports on the nodes this account's jobs run on (see *Where a `tcp`
  stream may go*).
- A `put` is written beside its target (`<name>.part-<node>-<pid>-<n>`) and renamed
  over it when complete; a copy cut short leaves the target as it was and removes its
  own file. When it is the connection that ends, the relay waits for its copies to do
  that (five seconds at most) before it exits. A relay killed outright removes nothing;
  the next relay to start there removes the staged files whose relay, on the same node,
  is gone, and any not written to for an hour (the only test for a file another login
  node's relay wrote, on a home they share). A `put` does the same for older files of
  its own target before it stages a new one.
- It exits when its stdin closes and hangs up the process groups it started. A daemon
  started through it has left the group (`serve --daemonize`) and keeps running.
- It runs commands through the login shell, as sshd does, and as the same user: it
  grants nothing the ssh login did not.

## Drawbacks, and what was done about each

| Drawback | Answer |
|---|---|
| Head-of-line blocking | Credit windows, 16 KiB frames, interactive before bulk (above). |
| One point of failure | Same as ControlMaster. The relay is stateless; reconnect is a new dial. |
| Bootstrap | The `sh` script above; one login covers install and relay. |
| Version skew | `HELLO` ranges; an old remote binary gets a relay copy beside it. |
| Login-node policies | No port, no idle CPU, bounded memory, ends with the connection. |
| More code to own | `relay/` has its own tests: frames, negotiation, flow control, limits. |
| `-O check` / `-O exit` / `-O cancel` | `ping`, drop the connection, drop the listener. |

## What the relay does not cover

- **The connection belongs to one client process.** A ControlMaster outlives the CLI
  command that raised it; a relay does not, so each CLI invocation logs in once. The
  app is one process and logs in once per host.
- **Login-node terminals against an older relay.** A host whose chimaera speaks only
  protocol 1 gets `ssh -t` in the PTY, with its own sign-in (see *Login-node
  terminals*). The CLI has no login-node terminal; `ssh <host>` is the user's own.
- **An attached job rides a `pty` stream with a `command`.** Over `ssh -tt` the kernel hangs the job up when the
  session ends. Over the relay the command runs on a pty of the relay's own (500 columns by 50 rows), so a relay that is killed outright (`SIGKILL`) still hangs the job up: its pty master closes with the process.
- **Download** has no call site and no stream kind.

## Tests

- `crates/chimaera-remote/src/relay/`: frames, version agreement in both skew
  directions, exec/tcp/put/pty over in-process pipes, the credit window, the stream limit,
  a copy against interactive traffic on a throttled link, refusal of any stream kind
  that would listen, a second `HELLO`, and the relay ending when its input closes;
  where a `tcp` stream may go and the refusal of anywhere else, an unknown node
  answered from a read made for it with the reads spaced (asserted as counts of reads
  and least times, so a slow machine cannot fail it), a copy that takes its name only
  when whole, a copy cut off with its connection gone by the time the relay returns,
  which staged files a sweep removes and which it leaves, a stream reset at the receive
  ceiling while a ping is still answered, and a peer cut off for never reading its
  answers. A client never asks a version-1 relay for a terminal (the next frame it sends
  is the ping that follows), and a version-1 client's `pty` `OPEN` is reset while its
  other streams work. On Unix, terminals against a real login shell (`/bin/sh` in
  tests): bytes both ways at the opened size, `TERM`, the shell leading its own session,
  the exit status; a new size seen by `stty`; hangup when the client drops the stream
  and when the relay's input closes; more than a window each way; and keystroke echo
  while a copy runs on a throttled link. The bootstrap script runs
  under a real `sh` on Unix, and (in `lib.rs`, with the other remote scripts) under
  every installed login shell behind a profile that prints first.
- `crates/chimaera-remote/src/transport.rs`: the same calls the connect flow makes,
  against an in-process relay: one connection for concurrent calls, a dropped
  connection reading as a dropped ssh, forwards, upload, the attached-job child; an
  exec's deadline behind its own and another caller's dial, a refusal reading as 126,
  the single-use hop listener, a build sent beside an older binary not counting as
  installed, (Windows) a held ssh ending with the job that owns it, and a terminal
  carried from the relay connection through the bridge (on Windows the relay's refusal
  reaching the terminal as the reason).
- `crates/chimaera-remote/src/terminal_bridge.rs`: the endpoint and the bridge's frame
  pump: bytes both ways and the exit status, hangup when the bridge goes, only the token
  getting in and only once, an endpoint nobody comes to removing its ticket, a terminal
  that cannot be opened saying why, output that keeps flowing while typing waits on the
  far end, ticket names, and UTF-16 input with a split surrogate pair.
- `crates/chimaera/tests/relay_terminal.rs`: the real bridge process (`chimaera
  relay-terminal`) on a real pty, a ConPTY through `cmd.exe /d /c` on Windows: raw
  input (`^C`, an arrow key, a non-ASCII character), no local echo, a resize reaching
  the far end, output shown, and the remote status as the bridge's own.
- `crates/chimaera/tests/relay_process.rs`: the real `chimaera relay` process over its
  stdin and stdout, on every platform, including a copy cut off with the connection
  (no staged file once the process has exited) and a relay killed mid-copy (the next
  relay started there removes its file).
- `crates/chimaera/tests/connect_sshd.rs` (Unix; the Linux CI job): `chimaera connect`
  end to end against a local sshd, over the relay (one sign-in per connect, counted in
  sshd's log; the account's sessions print a greeting on stdout first; a host that
  holds an older binary ends up with this build where the daemon starts) and over the
  ControlMaster.
