# Releases & versioning

The single source of truth for how Chimaera versions and ships. The root
[AGENTS.md](../../AGENTS.md), the [ship-pr skill](../../.claude/skills/ship-pr/SKILL.md),
[.github/CONTRIBUTING.md](../../.github/CONTRIBUTING.md), and `.github/workflows/release.yml` all
point here — change the policy here (and in the script + its test), not by editing
five copies.

## Releases ship in batches, not per merge

A merge to `main` publishes nothing. `release.yml` runs once a day (its `schedule`)
and whenever a maintainer runs it by hand. Each run:

1. picks the newest `main` commit whose `ci.yml` push run **succeeded**, which is
   not necessarily `main`'s tip, since the tip may still be under test or red;
2. reads the squash-commit **subjects** (each defaults to its PR title) of **every
   merge since the last `v*` tag** up to that commit, and `scripts/version-bump.sh`
   decides the next version or `skip`; the largest bump any of them asks for wins;
3. builds and publishes only when a release is actually due; a `skip` sets
   `release=false` and the build + publish jobs are gated off.

Why batched: every installed app auto-updates to each release, and a release per
merge meant up to six updates a day, each a 40–95 minute build. Merging stays cheap;
users get at most one scheduled update a day.

Why the newest *green* commit and not the tip: a PR's checks ran on its branch, not
necessarily on the tree its squash-merge produced, so `main`'s own CI run is the gate.
A red `main` holds releases at the last green commit until a fix lands and passes.
One exception: a run's steps come from `release.yml` at the commit it ran on, so
when that file differs at the green commit, the run skips with a warning rather
than build a tree with steps written for another; a run whose copy agrees ships
the batch.

**Ship now** (a hotfix, or anything that shouldn't wait for the schedule): once the
merge's `ci.yml` run on `main` has passed (or, if a merge right behind it replaced
that run while it waited to start, the later merge's run), run

```sh
gh workflow run release.yml --ref main
```

Run it sooner and it releases the newest commit that *has* passed, which leaves the
fix for the next run. The run's `version` job logs the merges it read and its
decision.

## macOS signing and notarization

The native-app release uses **Developer ID Application: Lieberose Consulting AB
(8PPK8S7967)**. The identity and team ID are public and pinned in `release.yml`.
The base Tauri config keeps `signingIdentity: "-"` for development and PR builds;
`APPLE_SIGNING_IDENTITY` overrides it on releases. Keep `Entitlements.plist`: the
app also runs the daemon, whose Wasmtime plugins need executable memory, and
voice dictation needs microphone access.

Three independent credentials protect distribution:

- A Developer ID Application certificate and its private key sign the Mac app.
- An App Store Connect team API key authenticates notarization with Apple.
- The existing `TAURI_SIGNING_PRIVATE_KEY*` secrets sign updater archives. Keep
  these unchanged when configuring Apple signing so installed clients can update.

### One-time credentials

1. In Xcode's Apple Accounts settings, select Lieberose Consulting AB and create
   a Developer ID Application certificate. Check the installed identity with
   `security find-identity -v -p codesigning`.
2. Export that certificate **with its private key** as a password-protected `.p12`.
   Keep it outside the repository. Encode it for GitHub with
   `openssl base64 -A -in /absolute/path/to/certificate.p12`.
3. In App Store Connect, request API access if necessary. Create a **team** API
   key with Developer access and download its `.p8` file. Keep the downloaded
   private key safe: Apple permits one download. Record the Key ID and Issuer ID.
4. Set the following repository Actions secrets. Send private-key contents
   through stdin or the GitHub secrets form, never commit them or log them.

| Secret | Value |
|---|---|
| `APPLE_CERTIFICATE` | Base64 of the certificate and private key `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | The `.p12` export password |
| `APPLE_API_ISSUER` | App Store Connect team Issuer ID |
| `APPLE_API_KEY` | App Store Connect Key ID |
| `APPLE_API_PRIVATE_KEY` | Contents of the downloaded `.p8` file |

The workflow writes the `.p8` to a private runner-temporary file and sets
`APPLE_API_KEY_PATH`. It validates notarization authentication before building
and deletes the temporary key in an `always()` step. Tauri imports the `.p12`
for signing. Apple secrets are used only by the macOS release job; PRs do not
receive them. Missing credentials stop publication.

### Local build

Use the installed certificate, so no `.p12` export is needed locally. Set
`APPLE_SIGNING_IDENTITY` to the identity above, `APPLE_TEAM_ID=8PPK8S7967`,
`APPLE_API_ISSUER`, `APPLE_API_KEY`, and `APPLE_API_KEY_PATH` to your downloaded
key's absolute path. Follow the [develop preflight](../../.claude/skills/develop/SKILL.md#preflight-what-can-this-session-do)
before building, including Node 26 and one Rust build at a time. Then, from the
repository root:

```sh
just app-build-signed
```

For automatic local setup, put those exports in
`~/.config/chimaera/signing/env.sh` with mode `0600` and keep the `.p8` in the same
private directory. The wrapper loads that file outside CI. Do not store signing
credentials in a worktree, which may be removed after a PR merges.

macOS may ask you to authorize `codesign` to use the private key in your login
Keychain. Approve that system prompt locally when it appears. CI uses the
certificate imported into Tauri's temporary keychain instead.

This local build disables only updater artifact creation; Apple signing and
notarization remain required. For Apple-ID authentication instead of an API key,
set `APPLE_ID`, `APPLE_PASSWORD` (an app-specific password), and `APPLE_TEAM_ID`.
Keep credentials out of shell history and version control.

### Publication gate

`scripts/build-macos-release.sh` is tauri-action's custom build command. It builds
once, verifies the exact app's signature and expected certificate/team, validates
its stapled notarization ticket, checks Gatekeeper acceptance, and exercises the
real plugin reader under the hardened runtime. The wrapper then requires exactly
one DMG and passes it to
`scripts/notarize-macos-dmg.sh`. That helper verifies the container's signature and
expected certificate/team, submits it to Apple, and requires an `Accepted`
verdict within a 20-minute wait. It staples and validates the ticket, rechecks
the signature, and assesses the DMG with Gatekeeper's `open` policy. The action
uploads only after all checks succeed. Notarizing only the enclosed app does not
satisfy this gate.
The separate macOS CLI daemon artifact is outside this app-signing flow.

`node --test scripts/build-macos-release.test.mjs` verifies failure propagation
with mocked platform tools; it does not prove Apple acceptance. A real signed,
notarized build and plugin smoke are required for that evidence.

### Repair an existing DMG

The same helper can notarize an already-signed release DMG without rebuilding or
changing the enclosed app. Use a copy of the published asset and keep the original
for rollback. Verify its SHA-256 against the release API's `digest` before repair.
With the local credentials above configured:

```sh
bash scripts/notarize-macos-dmg.sh /absolute/path/to/copied-release.dmg
```

After the helper succeeds, mount the repaired image read-only and verify the app's
signature, ticket, and Gatekeeper acceptance. Replace only the matching release
asset, keeping its filename. Download it again and verify its new SHA-256, ticket,
and Gatekeeper acceptance. Stapling changes the DMG's digest; the app and its
separate signed updater archive do not change. Asset replacement resets that
asset's GitHub download counter.

References: [Apple Developer ID](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/),
[Apple distribution packaging](https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution),
[Tauri macOS signing](https://v2.tauri.app/distribute/sign/macos/).

## Windows signing (SignPath)

The Windows installer and the app inside it are Authenticode-signed through
[SignPath](https://signpath.io)'s free program for open-source projects, with a
certificate issued to SignPath Foundation. **It is off until configured.** With
the `SIGNPATH_ORGANIZATION_ID` repository variable unset, every signing step in
`release.yml`'s `app-bundles` job is skipped and the windows leg builds and
publishes exactly as before: unsigned, so SmartScreen warns on download. Setting
the variable (and the token secret) switches signing on for the next release; no
code change is needed.

### How the signed leg builds

SignPath signs files it receives as a GitHub workflow artifact, which its GitHub
connector traces back to this run (origin verification). It cannot open an NSIS
installer to sign the app inside, so the leg signs in two rounds and builds in
stages rather than in one `tauri build`:

1. `tauri build --no-bundle` compiles `chimaera.exe`. `scripts/windows-release-signing.mjs mark-nsis`
   then makes the bundle-type patch Tauri's bundler would make (tagging the binary
   as NSIS-installed; the updater and the toast identity read it). Made after
   signing, as `tauri bundle` does, it would invalidate the signature.
2. The exe is uploaded with `actions/upload-artifact`, signed by SignPath
   (artifact configuration `windows-app`), downloaded, and checked with
   `Get-AuthenticodeSignature`.
3. `tauri bundle --bundles nsis --no-binary-patching` packs the signed exe into the
   installer, with updater artifacts turned off for now.
4. The installer goes through SignPath the same way (`windows-installer`).
5. `tauri signer sign --app-version` writes the updater `.sig` over the **signed**
   installer, the bytes users download. A signature over the pre-signing bytes
   would fail every installed app's update check. The step then extracts the app
   from the installer with 7-Zip and checks both Authenticode signatures.
6. tauri-action runs with `tauriScript` set to the same script, which builds
   nothing. It verifies the `.sig` against the app's updater key, file name, and
   version, then the action uploads the installer and merges `latest.json` as usual.

Tauri's own `bundle.windows.signCommand` was the alternative: a per-file command
the bundler runs on the patched exe, the uninstaller and the installer. It
cannot produce workflow artifacts from inside `tauri build`, which SignPath
Foundation's origin verification requires, so it is not used. One consequence:
the `uninstall.exe` the installer writes stays unsigned, since NSIS generates it
during the build and Tauri signs it only through that command.

Every SignPath Foundation release needs a person to approve it, so a signed
release waits for **two approvals** (the app, then the installer). Each request
waits up to 40 minutes, and the windows leg's timeout rises to 150 minutes when
signing is on. A request denied or left to time out fails the windows leg and
publishes nothing for Windows. Windows users then stay on the previous version
until "Re-run failed jobs" rebuilds the leg and submits fresh requests.

### One-time setup in SignPath

SignPath Foundation creates the organization and project once the application is
approved. In the project:

1. Link the **GitHub.com trusted build system** to the project, so requests from
   this repository's workflow runs pass origin verification. All jobs leading to
   a request already run on GitHub-hosted runners, which open-source projects
   require.
2. Use the release signing policy (Foundation's default slug is
   `release-signing`), with manual approval and the maintainers as approvers.
   Optionally restrict it to the `main` branch; only `main` publishes.
3. Create a CI submitter user for the policy and an API token for it.
4. Add two artifact configurations with these slugs. Each workflow artifact is a
   ZIP holding one file; the `version` parameter comes from the release.
   SignPath rejects a file whose product name or version metadata differs. Tauri
   writes `chimaera` and the release version into both files.

`windows-app`:

```xml
<artifact-configuration xmlns="http://signpath.io/artifact-configuration/v1">
  <parameters>
    <parameter name="version" required="true" />
  </parameters>
  <zip-file>
    <pe-file path="chimaera.exe" product-name="chimaera" product-version="${version}">
      <authenticode-sign />
    </pe-file>
  </zip-file>
</artifact-configuration>
```

`windows-installer`:

```xml
<artifact-configuration xmlns="http://signpath.io/artifact-configuration/v1">
  <parameters>
    <parameter name="version" required="true" />
  </parameters>
  <zip-file>
    <pe-file path="chimaera_${version}_x64-setup.exe" product-name="chimaera" product-version="${version}">
      <authenticode-sign />
    </pe-file>
  </zip-file>
</artifact-configuration>
```

The Foundation also sets conditions outside the workflow. Before the first signed
release, publish a "Code signing policy" on the site and the download or release
page. It credits SignPath.io and SignPath Foundation, lists the team roles
(authors, reviewers, approvers), and links a privacy statement covering the app's
anonymous active-install count. Every team member also needs multi-factor
authentication on SignPath and GitHub.

### Repository settings

| Kind | Name | Value |
|---|---|---|
| Variable | `SIGNPATH_ORGANIZATION_ID` | The SignPath organization ID. **Setting it switches signing on.** |
| Secret | `SIGNPATH_API_TOKEN` | The CI submitter's API token |
| Variable (optional) | `SIGNPATH_PROJECT_SLUG` | Defaults to `chimaera` |
| Variable (optional) | `SIGNPATH_SIGNING_POLICY_SLUG` | Defaults to `release-signing` |

```sh
gh variable set SIGNPATH_ORGANIZATION_ID --body "<organization id>"
gh secret set SIGNPATH_API_TOKEN   # paste the token at the prompt; never on the command line
```

A set variable without the secret fails the windows leg's first step instead of
shipping unsigned. The existing `TAURI_SIGNING_PRIVATE_KEY*` secrets stay as
they are: the signed leg uses them to re-sign the update. To turn signing off
again, delete the variable.

### Verify a signed release

- The windows leg's log shows both signing requests and the
  `Get-AuthenticodeSignature` subject for the app and the installer.
- On Windows, `signtool verify /pa /v chimaera_<version>_x64-setup.exe` (Windows
  SDK) succeeds. Repeat it on the installed `chimaera.exe` (the Start menu
  shortcut's "Open file location").
- In Explorer, the installer's Properties show a **Digital Signatures** tab with
  SignPath Foundation as the signer.
- Download the installer with a browser and open it. SmartScreen names the
  publisher instead of "Unknown publisher". A new certificate can still warn until
  it gains reputation.
- An installed earlier version updates in place through Check for Updates. This
  proves the updater signature covers the signed installer.

`node --test scripts/windows-release-signing.test.mjs` pins the bundle-type patch
and the updater-signature check. Only a real release proves the SignPath round
trip.

References: [SignPath GitHub integration](https://docs.signpath.io/trusted-build-systems/github),
[artifact configuration](https://docs.signpath.io/artifact-configuration/syntax),
[SignPath Foundation conditions](https://signpath.org/terms),
[Tauri Windows signing](https://v2.tauri.app/distribute/sign/windows/).

## Linux runner migration

`ci.yml` and the four release jobs formerly using `ubuntu-latest` are temporarily
pinned to `ubuntu-24.04`. GitHub's [runner migration notice](https://github.com/actions/runner-images/issues/14748)
sets the Ubuntu 26.04 rollout window to October 19–November 19, 2026. This is a
validation hold, not a confirmed Ubuntu 26 incompatibility. An OS label still
receives image updates; it does not freeze every installed package.

The October 15 [successful CI run](https://github.com/martinappberg/chimaera/actions/runs/38783104803)
used Ubuntu 24.04 image `20261012.334.1` and Zig `0.17.0` for both musl targets.
The workflow and toolchain files inspected locally matched remote `main` during
the audit. Both workflows now explicitly select that Zig version: the pinned
[`setup-zig` action](https://github.com/mlugg/setup-zig/blob/d1434d08867e3ee9daa34448df10607b98908d29/action.yml)
otherwise falls back to the latest release when there is no `build.zig.zon`.
Keep these two Zig pins aligned. `cargo-zigbuild` is now at `0.23.4` with
`--locked`, Rust at `1.99.1` via `rust-toolchain.toml`, and Node at `26.12.0` via
`.nvmrc` and `setup-node`.

The exposure is the native host environment: C compiler/linker, glibc, shell
utilities, certificates, and downloaded tools running on that host. The published
[Ubuntu 24 image](https://github.com/actions/runner-images/blob/ubuntu24/20261012.334/images/ubuntu/Ubuntu2404-Readme.md)
and [Ubuntu 26 image](https://github.com/actions/runner-images/blob/ubuntu26/20260927.149/images/ubuntu/Ubuntu2604-Readme.md)
have different GCC/Clang, CMake, Bash, jq, curl, and OpenSSL versions. Root-workspace
native dependencies include `ring` and `libmimalloc-sys` through `cc`; it uses
rustls/ring rather than `openssl-sys` or `aws-lc-sys`, so the image's OpenSSL/CMake
changes alone do not establish a daemon build failure. `gh`, jq, rustup, and Node
22 remain available in the published Ubuntu 26 inventory. No affected command
has been shown to fail on Ubuntu 26 in this audit.

The Linux Tauri app in both `app.yml` and `release.yml` already builds on
`ubuntu-22.04`. Its apt prerequisites (`libwebkit2gtk-4.1-dev`, `libxdo-dev`,
`libssl-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, and build utilities)
are therefore outside this label migration. Changing that runner also changes
the AppImage's glibc floor and needs a separate compatibility decision. The
static musl daemon builds do not inherit the host's glibc floor in the same way.

Before lifting the temporary pin, use a validation PR with explicit
`ubuntu-26.04` runners and retain the run URLs and image versions:

1. Run every `ci.yml` job, including dependency review on a PR event, UI
   install/check/test/build, script tests, the Rust/plugin checks, and both musl
   targets. Keep Node, Rust, Zig, and cargo-zigbuild unchanged to isolate the OS.
2. Test once without restored build caches, then with caches created on Ubuntu
   26. The pinned [Rust cache action](https://github.com/Swatinem/rust-cache/blob/6323deb102c322ba6fcbdcafc7e3dddab59af2b6/src/config.ts)
   explicitly keys by OS family/architecture, not Ubuntu release or Zig version;
   other hashed inputs may differ, but do not rely on that for isolation. Give
   the validation caches a distinct `prefix-key`, include the Ubuntu label in
   the eventual cache namespace, and separate musl targets and Zig versions.
   Isolate or disable `setup-zig`'s build cache too.
3. Exercise the release daemon build steps in a build-only validation job with
   read-only permissions and no publishing/signing steps. Remove CI's
   `CARGO_PROFILE_RELEASE_LTO` and `CARGO_PROFILE_RELEASE_CODEGEN_UNITS` overrides
   so this also tests the release profile's fat LTO and single codegen unit.
   Check both binaries with `file` and `readelf`: correct architecture, no ELF
   interpreter, and no dynamic `NEEDED` libraries. Run `--version` and an
   isolated daemon smoke on x86_64 and an actual arm64 runner (or documented
   emulation), including an older supported Linux environment.
4. Check release coordination separately: `gh run list` and release reads with
   a read-only token, `scripts/version-bump.test.sh`, and the plugin-pins tests.
   Exercise artifact upload/download in the validation workflow. A successful
   scheduled release may have skipped every build because no release was due;
   it is not build evidence. Dispatching `release.yml` from a feature branch
   also skips its `version` job and cannot validate these paths. Validate actual
   release writes only in a disposable repository, never by removing main's
   publishing guard.

After those checks pass, move the pinned Ubuntu 24 job definitions in CI/release to
explicit `ubuntu-26.04` together and record the evidence here. Review this hold
before November 19, 2026; the date alone is not a reason to lift it. Local
`actionlint`, workflow-security, and documentation checks validate the patch,
but cannot establish hosted-runner compatibility.

## The version mapping (read from the SUBJECT)

| Subject prefix | Result | When to use it |
|---|---|---|
| `feat:` | **minor** (0.3.2 → 0.4.0) | a genuinely new user-facing capability |
| `fix:` · `perf:` · `revert:` | **patch** (0.3.2 → 0.3.3) | a small change that ships |
| conventional type with `!:` (e.g. `feat!:`), or `BREAKING CHANGE` / `BREAKING-CHANGE` in the subject | **major** (0.3.2 → 1.0.0) | a breaking change |
| `refactor:` · `chore:` · `docs:` · `test:` · `ci:` · `build:` · `style:` | **no release requested** | contributes no bump; CI still checks the merge |
| `[skip release]` in the subject | **no release** for that merge | explicit opt-out (wins over its own type; its code still ships with the next release) |
| anything else / no prefix | **patch** | safe default — never a silent skip |

`feat` is reserved for new capability. Don't label a fix, a refactor, or a chore as
`feat` — that's how the minor version runs away (the drift this policy fixes).

**A `feat:` carries its docs.** Because `feat:` *is* the definition of "new user-facing
capability" (this table is the single place that defines it), a `feat:` PR must also:
update the capability's [feature-catalog](../features/README.md) page (the
[document-feature](../../.claude/skills/document-feature/SKILL.md) skill), and record the
human's *why* via the [capture-feature-intent](../../.claude/skills/capture-feature-intent/SKILL.md)
skill. `fix:` / `refactor:` / `chore:` / `docs:` never trigger the intent questionnaire — that
gate is what keeps the Intent sections free of patch-level noise. The
[ship-pr](../../.claude/skills/ship-pr/SKILL.md) flow checks for the doc update.

## Subject-anchored, on purpose

The decision reads only **subjects** (`git log --first-parent --format=%s <tag>..HEAD`),
never a body.
On squash-merge GitHub folds the whole PR description into the commit body, so
reading the type / `!` / `[skip release]` from the entire message would let a stray
body line flip the bump or skip a release. Put the load-bearing bits in the **PR
title**. Use `!` in the subject for a breaking change (`feat!:`). The script also
recognizes `BREAKING CHANGE` or `BREAKING-CHANGE` in the subject; a footer in the
body is deliberately not honored, for the same reason.

## Skipping a release

Put `[skip release]` in the **PR title** (it becomes the squash subject), or simply
use a no-release type (`refactor:` / `chore:` / `docs:` / …). Both request no
release for that merge; CI still checks it. An earlier unreleased merge can still
request a release in the same run.

## The logic is tested (change the two together)

`scripts/version-bump.sh` is a pure function of `(latest-tag, subjects since it)`. It is pinned
by `scripts/version-bump.test.sh` (a characterization matrix) which runs in
`ci.yml`'s `scripts` job. When you change the policy, change the script **and** the
test in the same commit.

## CI build reuse

CI's `ui-build` job produces the embedded web assets before the separate `ui`
validation job. Rust checks and both musl builds can then run alongside the UI's
check/test steps. `ui` explicitly fails if the asset build failed, preserving
its required-check behavior. Main's complete CI run remains the release gate.

Release builds produce the UI once at `needs.version.outputs.sha`, then download
that artifact into each Unix build. Tauri's release steps disable only the
redundant frontend build command; signing, plugin smoke, and publishing gates
remain intact. Daemon attachment downloads only `chimaera-*` artifacts.

Rust CI caches include the plugin workspace. Musl Rust and Zig caches separate
Ubuntu image families and target architectures; Rust caches also name the Zig
version. Keep CI and release pins in sync when upgrading. Node uses the exact
`.nvmrc` version, and Rust uses the minimal profile with explicit components and
targets in `rust-toolchain.toml`. App PR checks also run for shared Rust crates
and toolchain changes, so a compiler upgrade gets all three desktop build gates.

TypeScript stays on 6 while `svelte-check`'s peer dependency excludes 7; update
that constraint only once the checker supports it. The frozen plugin API 0.1
keeps its existing guest bindings; the current API uses the latest bindings.

Marp remains on its stable v4 line (v5 is still a release candidate). Its KaTeX
dependency is overridden to the UI's current version to address
[GHSA-238p-pmpm-9mq7](https://github.com/advisories/GHSA-238p-pmpm-9mq7).
Keep slide rendering and untrusted-math checks in the upgrade validation; remove
the override once Marp's stable dependency range includes the patched version.

The October 15, 2026 dependency refresh uses Rust 1.99.1 and Node 26.12.0
(Node's Current line, not LTS). Registry checks covered every direct Rust
dependency and both npm manifests. `npm audit` reports zero vulnerabilities
for both npm projects. `cargo audit` reports no vulnerability-class findings
in the daemon, plugins, or app lockfiles; the app still has two informational
warnings through Tauri 2.12.4's Linux GTK3 stack:

- `glib 0.18.5`: [RUSTSEC-2024-0429](https://rustsec.org/advisories/RUSTSEC-2024-0429.html),
  an unsound `VariantStrIter`, fixed in GLib bindings 0.20 and later.
- `proc-macro-error 1.0.4`: [RUSTSEC-2024-0370](https://rustsec.org/advisories/RUSTSEC-2024-0370.html),
  unmaintained, pulled in by `glib-macros` and `gtk3-macros`.

These are existing upstream constraints, not Ubuntu 26 failures. Recheck them
when Tauri updates its GTK dependency chain; forcing GLib 0.20 into dependencies
requiring 0.18 is not a compatible lockfile update. No advisory is suppressed.
