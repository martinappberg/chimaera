import assert from 'node:assert/strict';
import { test } from 'node:test';
import { frontmatter, frontmatterProblems } from './frontmatter-lint.mjs';

const file = (...lines) => ['---', ...lines, '---', '', '# Body', 'text: with a colon is fine here'].join('\n');

test('a clean frontmatter has no problems', () => {
  assert.deepEqual(
    frontmatterProblems(
      file(
        'name: decks',
        'description: Make or edit PowerPoint decks (.pptx) that look professional — never from scratch.',
        'tools: Read, Edit, Bash',
        'quoted: "one: two # three"',
        "single: 'it''s: fine'",
        'folded: >-',
        '  a block scalar: anything goes',
        'paths:',
        '  - "crates/**"',
        'flow: [a, b]',
        'url: https://example.org/x',
        '# a comment',
      ),
    ),
    [],
  );
});

test('the measured failure: a colon then a space in an unquoted description', () => {
  const problems = frontmatterProblems(
    file('name: decks', 'description: Uses the theme you name (or a curated one: Academic, Classic).'),
  );
  assert.equal(problems.length, 1);
  assert.match(problems[0], /^description: its value holds ": "/);
  // The same words, quoted, are fine.
  assert.deepEqual(
    frontmatterProblems(file('description: "Uses the theme you name (or a curated one: Academic, Classic)."')),
    [],
  );
});

test('other plain values a strict loader misreads', () => {
  const why = (line) => frontmatterProblems(file(line))[0] ?? null;
  assert.match(why('description: ends with a colon:'), /holds ": "/);
  assert.match(why('description: build it #fast'), /comment/);
  assert.match(why('description: *bold* start'), /reserves/);
  assert.match(why('description: @mention first'), /reserves/);
  assert.match(why('description: - a dash first'), /structure/);
  assert.match(why('description: "unterminated'), /does not end/);
  assert.match(why('description: "closed" and more'), /does not end/);
  assert.match(why('just some words'), /not a key: value line/);
  // A time or a URL holds a colon with no space after it: plain YAML.
  assert.equal(why('description: at 10:30 see https://example.org'), null);
});

test('a plain value continued on indented lines is checked too', () => {
  const problems = frontmatterProblems(file('description: first line', '  second line: with a colon'));
  assert.deepEqual(problems.length, 1);
  assert.match(problems[0], /continuation line holds ": "/);
});

test('no frontmatter is a problem, and only the frontmatter is read', () => {
  assert.equal(frontmatter('# Title\n'), null);
  assert.equal(frontmatter('---\nname: x\n'), null);
  assert.match(frontmatterProblems('# Title\nname: x\n')[0], /no frontmatter/);
  assert.deepEqual(frontmatter('---\r\nname: x\r\n---\r\nbody'), ['name: x']);
});
