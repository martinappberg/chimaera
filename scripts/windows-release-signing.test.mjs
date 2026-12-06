// node --test scripts/windows-release-signing.test.mjs
// Pins what the signed Windows release leg relies on, without Windows tools:
// the signCommand the bundler gets, identical compile/build configs, Microsoft's
// SignTool invocation, and the publication gate's judgments. The bundler round
// trip itself was rehearsed with a throwaway certificate
// (docs/agent-guides/releases.md#windows-signing-azure-artifact-signing).
import assert from 'node:assert/strict';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import { test } from 'node:test';

import {
  TIMESTAMP_URL,
  checkSignLog,
  judgeAuthenticode,
  profileOf,
  signingConfig,
  signtoolArgs,
  tauriArgs,
  updaterPubkey,
  verifyUpdaterSignature,
} from './windows-release-signing.mjs';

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

test('the signCommand is the object form, one file per call', () => {
  const node = 'C:\\Program Files\\nodejs\\node.exe';
  const script = 'D:\\a\\chimaera\\chimaera\\scripts\\windows-release-signing.mjs';
  assert.deepEqual(signingConfig(node, script), {
    bundle: { windows: { signCommand: { cmd: node, args: [script, 'sign', '%1'] } } },
  });
});

test('compile and build hand Tauri the same config, so cargo does not rebuild', () => {
  const passed = ['--config', '{"build":{"beforeBuildCommand":""}}'];
  const config = signingConfig('node', 'sign.mjs');
  const compile = tauriArgs('compile', passed, config);
  const build = tauriArgs('build', passed, config);
  assert.deepEqual(compile, ['build', '--no-bundle', ...passed, '--config', JSON.stringify(config)]);
  assert.deepEqual(compile.filter((arg) => arg !== '--no-bundle'), build);
  assert.throws(() => tauriArgs('bundle', passed, config), /unknown command/);
});

test("SignTool runs Microsoft's Artifact Signing invocation, timestamped", () => {
  const args = signtoolArgs({ dlib: 'C:\\as\\Azure.CodeSigning.Dlib.dll', metadata: 'C:\\as\\metadata.json', file: 'C:\\x\\a b.exe' });
  assert.equal(args[0], 'sign');
  const after = (flag) => args[args.indexOf(flag) + 1];
  assert.equal(after('/fd'), 'SHA256');
  assert.equal(after('/tr'), TIMESTAMP_URL);
  assert.equal(TIMESTAMP_URL, 'http://timestamp.acs.microsoft.com');
  assert.equal(after('/td'), 'SHA256');
  assert.equal(after('/dlib'), 'C:\\as\\Azure.CodeSigning.Dlib.dll');
  assert.equal(after('/dmdf'), 'C:\\as\\metadata.json');
  assert.equal(args.at(-1), 'C:\\x\\a b.exe', 'the file is one argument, last');
  assert.ok(!args.includes('/t'), 'never the legacy Authenticode timestamp');
});

test('the profile follows --debug the way tauri-action reads it', () => {
  assert.equal(profileOf(['--config', '{}']), 'release');
  assert.equal(profileOf(['--debug']), 'debug');
  assert.equal(profileOf(['-d']), 'debug');
});

test('the updater pubkey comes from the app config unless an inline --config overrides it', () => {
  const base = { plugins: { updater: { pubkey: 'BASE' } } };
  assert.equal(updaterPubkey(base, ['--config', '{"build":{"beforeBuildCommand":""}}']), 'BASE');
  assert.equal(updaterPubkey(base, ['--config', '{"plugins":{"updater":{"pubkey":"OVERRIDE"}}}']), 'OVERRIDE');
  assert.equal(updaterPubkey(base, ['--config', 'windows.conf.json']), 'BASE', 'a file path is not parsed');
  assert.throws(() => updaterPubkey({}, []), /no updater pubkey/);
});

test('the sign log must show the app, the uninstaller and the installer', () => {
  const mainBinary = 'D:\\a\\target\\release\\chimaera.exe';
  const installer = 'D:\\a\\target\\release\\bundle\\nsis\\chimaera_1.2.3_x64-setup.exe';
  const uninstaller = 'C:\\Users\\runneradmin\\AppData\\Local\\Temp\\nsc1A2B.tmp';
  const plugin = 'C:\\Users\\runneradmin\\AppData\\Local\\tauri\\NSIS\\Plugins\\x86-unicode\\nsis_tauri_utils.dll';
  const all = [mainBinary, plugin, uninstaller, installer].map((file) => ({ file }));
  assert.equal(checkSignLog(all, { mainBinary, installer }).length, 4);
  // Windows paths compare case-insensitively.
  assert.doesNotThrow(() => checkSignLog(all, { mainBinary: mainBinary.toUpperCase(), installer }));
  const without = (file) => all.filter((entry) => entry.file !== file);
  assert.throws(() => checkSignLog(without(mainBinary), { mainBinary, installer }), /chimaera\.exe was not signed/);
  assert.throws(() => checkSignLog(without(installer), { mainBinary, installer }), /setup\.exe was not signed/);
  assert.throws(() => checkSignLog(without(uninstaller), { mainBinary, installer }), /uninstaller was not signed/);
  assert.throws(() => checkSignLog([], { mainBinary, installer }), /not signed/);
});

test('Authenticode must be Valid and timestamped; a rehearsal also accepts an untrusted root', () => {
  const ok = { status: 'Valid', message: 'Signature verified.', signer: 'CN=Lieberose', timestamper: 'CN=Microsoft TSA' };
  assert.match(judgeAuthenticode('a-setup.exe', ok), /Valid, CN=Lieberose, timestamped by CN=Microsoft TSA/);
  const untrusted = { ...ok, status: 'UnknownError', message: 'untrusted root' };
  assert.throws(() => judgeAuthenticode('a-setup.exe', untrusted), /UnknownError/);
  assert.doesNotThrow(() => judgeAuthenticode('a-setup.exe', untrusted, { rehearsal: true }));
  const unsigned = { status: 'NotSigned', message: 'not signed', signer: null, timestamper: null };
  assert.throws(() => judgeAuthenticode('a-setup.exe', unsigned, { rehearsal: true }), /not signed/);
  assert.throws(() => judgeAuthenticode('a-setup.exe', { ...ok, timestamper: null }), /without a timestamp/);
  const broken = { ...ok, status: 'HashMismatch', message: 'changed after signing' };
  assert.throws(() => judgeAuthenticode('a-setup.exe', broken, { rehearsal: true }), /HashMismatch/);
});

test('an updater signature over the final bytes verifies and returns its trusted comment', () => {
  const { pubkey, signFile } = minisignKey();
  const data = Buffer.from('signed installer bytes');
  const comment = 'timestamp:1\tfile:chimaera_1.2.3_x64-setup.exe\tversion:1.2.3';
  assert.equal(verifyUpdaterSignature(data, signFile(data, comment), pubkey), comment);
  assert.equal(verifyUpdaterSignature(data, signFile(data, comment, 'Ed'), pubkey), comment);
});

test('an updater signature over the pre-Authenticode bytes is rejected', () => {
  const { pubkey, signFile } = minisignKey();
  const sig = signFile(Buffer.from('unsigned installer'), 'timestamp:1\tfile:x-setup.exe');
  assert.throws(
    () => verifyUpdaterSignature(Buffer.from('unsigned installer + authenticode'), sig, pubkey),
    /does not match these bytes/,
  );
});

test("another key's updater signature is rejected", () => {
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
