#!/usr/bin/env node
// A test module that runs only on Unix says why.
//
// Chimaera runs natively on Windows, and most of it is written on macOS: a
// whole test module gated to Unix is behaviour Windows CI never checks. Some
// are right to be (a Unix domain socket, SIGHUP, a POSIX `sh` remote), so the
// gate stays allowed, but it must carry a reason a reviewer can weigh:
// `unix-only: <reason>` in a comment on one of the item's attribute lines or
// in the comment lines directly above them. Checked:
//
//   #[cfg(all(test, unix))] mod …        anywhere
//   #[cfg(test)] #[cfg(unix)] mod …      anywhere (either order)
//   #[cfg(unix)] mod …                   inside an inline `#[cfg(test)] mod … {`
//   #[cfg(unix)] mod …                   in a file under a `tests` folder
//   #![cfg(unix)]                        in a file under a `tests` folder
//                                        (the reason anywhere above it)
//
// A production `#[cfg(unix)] mod` elsewhere is not a test and is not checked,
// nor is one Unix-only test inside a shared module: the module around it
// already runs on Windows. Zero dependencies.
//
//   node scripts/check-unix-only-tests.mjs [--root DIR]
import { readFileSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

import { blankRust, rustFiles } from './check-spawn-flags.mjs';

const REASON = /unix[- ]only:\s*\S/i;
const TEST_AND_UNIX = /^#\[cfg\(all\((?:test,\s*unix|unix,\s*test)\)\)\]$/;
const UNIX = '#[cfg(unix)]';
const MOD = /^(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+/;

/** A gate that compiles its item for tests only, and not for Unix only:
 *  `#[cfg(test)]`, or `#[cfg(all(…))]` naming `test` but not `unix`. */
function testGate(attr) {
  const m = attr.match(/^#\[cfg\((test|all\([^()]*\))\)\]$/);
  return Boolean(m) && /\btest\b/.test(m[1]) && !/\bunix\b/.test(m[1]);
}

/** For each line of blanked `code`, whether it lies inside the body of an
 *  inline module gated to tests (`#[cfg(test)] mod tests { … }`). */
function testBodies(code) {
  const depth = [0];
  for (const line of code) {
    let d = depth[depth.length - 1];
    for (const c of line) d += c === '{' ? 1 : c === '}' ? -1 : 0;
    depth.push(d);
  }
  const inside = new Array(code.length).fill(false);
  for (let k = 0; k < code.length; k++) {
    if (!testGate(code[k].trim())) continue;
    let item = k + 1;
    while (item < code.length && (code[item].trim() === '' || code[item].trim().startsWith('#['))) item++;
    if (!MOD.test((code[item] ?? '').trim()) || !code[item].includes('{')) continue;
    for (let at = item + 1; at < code.length && depth[at] > depth[item]; at++) inside[at] = true;
  }
  return inside;
}

/** Whether `rel` (forward slashes) is a file of a `tests` folder. */
function inTestsFolder(rel) {
  return rel.split('/').slice(0, -1).includes('tests');
}

/** The problems in one file: `{ line, gate }` for each Unix-only test module
 *  with no reason. `rel` is the file's path from the repository root. */
export function checkSource(src, rel) {
  const code = blankRust(src).split('\n');
  const lines = src.split('\n');
  const tests = inTestsFolder(rel);
  const inTest = testBodies(code);
  const problems = [];
  for (let k = 0; k < code.length; k++) {
    const attr = code[k].trim();
    if (tests && attr === '#![cfg(unix)]') {
      if (!lines.slice(0, k + 1).some((line) => REASON.test(line))) problems.push({ line: k + 1, gate: attr });
      continue;
    }
    if (!attr.startsWith('#[')) continue;
    // The item's attributes, from this first one: past further attributes
    // and blank or comment lines to the item itself.
    const start = k;
    let item = k + 1;
    while (item < code.length && (code[item].trim() === '' || code[item].trim().startsWith('#['))) item++;
    k = item - 1;
    const group = [];
    for (let at = start; at < item; at++) if (code[at].trim().startsWith('#[')) group.push(at);
    const forTests = tests || inTest[start] || group.some((at) => testGate(code[at].trim()));
    const gate = group.find((at) => TEST_AND_UNIX.test(code[at].trim()) || (forTests && code[at].trim() === UNIX));
    if (gate === undefined || !MOD.test((code[item] ?? '').trim())) continue;
    // The reason: on one of the item's attribute lines, or in the comment
    // lines directly above them.
    let found = lines.slice(start, item).some((line) => REASON.test(line));
    for (let up = start - 1; !found && up >= 0 && lines[up].trim().startsWith('//'); up--) found = REASON.test(lines[up]);
    if (!found) problems.push({ line: gate + 1, gate: code[gate].trim() });
  }
  return problems;
}

function main(argv) {
  const at = argv.indexOf('--root');
  const root = resolve(at >= 0 ? argv[at + 1] : join(fileURLToPath(import.meta.url), '..', '..'));
  const files = rustFiles(root);
  const problems = [];
  for (const file of files) {
    const rel = relative(root, file).split(sep).join('/');
    for (const p of checkSource(readFileSync(file, 'utf8').replace(/\r\n/g, '\n'), rel)) {
      problems.push(`${rel}:${p.line}: ${p.gate}`);
    }
  }
  if (problems.length) {
    console.error(`✗ ${problems.length} test module(s) run only on Unix without saying why:`);
    for (const problem of problems) console.error(`  ${problem}`);
    console.error(
      '  Windows CI never runs these. Make the module portable (see `fake_cli` in\n' +
        '  crates/chimaera-server/src/tests/agent_probe.rs), or say why it cannot be with a\n' +
        '  `// unix-only: <reason>` comment on the gate.',
    );
    process.exit(1);
  }
  console.log(`✓ Unix-only test modules OK (${files.length} Rust files)`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2));
