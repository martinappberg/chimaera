#!/usr/bin/env node
// No Rust code builds a path under the system temp folder by hand.
//
// A test's temp path comes from chimaera_core::test_support::temp_path, which
// removes it when the test ends (and retries on Windows where a process still
// holds a file). `std::env::temp_dir().join(..)` or a `tempfile` builder with
// a `chimaera-` prefix leaves the folder behind when removal fails. A
// deliberate use (production code that needs the temp folder) carries
// `temp-ok: <reason>` in a comment on the line or the line above.
// crates/chimaera-core/src/test_support.rs is the one place that builds them.
// Zero dependencies.
//
//   node scripts/check-test-temp.mjs [--root DIR]
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { blankRust } from './check-spawn-flags.mjs';

// Over the blanked source, where a string is its two quotes and spaces: the
// second form ends on the opening quote, and the raw text says what follows.
const BAD = /temp_dir\s*\(\s*\)\s*\.\s*join\b|\.\s*prefix\s*\(\s*"/g;
const PREFIX = 'chimaera-';
const EXCUSE = /temp-ok:\s*\S/;
const SKIP_DIRS = new Set(['target', 'node_modules', '.git', 'dist', 'dist-test']);
const OWNER = 'crates/chimaera-core/src/test_support.rs';

/** Problems in one file's text: `{ line, text }` per offending line. */
export function checkSource(src) {
  const raw = src.split('\n');
  // Blanking empties strings and comments and keeps every offset and
  // newline. The call is matched over the whole text, not a line at a time:
  // rustfmt breaks a chain before `.join(` and `.prefix(`. The prefix literal
  // is read from the raw text at the quote the match ended on.
  const code = blankRust(src);
  const starts = [0];
  for (let k = 0; k < src.length; k++) if (src[k] === '\n') starts.push(k + 1);
  const lineOf = (offset) => {
    let lo = 0;
    let hi = starts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (starts[mid] <= offset) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  };
  const problems = [];
  const seen = new Set();
  for (const m of code.matchAll(BAD)) {
    const end = m.index + m[0].length;
    if (m[0].endsWith('"') && !src.startsWith(PREFIX, end)) continue;
    const first = lineOf(m.index);
    const last = lineOf(end - 1);
    // Excused on any line of the call, or on the line above it.
    let excused = false;
    for (let i = Math.max(0, first - 1); i <= last; i++) excused ||= EXCUSE.test(raw[i]);
    if (excused || seen.has(last)) continue;
    seen.add(last);
    problems.push({ line: last + 1, text: raw[last].trim() });
  }
  return problems;
}

function rustFiles(root) {
  const found = [];
  const walk = (dir) => {
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (entry.isDirectory()) {
        if (!SKIP_DIRS.has(entry.name)) walk(join(dir, entry.name));
      } else if (entry.name.endsWith('.rs')) found.push(join(dir, entry.name));
    }
  };
  walk(join(root, 'crates'));
  return found.sort();
}

function main(argv) {
  const at = argv.indexOf('--root');
  const root = resolve(at >= 0 ? argv[at + 1] : join(fileURLToPath(import.meta.url), '..', '..'));
  const files = rustFiles(root);
  const problems = [];
  for (const file of files) {
    const rel = relative(root, file).split(sep).join('/');
    if (rel === OWNER) continue;
    for (const p of checkSource(readFileSync(file, 'utf8').replace(/\r\n/g, '\n'))) {
      problems.push(`${rel}:${p.line}: ${p.text}`);
    }
  }
  if (problems.length) {
    console.error(`✗ ${problems.length} hand-built temp path(s):`);
    for (const problem of problems) console.error(`  ${problem}`);
    console.error(
      '  Use chimaera_core::test_support::temp_path("chimaera-<what>-…") in tests,\n' +
        '  or mark a deliberate use with a `// temp-ok: <reason>` comment.',
    );
    process.exit(1);
  }
  console.log(`✓ temp paths OK (${files.length} Rust files)`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2));
