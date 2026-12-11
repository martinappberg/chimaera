import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { blankRust, checkSource, rustFiles } from './check-spawn-flags.mjs';

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..');

test('flags that hold CREATE_NO_WINDOW pass', () => {
  const src = `
fn a(cmd: &mut Command) {
    cmd.creation_flags(chimaera_core::CREATE_NO_WINDOW);
    cmd.creation_flags(chimaera_core::proc::TREE_CREATION_FLAGS | crate::win_start::CREATE_SUSPENDED);
    cmd.creation_flags(
        chimaera_core::proc::DETACHED_CREATION_FLAGS | CREATE_BREAKAWAY_FROM_JOB,
    );
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, DETACHED_PROCESS);
}`;
  assert.deepEqual(checkSource(src), []);
});

test('flags without it fail, with their line', () => {
  const src = `fn a(cmd: &mut Command) {
    cmd.creation_flags(CREATE_SUSPENDED);
    cmd.creation_flags(
        flags,
    );
}`;
  assert.deepEqual(checkSource(src), [
    { line: 2, call: 'creation_flags(CREATE_SUSPENDED)' },
    { line: 3, call: 'creation_flags(flags,)' },
  ]);
});

test('a flag that is masked off, negated or only mentioned fails', () => {
  const src = `fn a(cmd: &mut Command) {
    cmd.creation_flags(flags & !CREATE_NO_WINDOW);
    cmd.creation_flags(flags & CREATE_NO_WINDOW);
    cmd.creation_flags(CREATE_SUSPENDED | !CREATE_NO_WINDOW);
    cmd.creation_flags(has(CREATE_NO_WINDOW));
    cmd.creation_flags(CREATE_NO_WINDOW_EXTRA);
    cmd.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
    cmd.creation_flags((CREATE_SUSPENDED | chimaera_core::CREATE_NO_WINDOW));
    cmd.creation_flags(flags & !(CREATE_NO_WINDOW));
    cmd.creation_flags(f(x, CREATE_NO_WINDOW));
}`;
  assert.deepEqual(
    checkSource(src).map((p) => p.line),
    [2, 3, 4, 5, 6, 9, 10],
  );
});

test('a whole | operand passes inside redundant parentheses', () => {
  const src = `fn a(cmd: &mut Command) {
    cmd.creation_flags(a | (CREATE_NO_WINDOW));
    cmd.creation_flags(a | (b | (chimaera_core::proc::TREE_CREATION_FLAGS)));
    cmd.creation_flags((a) | (b));
}`;
  assert.deepEqual(
    checkSource(src).map((p) => p.line),
    [4],
  );
});

test('a console-ok comment on the line or the line above excuses a call', () => {
  const src = `fn a(cmd: &mut Command) {
    // console-ok: the user asked for a visible console
    cmd.creation_flags(CREATE_NEW_CONSOLE);
    cmd.creation_flags(CREATE_NEW_CONSOLE); // console-ok: same
    // console-ok:
    cmd.creation_flags(CREATE_NEW_CONSOLE);
}`;
  assert.deepEqual(checkSource(src), [{ line: 6, call: 'creation_flags(CREATE_NEW_CONSOLE)' }]);
});

test('definitions, comments and strings are not calls', () => {
  const src = `
pub fn creation_flags(&mut self, flags: u32) -> &mut Self { self }
//! cmd.creation_flags(0);
/// Set creation_flags(CREATE_SUSPENDED) here.
/* cmd.creation_flags(0); /* nested */ still a comment creation_flags(0) */
const S: &str = "creation_flags(0)";
const R: &str = r#"creation_flags("0")"#;
const C: char = '(';
fn f<'a>(x: &'a str) -> &'a str { x }
`;
  assert.deepEqual(checkSource(src), []);
});

test('the argument is read past parentheses and strings inside it', () => {
  const src = `fn a(cmd: &mut Command) {
    cmd.creation_flags(pick(")", 1) | CREATE_NO_WINDOW);
    cmd.creation_flags(pick(")", 1));
}`;
  assert.deepEqual(checkSource(src), [{ line: 3, call: 'creation_flags(pick(" ", 1))' }]);
});

test('blankRust keeps line numbers and length', () => {
  const src = 'a // x\n"b\nc"\n/* d\n*/ e';
  const out = blankRust(src);
  assert.equal(out.length, src.length);
  assert.equal(out, 'a     \n" \n "\n    \n   e');
});

test('the repository passes', () => {
  const files = rustFiles(repoRoot);
  assert.ok(files.length > 100, 'found the Rust sources');
  const problems = files.flatMap((file) =>
    checkSource(readFileSync(file, 'utf8').replace(/\r\n/g, '\n')).map((p) => `${file}:${p.line}: ${p.call}`),
  );
  assert.deepEqual(problems, []);
});
