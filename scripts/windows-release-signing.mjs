#!/usr/bin/env node
// Helpers for the SignPath-signed Windows release leg in release.yml
// (docs/agent-guides/releases.md#windows-signing-signpath). Two commands:
//
//   mark-nsis <exe>   Stamp the unbundled app as NSIS-installed, the patch
//                     `tauri bundle` would otherwise make AFTER signing (which
//                     breaks the signature). The app reads it: the updater picks
//                     its installer by it, and toast identity needs "installed".
//   build [args...]   tauri-action's `tauriScript` in the signed leg. The bundle
//                     was built, Authenticode-signed and updater-signed by earlier
//                     steps, so this builds nothing: it checks that exactly one
//                     installer is there and that its updater signature verifies
//                     against the app's updater key over the FINAL (signed) bytes,
//                     then lets the action upload it and merge latest.json.
//                     A .sig over the pre-signing bytes would break every
//                     installed Windows app's update, so this gate stays.
import { createHash, createPublicKey, verify } from 'node:crypto';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { pathToFileURL } from 'node:url';

// tauri-utils `platform::bundle_type` reads this 27-byte slot; the bundler's
// `patch_binary` swaps UNK for the bundle's tag. Same length on purpose.
const UNKNOWN = Buffer.from('__TAURI_BUNDLE_TYPE_VAR_UNK');
const NSIS = Buffer.from('__TAURI_BUNDLE_TYPE_VAR_NSS');

export function markNsis(bytes) {
  const at = bytes.indexOf(UNKNOWN);
  if (at === -1) {
    if (bytes.includes(NSIS)) throw new Error('already marked as NSIS-installed');
    throw new Error('no bundle-type slot found: has Tauri changed __TAURI_BUNDLE_TYPE?');
  }
  if (bytes.indexOf(UNKNOWN, at + 1) !== -1) {
    throw new Error('more than one bundle-type slot found; refusing to guess');
  }
  const out = Buffer.from(bytes);
  NSIS.copy(out, at);
  return out;
}

// minisign, as Tauri's updater uses it: a base64 text box whose second line is
// alg(2) | key id(8) | ed25519 sig(64); "ED" signs the BLAKE2b-512 of the file,
// "Ed" the file itself. The global signature covers sig | trusted comment.
function unbox(base64Box, what) {
  const lines = Buffer.from(base64Box.trim(), 'base64').toString('utf8').split(/\r?\n/);
  if (!lines[0]?.startsWith('untrusted comment:')) throw new Error(`${what}: not a minisign box`);
  return lines;
}

function ed25519Key(raw) {
  return createPublicKey({
    key: { kty: 'OKP', crv: 'Ed25519', x: raw.toString('base64url') },
    format: 'jwk',
  });
}

export function verifyUpdaterSignature(data, sigFileText, pubkeyBase64) {
  const pk = Buffer.from(unbox(pubkeyBase64, 'updater pubkey')[1], 'base64');
  if (pk.length !== 42 || pk.subarray(0, 2).toString() !== 'Ed') {
    throw new Error('updater pubkey: unexpected format');
  }
  const lines = unbox(sigFileText, 'signature');
  const sig = Buffer.from(lines[1] ?? '', 'base64');
  const trusted = lines[2] ?? '';
  const global = Buffer.from(lines[3] ?? '', 'base64');
  if (sig.length !== 74 || !trusted.startsWith('trusted comment: ') || global.length !== 64) {
    throw new Error('signature: unexpected format');
  }
  if (!sig.subarray(2, 10).equals(pk.subarray(2, 10))) {
    throw new Error('signature was made by a different key than the app trusts');
  }
  const alg = sig.subarray(0, 2).toString();
  if (alg !== 'ED' && alg !== 'Ed') throw new Error(`signature: unknown algorithm ${alg}`);
  const key = ed25519Key(pk.subarray(10));
  const signed = alg === 'ED' ? createHash('blake2b512').update(data).digest() : data;
  if (!verify(null, signed, key, sig.subarray(10))) {
    throw new Error('signature does not match these bytes (signed before the file changed?)');
  }
  const comment = trusted.slice('trusted comment: '.length);
  if (!verify(null, Buffer.concat([sig.subarray(10), Buffer.from(comment)]), key, global)) {
    throw new Error('signature: trusted comment does not verify');
  }
  return comment;
}

function checkSignedBundle(appDir) {
  const config = JSON.parse(readFileSync(join(appDir, 'tauri.conf.json'), 'utf8'));
  const nsisDir = join(appDir, 'target', 'release', 'bundle', 'nsis');
  const installers = readdirSync(nsisDir).filter((name) => name.endsWith('-setup.exe'));
  if (installers.length !== 1) {
    throw new Error(`expected one installer in ${nsisDir}, found ${installers.length}`);
  }
  const installer = join(nsisDir, installers[0]);
  const comment = verifyUpdaterSignature(
    readFileSync(installer),
    readFileSync(`${installer}.sig`, 'utf8'),
    config.plugins.updater.pubkey,
  );
  // `tauri build` binds the file name and app version into the trusted
  // comment; a hand re-sign must too (`signer sign --app-version`).
  const fields = comment.split('\t');
  for (const field of [`file:${basename(installer)}`, `version:${config.version}`]) {
    if (!fields.includes(field)) throw new Error(`updater signature lacks ${field}: ${comment}`);
  }
  console.log(`signed bundle ready: ${basename(installer)} (${comment})`);
}

function main([command, ...args]) {
  if (command === 'mark-nsis' && args.length === 1) {
    writeFileSync(args[0], markNsis(readFileSync(args[0])));
    console.log(`${args[0]}: marked as NSIS-installed`);
  } else if (command === 'build') {
    // tauri-action runs `<tauriScript> build <args>` from the app directory.
    checkSignedBundle(process.cwd());
  } else {
    throw new Error('usage: windows-release-signing.mjs mark-nsis <exe> | build [tauri args]');
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(`windows-release-signing: ${error.message}`);
    process.exit(1);
  }
}
