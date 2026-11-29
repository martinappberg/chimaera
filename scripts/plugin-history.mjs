#!/usr/bin/env node
// Rebuild plugins/plugins.history from git: every release plugins/plugins.lock
// has pinned on a ref (default origin/main), except the pins it holds now.
//
//   node scripts/plugin-history.mjs [--ref origin/main] [--write]
//
// Reads each commit's lock with `git show <commit>:plugins/plugins.lock`
// (leniently: early locks lack keys the current grammar requires, but every
// one carries id, version, repo and both sha256s). An id the current lock
// doesn't list (a retired plugin), or one whose repo differs from the current
// lock's, is left out: the daemon only vouches for a first-party copy from the
// lock's repository. Sorted by id, then version. Without --write it prints the
// file; with it, writes plugins/plugins.history. The plugin-lock workflow
// appends to the file afterwards (`appendHistory`), so this is for building
// or checking it, not for every bump.

import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { HISTORY_PATH, LOCK_PATH, historyBlock, parseHistory, parseLock } from "../.github/scripts/plugin-lock.mjs";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");

export const HEADER = `# Every release plugins/plugins.lock has pinned before its current pins: the
# daemon embeds this file and keeps a first-party copy verified while its
# version and both sha256s are one of these, so a copy installed at the pin
# stays on (and Use previous back to it asks nothing) after a newer chimaera
# pins a later version. It vouches for those exact bytes only, never another
# release with the same capabilities.
#
# The plugin-lock workflow (.github/scripts/plugin-lock.mjs) appends the pin
# each bump replaces, in the bump's own PR; scripts/plugin-history.mjs
# rebuilds the file from the lock's history on main. Same grammar as the
# lock: [[pinned]] tables of one-line "string" values (id, version,
# sha256_wasm, sha256_toml), no (id, version) twice. A release missing here
# fails closed: that copy is treated as unverified, and keeping it costs the
# user one click on the trust prompt.
`;

/** The [[plugin]] tables of an old lock: id, version, repo and the two
 *  sha256s, whatever else it has or lacks. */
export function lenientLock(text) {
  const out = [];
  let current = null;
  for (const line of text.split("\n")) {
    if (/^\s*\[\[plugin\]\]/.test(line)) {
      current = {};
      out.push(current);
      continue;
    }
    const m = /^\s*([a-z0-9_]+)\s*=\s*"([^"]*)"/.exec(line);
    if (current !== null && m !== null) current[m[1]] = m[2];
  }
  return out.filter((e) => e.id && e.version && e.repo && /^[0-9a-f]{64}$/.test(e.sha256_wasm ?? "") && /^[0-9a-f]{64}$/.test(e.sha256_toml ?? ""));
}

/** The history from a list of lock texts (any order) and the current lock. */
export function historyFrom(lockTexts, currentLock) {
  const current = new Map(parseLock(currentLock).map((e) => [e.id, e]));
  const seen = new Map();
  for (const text of lockTexts) {
    for (const e of lenientLock(text)) {
      const now = current.get(e.id);
      if (now === undefined || now.repo.toLowerCase() !== e.repo.toLowerCase()) continue;
      if (now.version === e.version) continue;
      const key = `${e.id}@${e.version}`;
      const prior = seen.get(key);
      if (prior !== undefined && (prior.sha256_wasm !== e.sha256_wasm || prior.sha256_toml !== e.sha256_toml)) {
        throw new Error(`${e.id} ${e.version} was pinned with two different sets of hashes; resolve it by hand`);
      }
      seen.set(key, { id: e.id, version: e.version, sha256_wasm: e.sha256_wasm, sha256_toml: e.sha256_toml });
    }
  }
  const num = (v) => v.split(".").map(Number);
  const entries = [...seen.values()].sort((a, b) => {
    if (a.id !== b.id) return a.id < b.id ? -1 : 1;
    const [x, y] = [num(a.version), num(b.version)];
    for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] - y[i];
    return 0;
  });
  const text = HEADER + entries.map((e) => `\n${historyBlock(e)}`).join("");
  parseHistory(text);
  return text;
}

function git(...args) {
  return execFileSync("git", args, { cwd: ROOT, encoding: "utf8", maxBuffer: 64 << 20 });
}

function main() {
  const args = process.argv.slice(2);
  const at = args.indexOf("--ref");
  const ref = at === -1 ? "origin/main" : args[at + 1];
  const commits = git("log", "--format=%H", ref, "--", LOCK_PATH).split("\n").filter(Boolean);
  const texts = commits.map((c) => git("show", `${c}:${LOCK_PATH}`));
  const text = historyFrom(texts, git("show", `${ref}:${LOCK_PATH}`));
  if (args.includes("--write")) {
    writeFileSync(join(ROOT, HISTORY_PATH), text);
    console.log(`${HISTORY_PATH}: ${parseHistory(text).length} past pins from ${commits.length} commits of ${ref}`);
  } else {
    process.stdout.write(text);
  }
}

if (process.argv[1] && import.meta.url === `file://${process.argv[1]}`) main();
