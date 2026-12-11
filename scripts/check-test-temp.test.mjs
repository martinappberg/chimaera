import test from 'node:test';
import assert from 'node:assert/strict';
import { checkSource } from './check-test-temp.mjs';

test('a hand-built temp path is refused', () => {
  assert.equal(checkSource('let d = std::env::temp_dir().join("x");').length, 1);
  assert.equal(checkSource('tempfile::Builder::new().prefix("chimaera-a-").tempdir();').length, 1);
});

test('a call rustfmt wrapped over lines is refused, at the line of the call', () => {
  const join = 'let d = std::env::temp_dir()\n    .join("x");';
  assert.deepEqual(checkSource(join), [{ line: 2, text: '.join("x");' }]);
  const prefix = 'let d = tempfile::Builder::new()\n    .prefix(\n        "chimaera-a-",\n    )\n    .tempdir();';
  assert.deepEqual(
    checkSource(prefix).map((p) => p.line),
    [3],
  );
  // Another prefix, and the text inside a string, are not the call.
  assert.equal(checkSource('let d = tempfile::Builder::new()\n    .prefix("other-")\n    .tempdir();').length, 0);
  assert.equal(checkSource('let s = "temp_dir().join(x) .prefix(\\"chimaera-\\")";').length, 0);
  // The excuse may sit above a wrapped call.
  assert.equal(checkSource('// temp-ok: scratch\nlet d = std::env::temp_dir()\n    .join(f);').length, 0);
});

test('temp_dir as a plain value, comments and excused lines pass', () => {
  assert.equal(checkSource('let cwd = std::env::temp_dir();').length, 0);
  assert.equal(checkSource('// std::env::temp_dir().join("x")').length, 0);
  assert.equal(checkSource('// temp-ok: installer scratch\nlet d = std::env::temp_dir().join(f);').length, 0);
  assert.equal(checkSource('let d = std::env::temp_dir().join(f); // temp-ok: scratch').length, 0);
});
