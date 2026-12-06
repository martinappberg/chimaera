#!/usr/bin/env node
// Prints the NSIS template built into the installed Tauri CLI, the upstream
// that installer/installer.nsi forks, so a CLI bump can be merged by hand:
//
//   npm ci                                   (in crates/chimaera-app)
//   node scripts/nsis-upstream.mjs > new.nsi
//   git diff --no-index base.nsi new.nsi
//
// base.nsi is the template the fork was taken from, named in installer.nsi's
// header: crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi at the
// tauri-bundler tag of tauri-apps/tauri. Carry upstream's changes into the
// fork, then update the versions in its header (update.rs's pin test reads
// the CLI version there).
//
// The CLI is a native Node module per platform (@tauri-apps/cli-<platform>);
// the bundler keeps the template in it as one string, from "Unicode true" to
// the next NUL byte. Line endings come out as LF, as the repo stores them.

import { readdirSync, readFileSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const scope = join(dirname(fileURLToPath(import.meta.url)), "..", "node_modules", "@tauri-apps");
const native = existsSync(scope)
  ? readdirSync(scope)
      .filter((d) => d.startsWith("cli-"))
      .flatMap((d) => readdirSync(join(scope, d)).filter((f) => f.endsWith(".node")).map((f) => join(scope, d, f)))
  : [];
if (native.length === 0) {
  console.error("no @tauri-apps/cli native module under node_modules; run `npm ci` in crates/chimaera-app");
  process.exit(1);
}

const bin = readFileSync(native[0]);
const start = bin.indexOf("Unicode true\r\nManifestDPIAware true") >= 0
  ? bin.indexOf("Unicode true\r\nManifestDPIAware true")
  : bin.indexOf("Unicode true\nManifestDPIAware true");
if (start < 0) {
  console.error(`no NSIS template found in ${native[0]}`);
  process.exit(1);
}
const end = bin.indexOf(0, start);
process.stdout.write(bin.subarray(start, end).toString("utf8").replace(/\r\n/g, "\n"));
