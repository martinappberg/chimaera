import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join, relative, sep } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { rustFiles } from './check-spawn-flags.mjs';
import { checkSource } from './check-unix-only-tests.mjs';

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..');

test('a Unix-only test module without a reason fails, with its line', () => {
  const src = `fn a() {}

#[cfg(all(test, unix))]
mod tests {}

#[cfg(all(unix, test))]
#[path = "x_tests.rs"]
mod more;
`;
  assert.deepEqual(checkSource(src, 'crates/x/src/a.rs'), [
    { line: 3, gate: '#[cfg(all(test, unix))]' },
    { line: 6, gate: '#[cfg(all(unix, test))]' },
  ]);
});

test('a reason on the gate or in the comment above it passes', () => {
  const src = `// unix-only: the relay is a Unix domain socket.
#[cfg(all(test, unix))]
mod tests {}

/// Drives sh stand-ins.
/// Unix only: Windows never captures.
#[cfg(all(test, unix))]
mod more {}

#[cfg(all(test, unix))] // unix-only: SIGHUP
mod third {}
`;
  assert.deepEqual(checkSource(src, 'crates/x/src/a.rs'), []);
});

test('a reason further up, past code, does not count', () => {
  const src = `// unix-only: something else.
fn a() {}
#[cfg(all(test, unix))]
mod tests {}
`;
  assert.equal(checkSource(src, 'crates/x/src/a.rs').length, 1);
});

test('test hooks and single tests are not modules', () => {
  const src = `#[cfg(all(test, unix))]
pub(crate) fn hook() {}

mod tests {
    #[cfg(unix)]
    #[test]
    fn one() {}
}
// #[cfg(all(test, unix))]
// mod commented {}
`;
  assert.deepEqual(checkSource(src, 'crates/x/src/tests/a.rs'), []);
});

test('in a tests folder, a Unix-only module or file needs a reason too', () => {
  assert.equal(checkSource('#[cfg(unix)]\nmod probes;\n', 'crates/x/src/tests/mod.rs').length, 1);
  assert.equal(checkSource('#[cfg(unix)]\nmod probes;\n', 'crates/x/src/relay.rs').length, 0);
  assert.equal(checkSource('//! Signals.\n#![cfg(unix)]\n', 'crates/x/tests/hangup.rs').length, 1);
  assert.equal(checkSource('//! Unix only: SIGHUP.\n#![cfg(unix)]\n', 'crates/x/tests/hangup.rs').length, 0);
});

test('a Unix-only module nested in a test module needs a reason', () => {
  const src = `#[cfg(unix)]
mod production {
    #[cfg(unix)]
    mod also_production {}
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    mod sh {
        #[cfg(unix)]
        mod deeper {}
    }

    // unix-only: drives a POSIX sh.
    #[cfg(unix)]
    mod explained {}

    #[cfg(unix)]
    #[test]
    fn one() {}
}

#[cfg(unix)]
mod after_the_tests {}
`;
  assert.deepEqual(checkSource(src, 'crates/x/src/a.rs'), [
    { line: 9, gate: '#[cfg(unix)]' },
    { line: 11, gate: '#[cfg(unix)]' },
  ]);
});

test('a test gate and a Unix gate on the same module need a reason, in either order', () => {
  assert.deepEqual(checkSource('#[cfg(test)]\n#[cfg(unix)]\nmod tests {}\n', 'crates/x/src/a.rs'), [
    { line: 2, gate: '#[cfg(unix)]' },
  ]);
  assert.deepEqual(checkSource('#[cfg(unix)]\n#[cfg(test)]\nmod tests;\n', 'crates/x/src/a.rs'), [
    { line: 1, gate: '#[cfg(unix)]' },
  ]);
  assert.deepEqual(checkSource('// unix-only: SIGHUP.\n#[cfg(test)]\n#[cfg(unix)]\nmod tests {}\n', 'crates/x/src/a.rs'), []);
  assert.deepEqual(checkSource('#[cfg(test)]\n#[cfg(unix)] // unix-only: SIGHUP.\nmod tests {}\n', 'crates/x/src/a.rs'), []);
  // A test gate on something other than the module itself counts for nothing.
  assert.deepEqual(checkSource('#[cfg(test)]\nfn hook() {}\n#[cfg(unix)]\nmod relay;\n', 'crates/x/src/a.rs'), []);
});

test('the repository carries a reason on every Unix-only test module', () => {
  const problems = [];
  for (const file of rustFiles(repoRoot)) {
    const rel = relative(repoRoot, file).split(sep).join('/');
    for (const p of checkSource(readFileSync(file, 'utf8').replace(/\r\n/g, '\n'), rel)) problems.push(`${rel}:${p.line}`);
  }
  assert.deepEqual(problems, []);
});
