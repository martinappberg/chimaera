// A skill's or agent's YAML frontmatter, checked the way a strict YAML
// loader reads it. Claude Code lists a skill whose `description:` holds an
// unquoted "word: word", but PyYAML refuses the file ("mapping values are
// not allowed here"), and a loader that refuses the frontmatter never offers
// the skill. Zero dependencies: this is not a YAML parser, it flags the
// plain (unquoted) values a strict one would reject or read differently.
//
//   node scripts/frontmatter-lint.mjs <SKILL.md | agent.md>...
//
// checks the files named (a plugin author's own skills, from any folder);
// scripts/check-agent-assets.mjs runs the same check over this repository's.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

/** The frontmatter block of a markdown file, or null when it has none. */
export function frontmatter(text) {
  const lines = text.split(/\r?\n/);
  if (lines[0] !== '---') return null;
  const end = lines.indexOf('---', 1);
  return end < 0 ? null : lines.slice(1, end);
}

/** Why a plain scalar is not what its author meant, or null. */
function plainProblem(value) {
  if (/:(\s|$)/.test(value)) {
    return 'holds ": " (a colon then a space), which strict YAML reads as a nested mapping — quote the value';
  }
  if (/\s#/.test(value)) return 'holds " #", which YAML reads as the start of a comment — quote the value';
  if (/^[!&*%@`]/.test(value)) return `starts with "${value[0]}", which YAML reserves — quote the value`;
  if (/^[?-]\s/.test(value)) return `starts with "${value[0]} ", which YAML reads as structure — quote the value`;
  return null;
}

/** Whether `value` is one complete quoted scalar (a trailing comment allowed). */
function quotedWhole(value) {
  const double = /^"(?:[^"\\]|\\.)*"\s*(?:#.*)?$/;
  const single = /^'(?:[^']|'')*'\s*(?:#.*)?$/;
  return value[0] === '"' ? double.test(value) : single.test(value);
}

/**
 * The problems of one file's frontmatter, as sentences. `text` is the whole
 * markdown file; a file with no frontmatter has one problem.
 */
export function frontmatterProblems(text) {
  const block = frontmatter(text);
  if (block === null) return ['has no frontmatter (a first line of ---, the keys, then ---)'];
  const problems = [];
  // The top-level key whose value the following indented lines continue,
  // and how: a plain scalar's continuation lines are plain text too.
  let open = null;
  for (const line of block) {
    if (line.trim() === '' || /^\s*#/.test(line)) continue;
    if (/^\s/.test(line)) {
      if (open?.kind === 'plain') {
        const why = plainProblem(line.trim());
        if (why) problems.push(`${open.key}: its continuation line ${why}`);
      }
      continue;
    }
    const m = line.match(/^([A-Za-z_][\w-]*):(?:\s+(.*))?$/);
    if (!m) {
      problems.push(`"${line.slice(0, 40)}" is not a key: value line`);
      open = null;
      continue;
    }
    const [, key, raw] = m;
    const value = (raw ?? '').trim();
    if (value === '' || /^[|>][+-]?\d?\s*(?:#.*)?$/.test(value) || /^[[{]/.test(value)) {
      // A nested block, a block scalar, or a flow collection: not judged here.
      open = { key, kind: 'other' };
    } else if (value[0] === '"' || value[0] === "'") {
      if (!quotedWhole(value)) problems.push(`${key}: its quoted value does not end where the line does`);
      open = { key, kind: 'other' };
    } else {
      const why = plainProblem(value);
      if (why) problems.push(`${key}: its value ${why}`);
      open = { key, kind: 'plain' };
    }
  }
  return problems;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const files = process.argv.slice(2);
  if (files.length === 0) {
    console.error('usage: node scripts/frontmatter-lint.mjs <SKILL.md | agent.md>...');
    process.exit(2);
  }
  let bad = 0;
  for (const path of files) {
    for (const problem of frontmatterProblems(readFileSync(path, 'utf8'))) {
      console.error(`${path}: ${problem}`);
      bad += 1;
    }
  }
  if (bad) process.exit(1);
  console.log(`✓ frontmatter OK (${files.length} file${files.length === 1 ? '' : 's'})`);
}
