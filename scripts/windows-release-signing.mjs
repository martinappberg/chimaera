#!/usr/bin/env node
// The Authenticode-signed Windows release build of release.yml's `app-windows`
// job (docs/agent-guides/releases.md#windows-signing-azure-artifact-signing).
// Only the signed build runs this; the unsigned build never does. Three commands, all
// run from crates/chimaera-app:
//
//   compile [tauri args]  `tauri build --no-bundle` with the signing config, so
//                         the dependencies compile before the job logs in to
//                         Azure. The config must equal `build`'s: the CLI hands
//                         the merged config to cargo (TAURI_CONFIG), and a change
//                         invalidates more than the app crate, which cargo
//                         rebuilds every time anyway (tauri-build watches a
//                         `capabilities` directory this app does not have).
//   build [tauri args]    tauri-action's `tauriScript`. `tauri build` with
//                         Tauri's own `bundle.windows.signCommand` pointed at
//                         `sign` below, then a gate before the action uploads:
//                         the installer and the app inside it carry valid,
//                         timestamped Authenticode signatures, the uninstaller
//                         was signed, and the updater .sig verifies over the
//                         FINAL installer bytes (a .sig over pre-signing bytes
//                         breaks every installed app's update).
//   sign <file>           The signCommand. SignTool with Microsoft's Artifact
//                         Signing dlib; the dlib authenticates as the Azure CLI
//                         session azure/login opened (metadata.json excludes
//                         every other credential).
//
// Why signCommand: tauri-bundler 2.10 (tauri-cli 2.12) calls it at the right
// points. It writes the bundle-type marker into chimaera.exe, signs it, packs it
// into the NSIS installer, signs NSIS's plugin DLLs, signs the uninstaller via
// `!uninstfinalize`, then the installer; tauri-cli writes the updater .sig after
// bundling returns. Signing outside that order either breaks the signature (a
// patch after it) or the update (a .sig before it).
import { execFileSync } from 'node:child_process';
import { createHash, createPublicKey, verify } from 'node:crypto';
import {
  appendFileSync,
  existsSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
} from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const TIMESTAMP_URL = 'http://timestamp.acs.microsoft.com';
const PRODUCT = 'chimaera';
const SIGN_ENV = ['WINDOWS_SIGNTOOL', 'WINDOWS_SIGNING_DLIB', 'WINDOWS_SIGNING_METADATA'];

// The object form of signCommand: no whitespace splitting, so a path with
// spaces (node's, the script's) survives. Tauri swaps "%1" for each file.
export function signingConfig(node, script) {
  return { bundle: { windows: { signCommand: { cmd: node, args: [script, 'sign', '%1'] } } } };
}

export function tauriArgs(command, passed, config) {
  const json = JSON.stringify(config);
  if (command === 'compile') return ['build', '--no-bundle', ...passed, '--config', json];
  if (command === 'build') return ['build', ...passed, '--config', json];
  throw new Error(`unknown command ${command}`);
}

// Microsoft's documented invocation (SHA-256 file and timestamp digests, its
// RFC 3161 authority). Artifact Signing certificates live three days, so a
// signature without a timestamp stops verifying soon after the release.
export function signtoolArgs({ dlib, metadata, file }) {
  return [
    'sign', '/v', '/fd', 'SHA256', '/tr', TIMESTAMP_URL, '/td', 'SHA256',
    '/d', PRODUCT, '/dlib', dlib, '/dmdf', metadata, file,
  ];
}

export function profileOf(args) {
  return args.includes('--debug') || args.includes('-d') ? 'debug' : 'release';
}

// The updater pubkey the build signs against: tauri.conf.json's, unless an
// inline --config overrides it (a later --config wins, as in the CLI).
export function updaterPubkey(baseConfig, args) {
  let pubkey = baseConfig.plugins?.updater?.pubkey;
  for (let i = 0; i < args.length; i++) {
    const value = args[i] === '--config' || args[i] === '-c' ? args[i + 1] : null;
    if (!value?.trimStart().startsWith('{')) continue;
    const override = JSON.parse(value).plugins?.updater?.pubkey;
    if (override) pubkey = override;
  }
  if (!pubkey) throw new Error('no updater pubkey in the app config');
  return pubkey;
}

const samePath = (a, b) => resolve(a).toLowerCase() === resolve(b).toLowerCase();

// Every file Tauri handed to `sign`, from its log. The uninstaller is signed
// under a temporary name inside makensis, so it is the one entry that is
// neither the app, the installer, nor an NSIS plugin DLL.
export function checkSignLog(entries, { mainBinary, installer }) {
  const files = entries.map((entry) => entry.file);
  const problems = [];
  if (!files.some((file) => samePath(file, mainBinary))) problems.push(`${basename(mainBinary)} was not signed`);
  if (!files.some((file) => samePath(file, installer))) problems.push(`${basename(installer)} was not signed`);
  const others = files.filter(
    (file) => !samePath(file, mainBinary) && !samePath(file, installer) && !/\.dll$/i.test(file),
  );
  if (others.length === 0) problems.push('the uninstaller was not signed');
  if (problems.length) throw new Error(`signCommand log: ${problems.join('; ')}`);
  return files;
}

// minisign, as Tauri's updater uses it: a base64 text box whose second line is
// alg(2) | key id(8) | ed25519 sig(64); "ED" signs the BLAKE2b-512 of the file,
// "Ed" the file itself. The global signature covers sig | trusted comment.
function unbox(base64Box, what) {
  const lines = Buffer.from(base64Box.trim(), 'base64').toString('utf8').split(/\r?\n/);
  if (!lines[0]?.startsWith('untrusted comment:')) throw new Error(`${what}: not a minisign box`);
  return lines;
}

export function verifyUpdaterSignature(data, sigFileText, pubkeyBase64) {
  const pk = Buffer.from(unbox(pubkeyBase64, 'updater pubkey')[1] ?? '', 'base64');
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
  const key = createPublicKey({
    key: { kty: 'OKP', crv: 'Ed25519', x: pk.subarray(10).toString('base64url') },
    format: 'jwk',
  });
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

// A rehearsal (no Azure, a throwaway certificate) gets UnknownError: the
// chain ends in an untrusted root. The release never sets this.
const rehearsal = process.env.CHIMAERA_SIGNING_REHEARSAL === '1';

export function judgeAuthenticode(file, sig, { rehearsal: lenient = false } = {}) {
  if (!sig.signer) throw new Error(`${file}: not signed (${sig.status}: ${sig.message})`);
  const accepted = lenient ? ['Valid', 'UnknownError'] : ['Valid'];
  if (!accepted.includes(sig.status)) throw new Error(`${file}: ${sig.status}: ${sig.message}`);
  if (!sig.timestamper) throw new Error(`${file}: signed without a timestamp`);
  return `${basename(file)}: ${sig.status}, ${sig.signer}, timestamped by ${sig.timestamper}`;
}

function authenticode(file) {
  const script = [
    '$s = Get-AuthenticodeSignature -LiteralPath $env:CHECK_FILE',
    '[pscustomobject]@{ status = "$($s.Status)"; message = $s.StatusMessage;',
    '  signer = $s.SignerCertificate.Subject; timestamper = $s.TimeStamperCertificate.Subject } |',
    '  ConvertTo-Json -Compress',
  ].join('\n');
  const out = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], {
    env: { ...process.env, CHECK_FILE: file },
    encoding: 'utf8',
  });
  return JSON.parse(out);
}

function sevenZip() {
  const installed = join(process.env.ProgramFiles ?? 'C:\\Program Files', '7-Zip', '7z.exe');
  return existsSync(installed) ? installed : '7z';
}

function runTauri(appDir, args) {
  const cli = createRequire(join(appDir, 'package.json')).resolve('@tauri-apps/cli/tauri.js');
  execFileSync(process.execPath, [cli, ...args], { cwd: appDir, stdio: 'inherit' });
}

function requireSignEnv() {
  const missing = SIGN_ENV.filter((name) => !process.env[name]);
  if (missing.length) throw new Error(`missing ${missing.join(', ')} (set by release.yml's signing setup)`);
}

function gate(appDir, args, logPath) {
  const target = process.env.CARGO_TARGET_DIR ?? join(appDir, 'target');
  const profileDir = join(target, profileOf(args));
  const nsisDir = join(profileDir, 'bundle', 'nsis');
  const installers = readdirSync(nsisDir).filter((name) => name.endsWith('-setup.exe'));
  if (installers.length !== 1) throw new Error(`expected one installer in ${nsisDir}, found ${installers.length}`);
  const installer = join(nsisDir, installers[0]);

  const entries = existsSync(logPath)
    ? readFileSync(logPath, 'utf8').trim().split('\n').filter(Boolean).map((line) => JSON.parse(line))
    : [];
  for (const file of checkSignLog(entries, { mainBinary: join(profileDir, 'chimaera.exe'), installer })) {
    console.log(`signCommand signed ${file}`);
  }

  // The bundler restores target/<profile>/chimaera.exe unsigned after
  // bundling, so the app is checked as the installer carries it.
  const extracted = mkdtempSync(join(tmpdir(), 'chimaera-signed-app-'));
  try {
    let app = null;
    try {
      execFileSync(sevenZip(), ['e', installer, `-o${extracted}`, 'chimaera.exe', '-r', '-y'], { stdio: 'ignore' });
      app = join(extracted, 'chimaera.exe');
      if (!existsSync(app)) throw new Error('chimaera.exe is not in the installer');
    } catch (error) {
      if (!rehearsal) throw new Error(`could not extract chimaera.exe from ${installers[0]}: ${error.message}`);
      console.warn(`rehearsal: skipping the in-installer app check (${error.message})`);
    }
    for (const file of app ? [installer, app] : [installer]) {
      console.log(judgeAuthenticode(file, authenticode(file), { rehearsal }));
    }
  } finally {
    rmSync(extracted, { recursive: true, force: true });
  }

  const config = JSON.parse(readFileSync(join(appDir, 'tauri.conf.json'), 'utf8'));
  const comment = verifyUpdaterSignature(
    readFileSync(installer),
    readFileSync(`${installer}.sig`, 'utf8'),
    updaterPubkey(config, args),
  );
  if (!comment.split('\t').includes(`file:${installers[0]}`)) {
    throw new Error(`updater signature is for another file: ${comment}`);
  }
  console.log(`updater signature verifies over the signed installer (${comment})`);
}

function sleep(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function sign(file) {
  requireSignEnv();
  const args = signtoolArgs({
    dlib: process.env.WINDOWS_SIGNING_DLIB,
    metadata: process.env.WINDOWS_SIGNING_METADATA,
    file,
  });
  // A timestamp authority or the signing service can fail transiently; a
  // failed SignTool run leaves the file as it was, so trying again is safe.
  for (let attempt = 1; ; attempt++) {
    try {
      execFileSync(process.env.WINDOWS_SIGNTOOL, args, { stdio: ['ignore', 'inherit', 'inherit'] });
      break;
    } catch (error) {
      if (attempt === 3) throw new Error(`SignTool failed on ${file} three times: ${error.message}`);
      console.error(`SignTool failed on ${file} (attempt ${attempt}); retrying`);
      sleep(attempt * 15_000);
    }
  }
  if (process.env.WINDOWS_SIGNING_LOG) {
    appendFileSync(process.env.WINDOWS_SIGNING_LOG, `${JSON.stringify({ file: resolve(file) })}\n`);
  }
}

function main([command, ...args]) {
  const appDir = process.cwd();
  const config = signingConfig(process.execPath, fileURLToPath(import.meta.url));
  if (command === 'sign' && args.length === 1) {
    sign(args[0]);
  } else if (command === 'compile') {
    runTauri(appDir, tauriArgs('compile', args, config));
  } else if (command === 'build') {
    requireSignEnv();
    const logDir = mkdtempSync(join(tmpdir(), 'chimaera-signing-'));
    const logPath = join(logDir, 'signed.jsonl');
    process.env.WINDOWS_SIGNING_LOG = logPath;
    try {
      runTauri(appDir, tauriArgs('build', args, config));
      gate(appDir, args, logPath);
    } finally {
      rmSync(logDir, { recursive: true, force: true });
    }
  } else {
    throw new Error('usage: windows-release-signing.mjs compile|build [tauri args] | sign <file>');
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
