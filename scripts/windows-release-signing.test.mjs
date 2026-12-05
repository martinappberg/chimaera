// node --test scripts/windows-release-signing.test.mjs
// The real-key round trip (`tauri signer sign`, then this verifier) was checked
// by hand; these pin the formats and the failure modes the release relies on.
import assert from 'node:assert/strict';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import { test } from 'node:test';

import { markNsis, verifyUpdaterSignature } from './windows-release-signing.mjs';

const b64 = (value) => Buffer.from(value).toString('base64');

function minisignKey(id = '0123456789abcdef') {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  const raw = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url');
  const keyId = Buffer.from(id, 'hex');
  const pubkey = b64(
    `untrusted comment: minisign public key: test\n${b64(Buffer.concat([Buffer.from('Ed'), keyId, raw]))}\n`,
  );
  const signFile = (data, comment, alg = 'ED') => {
    const message = alg === 'ED' ? createHash('blake2b512').update(data).digest() : data;
    const sig = sign(null, message, privateKey);
    const global = sign(null, Buffer.concat([sig, Buffer.from(comment)]), privateKey);
    return b64(
      `untrusted comment: signature from tauri secret key\n${b64(Buffer.concat([Buffer.from(alg), keyId, sig]))}\n` +
        `trusted comment: ${comment}\n${b64(global)}\n`,
    );
  };
  return { pubkey, signFile };
}

test('markNsis swaps the one unknown bundle-type slot for NSIS', () => {
  const exe = Buffer.from('MZ....__TAURI_BUNDLE_TYPE_VAR_UNK....');
  const marked = markNsis(exe);
  assert.equal(marked.length, exe.length);
  assert.equal(marked.toString(), 'MZ....__TAURI_BUNDLE_TYPE_VAR_NSS....');
  assert.equal(exe.toString(), 'MZ....__TAURI_BUNDLE_TYPE_VAR_UNK....', 'input untouched');
});

test('markNsis refuses a missing, repeated or already-marked slot', () => {
  assert.throws(() => markNsis(Buffer.from('MZ no slot')), /no bundle-type slot/);
  assert.throws(
    () => markNsis(Buffer.from('__TAURI_BUNDLE_TYPE_VAR_UNK __TAURI_BUNDLE_TYPE_VAR_UNK')),
    /more than one/,
  );
  assert.throws(() => markNsis(Buffer.from('__TAURI_BUNDLE_TYPE_VAR_NSS')), /already marked/);
});

test('a signature over the final bytes verifies and returns its trusted comment', () => {
  const { pubkey, signFile } = minisignKey();
  const data = Buffer.from('signed installer bytes');
  const comment = 'timestamp:1\tfile:chimaera_1.2.3_x64-setup.exe';
  assert.equal(verifyUpdaterSignature(data, signFile(data, comment), pubkey), comment);
  assert.equal(verifyUpdaterSignature(data, signFile(data, comment, 'Ed'), pubkey), comment);
});

test('a signature over the pre-Authenticode bytes is rejected', () => {
  const { pubkey, signFile } = minisignKey();
  const sig = signFile(Buffer.from('unsigned installer'), 'timestamp:1\tfile:x-setup.exe');
  assert.throws(
    () => verifyUpdaterSignature(Buffer.from('unsigned installer + authenticode'), sig, pubkey),
    /does not match these bytes/,
  );
});

test("another key's signature is rejected", () => {
  const trusted = minisignKey();
  const data = Buffer.from('installer');
  const sameId = minisignKey();
  assert.throws(
    () => verifyUpdaterSignature(data, sameId.signFile(data, 'timestamp:1'), trusted.pubkey),
    /does not match these bytes/,
  );
  const otherId = minisignKey('fedcba9876543210');
  assert.throws(
    () => verifyUpdaterSignature(data, otherId.signFile(data, 'timestamp:1'), trusted.pubkey),
    /different key/,
  );
});

test('a tampered trusted comment is rejected', () => {
  const { pubkey, signFile } = minisignKey();
  const data = Buffer.from('installer');
  const box = Buffer.from(signFile(data, 'timestamp:1\tfile:a-setup.exe'), 'base64').toString();
  const tampered = b64(box.replace('file:a-setup.exe', 'file:b-setup.exe'));
  assert.throws(() => verifyUpdaterSignature(data, tampered, pubkey), /trusted comment/);
});
