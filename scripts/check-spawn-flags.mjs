#!/usr/bin/env node
// Every Windows `creation_flags(...)` call keeps the child's console hidden.
//
// The daemon and the app have no console, so a console program they start
// without CREATE_NO_WINDOW opens a window on the user's desktop. Clippy
// (clippy.toml) makes every spawn start at chimaera_core::proc::command,
// which sets the flag; but a later `creation_flags(X)` replaces the flags
// rather than adding to them, so X must hold it again. This check fails on
// any call whose argument does not OR in one of the flag sets that do:
// CREATE_NO_WINDOW, proc::TREE_CREATION_FLAGS, proc::DETACHED_CREATION_FLAGS
// or DETACHED_PROCESS (no console at all). A deliberate exception, such as a
// visible console the user asked for, carries `console-ok: <reason>` in a
// comment on the call's line or the line above. Zero dependencies.
//
//   node scripts/check-spawn-flags.mjs [--root DIR]
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

/** Flags that leave no console window: one of these must be ORed into the
 *  argument, as a whole top-level `|` operand (an optional `a::b::` path
 *  before it, redundant parentheses around it). A mention under `!` or `&`,
 *  as in `flags & !CREATE_NO_WINDOW`, removes it; one inside a call, as in
 *  `f(x, CREATE_NO_WINDOW)`, says nothing about the result. */
const HIDDEN_NAME =
  /^(?:[A-Za-z_]\w*\s*::\s*)*(?:CREATE_NO_WINDOW|TREE_CREATION_FLAGS|DETACHED_CREATION_FLAGS|DETACHED_PROCESS)$/;

/** `s` split at each `sep` outside parentheses, brackets and braces. */
function splitTop(s, sep) {
  const parts = [];
  let depth = 0;
  let from = 0;
  for (let k = 0; k < s.length; k++) {
    const c = s[k];
    if ('([{'.includes(c)) depth++;
    else if (')]}'.includes(c)) depth--;
    else if (c === sep && depth === 0) (parts.push(s.slice(from, k)), (from = k + 1));
  }
  parts.push(s.slice(from));
  return parts;
}

/** `s` trimmed, without parentheses that wrap all of it. */
function unwrap(s) {
  let t = s.trim();
  while (t.startsWith('(') && t.endsWith(')')) {
    let depth = 0;
    let k = 0;
    for (; k < t.length; k++) {
      if (t[k] === '(') depth++;
      else if (t[k] === ')' && --depth === 0) break;
    }
    if (k !== t.length - 1) break; // `(a) | (b)`: the first `(` closes early
    t = t.slice(1, -1).trim();
  }
  return t;
}

/** Whether the expression `expr` ORs in a flag set from HIDDEN_NAME. */
function holdsHidden(expr) {
  const operands = splitTop(unwrap(expr), '|');
  if (operands.length > 1) return operands.some(holdsHidden);
  return HIDDEN_NAME.test(unwrap(operands[0]));
}

/** The flags argument of a call's argument list: the last one (a
 *  `CommandExt::creation_flags(&mut cmd, flags)` call has two), a trailing
 *  comma ignored. */
function flagsArgument(args) {
  const parts = splitTop(args, ',');
  if (parts.length > 1 && parts[parts.length - 1].trim() === '') parts.pop();
  return parts[parts.length - 1];
}
const EXCUSE = /console-ok:\s*\S/;
const SKIP_DIRS = new Set(['target', 'node_modules', '.git', 'dist', 'dist-test']);

/** `src` with comments and string/char literal contents replaced by spaces
 *  (newlines kept), so a search finds only code and line numbers hold. */
export function blankRust(src) {
  const out = src.split('');
  const blank = (from, to) => {
    for (let k = from; k < to; k++) if (out[k] !== '\n') out[k] = ' ';
  };
  let i = 0;
  const n = src.length;
  while (i < n) {
    const c = src[i];
    const next = src[i + 1];
    if (c === '/' && next === '/') {
      const end = src.indexOf('\n', i);
      const stop = end === -1 ? n : end;
      blank(i, stop);
      i = stop;
    } else if (c === '/' && next === '*') {
      let depth = 1;
      let j = i + 2;
      while (j < n && depth > 0) {
        if (src[j] === '/' && src[j + 1] === '*') (depth++, (j += 2));
        else if (src[j] === '*' && src[j + 1] === '/') (depth--, (j += 2));
        else j++;
      }
      blank(i, j);
      i = j;
    } else if ((c === 'r' || (c === 'b' && next === 'r')) && !/[A-Za-z0-9_]/.test(src[i - 1] ?? '') && /^b?r#*"/.test(src.slice(i, i + 260))) {
      const m = src.slice(i).match(/^b?r(#*)"/);
      const close = `"${m[1]}`;
      const start = i + m[0].length;
      const end = src.indexOf(close, start);
      const stop = end === -1 ? n : end;
      blank(start, stop);
      i = stop + close.length;
    } else if (c === '"') {
      let j = i + 1;
      while (j < n && src[j] !== '"') j += src[j] === '\\' ? 2 : 1;
      blank(i + 1, j);
      i = j + 1;
    } else if (c === "'") {
      // A char literal ('x', '\n', '\u{1F600}'), never a lifetime ('a).
      const m = src.slice(i, i + 16).match(/^'(\\(u\{[0-9a-fA-F]+\}|x[0-9a-fA-F]{2}|.)|[^\\'\n])'/);
      if (m) {
        blank(i + 1, i + m[0].length - 1);
        i += m[0].length;
      } else i++;
    } else i++;
  }
  return out.join('');
}

/** The problems in one file's source: `{ line, call }` for each call whose
 *  flags may show a console and that carries no `console-ok:` excuse. */
export function checkSource(src) {
  const code = blankRust(src);
  const lines = src.split('\n');
  const problems = [];
  const call = /\bcreation_flags\s*\(/g;
  let m;
  while ((m = call.exec(code))) {
    const before = code.slice(Math.max(0, m.index - 40), m.index);
    if (/\bfn\s+$/.test(before)) continue; // a definition, not a call
    let depth = 1;
    let j = m.index + m[0].length;
    while (j < code.length && depth > 0) {
      if (code[j] === '(') depth++;
      else if (code[j] === ')') depth--;
      j++;
    }
    const args = code.slice(m.index + m[0].length, j - 1);
    if (holdsHidden(flagsArgument(args))) continue;
    const line = code.slice(0, m.index).split('\n').length;
    if (EXCUSE.test(lines[line - 1] ?? '') || EXCUSE.test(lines[line - 2] ?? '')) continue;
    problems.push({ line, call: `creation_flags(${args.replace(/\s+/g, ' ').trim()})` });
  }
  return problems;
}

/** Every `.rs` file under `dirs` (relative to `root`), build output skipped. */
export function rustFiles(root, dirs = ['crates', 'plugins']) {
  const found = [];
  const walk = (dir) => {
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (entry.isDirectory()) {
        if (!SKIP_DIRS.has(entry.name)) walk(join(dir, entry.name));
      } else if (entry.name.endsWith('.rs')) found.push(join(dir, entry.name));
    }
  };
  for (const dir of dirs) walk(join(root, dir));
  return found.sort();
}

function main(argv) {
  const at = argv.indexOf('--root');
  const root = resolve(at >= 0 ? argv[at + 1] : join(fileURLToPath(import.meta.url), '..', '..'));
  const files = rustFiles(root);
  const problems = [];
  for (const file of files) {
    const rel = relative(root, file).split(sep).join('/');
    for (const p of checkSource(readFileSync(file, 'utf8').replace(/\r\n/g, '\n'))) {
      problems.push(`${rel}:${p.line}: ${p.call}`);
    }
  }
  if (problems.length) {
    console.error(`✗ ${problems.length} creation_flags call(s) may open a console window:`);
    for (const problem of problems) console.error(`  ${problem}`);
    console.error(
      "  The flags replace proc::command's CREATE_NO_WINDOW: include it (or TREE_/DETACHED_CREATION_FLAGS),\n" +
        '  or mark a deliberate console with a `// console-ok: <reason>` comment.',
    );
    process.exit(1);
  }
  console.log(`✓ spawn flags OK (${files.length} Rust files)`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2));
