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

const BAD = /temp_dir\s*\(\s*\)\s*\.\s*join\b|\.\s*prefix\s*\(\s*"chimaera-/;
const EXCUSE = /temp-ok:\s*\S/;
const SKIP_DIRS = new Set(['target', 'node_modules', '.git', 'dist', 'dist-test']);
const OWNER = 'crates/chimaera-core/src/test_support.rs';

/** Problems in one file's text: `{ line, text }` per offending line. */
export function checkSource(src) {
  const raw = src.split('\n');
  // Blanking strips string contents, so the prefix literal is looked for in
  // the raw line, and only where the blanked line still has code.
  const code = blankRust(src).split('\n');
  const problems = [];
  code.forEach((line, i) => {
    const hit = BAD.test(line) || (/\.\s*prefix\s*\(/.test(line) && /\.\s*prefix\s*\(\s*"chimaera-/.test(raw[i]));
    if (!hit) return;
    if (EXCUSE.test(raw[i]) || (i > 0 && EXCUSE.test(raw[i - 1]))) return;
    problems.push({ line: i + 1, text: raw[i].trim() });
  });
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
