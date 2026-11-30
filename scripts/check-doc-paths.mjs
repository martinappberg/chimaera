#!/usr/bin/env node
// The docs' second backstop, beside check-doc-links.mjs (markdown links + anchors).
// It fails on the two references that rot without a broken link:
//
//  (a) a line number into one of this repo's files: `file.ext:NN`, `file.ext:NN-MM`,
//      `file.ext#LNN`. Lines shift with every edit, so a living doc names the symbol,
//      component, CSS class or function instead. Only a reference whose file part
//      resolves to a file in this tree counts: the docs also describe the line-reference
//      grammar itself (`src/x.rs:42`, `run.py#L10-L30`), and those example files don't
//      exist here.
//  (b) a backticked repo-rooted path (`crates/…`, `web-ui/…`, `scripts/…`, `docs/…`,
//      `.claude/…`, `.codex/…`, `.agents/…`, `.github/…`, `plugins/…`, `site/…`) that
//      is not in the tree. A path git ignores passes (build output, local state), a
//      glob passes when it matches something, and ALLOWED below lists the rest.
//      `plugins/…` is also the area-relative shorthand for
//      crates/chimaera-server/src/plugins/ and web-ui/src/lib/plugins/, so a `plugins/`
//      path passes when some tracked path ends with it.
//
// Dated records keep the tree as it was when they were written, so neither rule
// applies to them:
//  - whole files: docs/design/, docs/history/, crates/chimaera-agent/protocol/passes.md,
//    and test fixtures under any tests/fixtures/ (parser inputs, not documentation);
//  - a section whose heading ends in a dated "(reviewed YYYY-MM-DD)" parenthetical
//    (ui-contracts.md's accessibility audit), down to the next heading of the same
//    or a higher level.
//
// Zero deps. Run: `node scripts/check-doc-paths.mjs` (CI runs it with the other docs checks).
// Scope: tracked + untracked-not-ignored *.md, like check-doc-links.mjs.
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, normalize } from 'node:path';

const root = execFileSync('git', ['rev-parse', '--show-toplevel'], { encoding: 'utf8' }).trim();
const listed = execFileSync('git', ['ls-files', '-co', '--exclude-standard'], {
  cwd: root,
  encoding: 'utf8',
  maxBuffer: 1 << 28,
})
  .split('\n')
  .filter(Boolean)
  // A tracked file may have been deleted or moved without staging yet.
  .filter((f) => existsSync(join(root, f)));

const EXEMPT_FILE = [
  /^docs\/design\//,
  /^docs\/history\//,
  /^crates\/chimaera-agent\/protocol\/passes\.md$/,
  /(^|\/)tests\/fixtures\//,
];
const DATED_HEADING = /\(reviewed \d{4}-\d{2}-\d{2}\)\s*$/;

// Backticked repo-rooted paths that are legitimately absent from the tree. Each entry
// says why and, when only one doc may cite it, which doc (`only`); add one only for
// a path that can never exist in a checkout.
const ALLOWED = new Map([
  // Claude Code's own runtime file in a user's project (durable cron jobs); not ours.
  ['.claude/scheduled_tasks.json', 'Claude Code runtime state in a user project'],
  // Former build folders that build-plugins.sh deletes when it finds them.
  ['plugins/dist', 'removed build folder, named as what gets cleaned up'],
  ['plugins/cache', 'removed build folder, named as what gets cleaned up'],
  // chat-mode.md's example of how a bare name claims the shallowest match.
  ['docs/notes.md', { why: 'an example path in a user workspace', only: 'docs/features/chat-mode.md' }],
]);

const ROOTED = /^(crates|web-ui|scripts|docs|plugins|site|\.claude|\.codex|\.agents|\.github)\//;
const EXT = 'rs|ts|tsx|js|mjs|cjs|svelte|css|html|json|toml|ya?ml|sh|py|md|wit|swift|txt|lock';
const LINE_REF = new RegExp(
  String.raw`(?<![\w./-])((?:\.{1,2}/)*(?:[\w.-]+/)*[\w.-]+\.(?:${EXT}))` +
    String.raw`(?::\d+(?:-\d+)?(?::\d+)?|#L\d+(?:C\d+)?(?:-L?\d+)?)(?![\w.])`,
  'g',
);

const files = new Set(listed);
const dirs = new Set();
for (const f of listed)
  for (let d = dirname(f); d !== '.'; d = dirname(d)) dirs.add(d);
const exists = (p) => files.has(p) || dirs.has(p) || existsSync(join(root, p));

// The basename / path-suffix index for (a): `App.svelte:12` means web-ui/src/App.svelte.
const suffixHit = (p) => {
  const tail = '/' + p.replace(/^(\.{1,2}\/)+/, '');
  for (const f of files) if (f.endsWith(tail) || f === tail.slice(1)) return true;
  return false;
};
const inTree = (p, docDir) => {
  const rel = normalize(join(docDir, p));
  return (!rel.startsWith('..') && exists(rel)) || exists(p) || suffixHit(p);
};

const shorthandHit = (p) => {
  const tail = '/' + p;
  for (const f of files) if (f.endsWith(tail)) return true;
  for (const d of dirs) if (d.endsWith(tail)) return true;
  return false;
};

const ignored = (p) => {
  for (const q of [p, p.replace(/\/?$/, '/')]) {
    try {
      execFileSync('git', ['check-ignore', '-q', '--no-index', q], { cwd: root, stdio: 'ignore' });
      return true;
    } catch {
      // exit 1: not ignored
    }
  }
  return false;
};

const SHORTHAND = /^plugins\//;
const globRe = (g) =>
  new RegExp(
    (SHORTHAND.test(g) ? '(^|/)' : '^') +
      g
        .replace(/[.+^$()|\\]/g, '\\$&')
        .replace(/\{([^}]*)\}/g, (_, alts) => '(' + alts.split(',').join('|') + ')')
        .replace(/\*\*\/?/g, '\0')
        .replace(/\*/g, '[^/]*')
        .replace(/\?/g, '[^/]')
        .replace(/\0/g, '.*') +
      '(/.*)?$',
  );
const globMatches = (g) => {
  const re = globRe(g);
  for (const f of files) if (re.test(f)) return true;
  for (const d of dirs) if (re.test(d)) return true;
  return false;
};

const problems = [];
const mds = listed.filter((f) => f.endsWith('.md') && !EXEMPT_FILE.some((re) => re.test(f)));

for (const rel of mds) {
  const docDir = dirname(rel);
  let fence = null;
  let datedLevel = 0; // heading level of the dated section we're inside, 0 = none
  readFileSync(join(root, rel), 'utf8')
    .split('\n')
    .forEach((line, i) => {
      const where = `${rel}:${i + 1}`;
      const run = /^\s{0,3}(`{3,}|~{3,})/.exec(line)?.[1];
      if (fence === null && run) fence = run;
      else if (fence !== null && run && run[0] === fence[0] && run.length >= fence.length) {
        fence = null;
        return;
      }
      const heading = fence === null && /^(#{1,6})\s+(.*)$/.exec(line);
      if (heading) {
        const level = heading[1].length;
        if (datedLevel && level <= datedLevel) datedLevel = 0;
        if (DATED_HEADING.test(heading[2])) datedLevel = level;
      }
      if (datedLevel) return;

      // (a) line references, anywhere on the line (code spans and fences included),
      // minus URLs: a link into another repository's blob is its own business.
      const text = line.replace(/\bhttps?:\/\/\S+/g, '');
      for (const m of text.matchAll(LINE_REF))
        if (inTree(m[1], docDir))
          problems.push(`${where}: line reference \`${m[0]}\` — name the symbol instead`);

      // (b) backticked repo-rooted paths, in inline code spans outside fences.
      if (fence !== null) return;
      for (const m of line.matchAll(/(`+)([^`]+?)\1(?!`)/g)) {
        let tok = m[2].trim().split(/\s+/)[0].replace(/^\.\//, '');
        if (!ROOTED.test(tok) || /[<>…$]/.test(tok)) continue;
        tok = tok
          .replace(/(::|#).*$/, '') // a symbol or an anchor after the path
          .replace(/:\d.*$/, '') // a line reference: rule (a) reports it
          .replace(/[,.;:)]+$/, '');
        const allowed = ALLOWED.get(tok.replace(/\/$/, ''));
        if (allowed !== undefined && (typeof allowed === 'string' || allowed.only === rel)) continue;
        const glob = /[*?[{]/.test(tok);
        const bare = tok.replace(/\/$/, '');
        if (glob ? globMatches(tok) : exists(bare) || (SHORTHAND.test(bare) && shorthandHit(bare)))
          continue;
        // A glob nothing matches still passes when its literal head is ignored.
        const head = glob ? tok.slice(0, tok.search(/[*?[{]/)).replace(/[^/]*$/, '') : tok;
        if (head && ignored(head.replace(/\/$/, ''))) continue;
        problems.push(`${where}: \`${m[2].trim()}\` — ${glob ? 'glob matches nothing' : 'no such path'}`);
      }
    });
}

if (problems.length) {
  console.error(`✗ ${problems.length} stale doc path or line reference(s):`);
  for (const p of problems) console.error('  ' + p);
  process.exit(1);
}
console.log(`✓ doc paths OK (${mds.length} markdown files checked)`);
