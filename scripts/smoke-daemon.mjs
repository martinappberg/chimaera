#!/usr/bin/env node
// Headless end-to-end smoke against a RUNNING daemon — the "verify live" floor
// where no browser pane exists (Claude cloud sessions; see
// docs/agent-guides/cloud-sessions.md), and half of CI's Windows smoke
// (scripts/smoke-windows.ps1). Opens a workspace, spawns a shell session,
// round-trips a command through the session WebSocket (first-frame auth,
// binary PTY frames), reads the same output back from a second connection's
// replay, then deletes the session. Zero dependencies; Node 22's built-in
// WebSocket and fetch.
//
//   node scripts/smoke-daemon.mjs [manifest.json] [workspace-root] [--keep <file>] [--resume <file>] [--stop]
//
// --keep <file>    leave the session and workspace open and write their ids to
//                  <file>, so a daemon restart can be checked with a live session.
// --resume <file>  instead of opening a session, find the one --keep left (a
//                  restarted daemon must have restored it), run a command in it,
//                  then clean up.
// --stop           finish with POST /api/v1/stop (the session-preserving graceful
//                  stop) so a CI step can then assert the daemon process exits.
//
// Defaults: the isolated daemon's manifest (.chimaera-dev/data/manifest.json,
// written by .claude/skills/develop/serve-isolated.sh) and the repo root.
import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
if (args.includes('--help') || args.includes('-h')) {
  console.log(
    'usage: node scripts/smoke-daemon.mjs [manifest.json] [workspace-root] [--keep <file>] [--resume <file>] [--stop]',
  );
  process.exit(0);
}
// A flag that takes a value consumes the argument after it.
const valued = new Set(['--keep', '--resume']);
const flags = new Map();
const positional = [];
for (let i = 0; i < args.length; i += 1) {
  if (valued.has(args[i])) {
    if (args[i + 1] === undefined) throw new Error(`${args[i]} needs a file`);
    flags.set(args[i], args[(i += 1)]);
  } else if (args[i].startsWith('--')) flags.set(args[i], true);
  else positional.push(args[i]);
}
const stopAtEnd = flags.has('--stop');
const keepFile = flags.get('--keep');
const resumeFile = flags.get('--resume');
if (keepFile && resumeFile) throw new Error('--keep and --resume are separate runs');
const manifestPath = positional[0] ?? resolve(root, '.chimaera-dev/data/manifest.json');
const workspaceRoot = positional[1] ?? root;
const { port, token } = JSON.parse(readFileSync(manifestPath, 'utf8'));
const base = `http://127.0.0.1:${port}`;

async function api(method, path, body) {
  const res = await fetch(base + path, {
    method,
    headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  if (!res.ok) throw new Error(`${method} ${path} → ${res.status} ${text}`);
  return text ? JSON.parse(text) : null;
}

// Opens the session's socket, authenticates, optionally types `input`, and
// resolves once `marker` shows up in the PTY bytes. With no input, what
// arrives is the daemon's replay of the session's earlier output.
function waitForOutput(sessionId, marker, input) {
  return new Promise((resolveRun, reject) => {
    const ws = new WebSocket(`ws://127.0.0.1:${port}/ws/sessions/${sessionId}`);
    ws.binaryType = 'arraybuffer';
    let seen = '';
    let settled = false;
    const fail = (message) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      ws.close();
      reject(new Error(`${message}; last output:\n${seen.slice(-500)}`));
    };
    const timer = setTimeout(() => fail(`no "${marker}" within 20s`), 20000);
    ws.onopen = () => {
      ws.send(JSON.stringify({ type: 'auth', token }));
      if (input !== undefined) ws.send(new TextEncoder().encode(input));
    };
    ws.onmessage = (ev) => {
      if (typeof ev.data === 'string') return; // JSON control frames
      seen += new TextDecoder().decode(ev.data);
      if (seen.includes(marker) && !settled) {
        settled = true;
        clearTimeout(timer);
        ws.close();
        resolveRun();
      }
    };
    ws.onerror = () => fail('session websocket error');
    // The server hangs up on a rejected first-frame auth or a vanished session.
    ws.onclose = (ev) => fail(`session websocket closed (code ${ev.code}) before the marker — stale token?`);
  });
}

// The marker is computed by the shell, so seeing it proves a real round trip
// (input reached the PTY, output came back) rather than a local echo. The
// same line works in POSIX shells and PowerShell (`$((6*7))` is a
// subexpression there too), and the typed echo of the command never contains
// the computed marker. The file it writes first proves where the shell
// stands: a relative name lands in the workspace root only if the PTY really
// started there, which is the point when that path has spaces and non-ASCII
// letters.
async function roundTrip(sessionId, word, a, b) {
  const proof = `.chimaera-smoke-${process.pid}-${word}.tmp`;
  const proofPath = join(workspaceRoot, proof);
  const marker = `chimaera-${word}-${a * b}`;
  try {
    await waitForOutput(sessionId, marker, `echo here > ${proof}; echo chimaera-${word}-$((${a}*${b}))\r`);
    if (!existsSync(proofPath)) {
      throw new Error(`the shell did not write ${proof} in ${workspaceRoot}: it started somewhere else`);
    }
    console.log(`✓ PTY round trip over /ws/sessions/${sessionId}, in the workspace root`);
    // A second connection that only authenticates: the marker can reach it
    // from the daemon's replay alone.
    await waitForOutput(sessionId, marker);
    console.log('✓ a second connection got the same output from replay');
  } finally {
    rmSync(proofPath, { force: true });
  }
}

let workspaceId;
let sessionId;
let addedWorkspace;
if (resumeFile) {
  ({ workspaceId, sessionId, addedWorkspace } = JSON.parse(readFileSync(resumeFile, 'utf8')));
  const row = (await api('GET', '/api/v1/sessions')).find((s) => s.id === sessionId);
  if (!row) throw new Error(`session ${sessionId} was not restored`);
  if (!row.alive) throw new Error(`session ${sessionId} was restored but is not alive`);
  console.log(`✓ session ${sessionId} restored and alive`);
} else {
  // Opening a workspace is idempotent (an existing root is returned as-is); note
  // whether this run added it so cleanup doesn't remove one the user already had.
  const known = new Set((await api('GET', '/api/v1/workspaces')).map((w) => w.id));
  const workspace = await api('POST', '/api/v1/workspaces', { root: workspaceRoot });
  workspaceId = workspace.id;
  addedWorkspace = !known.has(workspace.id);
  try {
    sessionId = (await api('POST', '/api/v1/sessions', { workspace_id: workspaceId, kind: 'shell', cols: 100, rows: 30 }))
      .id;
  } catch (err) {
    if (addedWorkspace) await api('DELETE', `/api/v1/workspaces/${workspaceId}`).catch(() => {});
    throw err;
  }
  console.log(`workspace ${workspaceId} → shell session ${sessionId}`);
}

let passed = false;
try {
  if (resumeFile) await roundTrip(sessionId, 'resume', 6, 8);
  else await roundTrip(sessionId, 'smoke', 6, 7);
  passed = true;
} finally {
  // A kept session stays for the next run only when this one passed.
  if (!(keepFile && passed)) {
    await api('DELETE', `/api/v1/sessions/${sessionId}`).catch(() => {});
    if (addedWorkspace) await api('DELETE', `/api/v1/workspaces/${workspaceId}`).catch(() => {});
  }
}
if (keepFile) {
  writeFileSync(keepFile, JSON.stringify({ workspaceId, sessionId, addedWorkspace }));
  console.log(`session ${sessionId} left open for the restart check`);
}

if (stopAtEnd) {
  await api('POST', '/api/v1/stop');
  console.log('✓ POST /api/v1/stop accepted');
}
