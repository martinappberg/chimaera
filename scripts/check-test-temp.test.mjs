import test from 'node:test';
import assert from 'node:assert/strict';
import { checkSource } from './check-test-temp.mjs';

test('a hand-built temp path is refused', () => {
  assert.equal(checkSource('let d = std::env::temp_dir().join("x");').length, 1);
  assert.equal(checkSource('tempfile::Builder::new().prefix("chimaera-a-").tempdir();').length, 1);
});

test('temp_dir as a plain value, comments and excused lines pass', () => {
  assert.equal(checkSource('let cwd = std::env::temp_dir();').length, 0);
  assert.equal(checkSource('// std::env::temp_dir().join("x")').length, 0);
  assert.equal(checkSource('// temp-ok: installer scratch\nlet d = std::env::temp_dir().join(f);').length, 0);
  assert.equal(checkSource('let d = std::env::temp_dir().join(f); // temp-ok: scratch').length, 0);
});
