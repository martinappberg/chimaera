#!/usr/bin/env node
// A test module that runs only on Unix says why.
//
// Chimaera runs natively on Windows, and most of it is written on macOS: a
// whole test module gated to Unix is behaviour Windows CI never checks. Some
// are right to be (a Unix domain socket, SIGHUP, a POSIX `sh` remote), so the
// gate stays allowed, but it must carry a reason a reviewer can weigh:
// `unix-only: <reason>` in a comment on the attribute's line or in the
// comment lines directly above it. Checked:
//
//   #[cfg(all(test, unix))] mod …        anywhere
//   #[cfg(unix)] mod …                   in a file under a `tests` folder
//   #![cfg(unix)]                        in a file under a `tests` folder
//                                        (the reason anywhere above it)
//
// One Unix-only test inside a shared module is not checked: the module
// around it already runs on Windows. Zero dependencies.
//
//   node scripts/check-unix-only-tests.mjs [--root DIR]
import { readFileSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

import { blankRust, rustFiles } from './check-spawn-flags.mjs';

const REASON = /unix[- ]only:\s*\S/i;
const TEST_AND_UNIX = /^#\[cfg\(all\((?:test,\s*unix|unix,\s*test)\)\)\]$/;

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
  const problems = [];
  for (let k = 0; k < code.length; k++) {
    const attr = code[k].trim();
    if (tests && attr === '#![cfg(unix)]') {
      if (!lines.slice(0, k + 1).some((line) => REASON.test(line))) problems.push({ line: k + 1, gate: attr });
      continue;
    }
    if (!(TEST_AND_UNIX.test(attr) || (tests && attr === '#[cfg(unix)]'))) continue;
    // The gated item: past further attributes and blank or comment lines.
    let item = k + 1;
    while (item < code.length && (code[item].trim() === '' || code[item].trim().startsWith('#['))) item++;
    if (!/^(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+/.test((code[item] ?? '').trim())) continue;
    // The reason: on the attribute's line, or in the comment lines above it.
    let found = REASON.test(lines[k]);
    for (let up = k - 1; !found && up >= 0 && lines[up].trim().startsWith('//'); up--) found = REASON.test(lines[up]);
    if (!found) problems.push({ line: k + 1, gate: attr });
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
