#!/usr/bin/env node
// Every text size in `app.css` is a step of the type scale in `:root`.
//
// The sheet had thirteen sizes, and each one arrived as a reasonable-looking
// `calc(10.5px * var(--fs))` beside an `11px` neighbour. A scale only stays a scale
// if a new size has to be added to it on purpose, so this refuses a raw length in
// `font-size` or in a `font` shorthand anywhere outside the `:root` block.
//
// Allowed besides the tokens: a relative size (`em`, `%`, `inherit`), which follows
// whatever step its parent is on, and the diff's own `--code-px`, which is a
// setting the person picks.
//
// Run by `mise run check-web`.

import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const css = readFileSync(`${root}/web/app.css`, 'utf8');

// Rules that size a glyph to a box rather than set text, or that paint before the
// font-size setting exists. Each one keeps its literal on purpose.
const EXEMPT = new Map([
  ['.sess-arc', 'a spinner glyph sized to the dot it replaces, not text'],
  ['.nplus', 'the + glyph centred in a fixed 16px button'],
  ['.gr-done', 'the check mark centred in a fixed 15px circle'],
  ['.landstatus', 'the splash line, which paints before the page has a font-size setting'],
]);

// Blank out comments, keeping newlines so line numbers still point at the source.
const text = css.replace(/\/\*[\s\S]*?\*\//g, (c) => c.replace(/[^\n]/g, ' '));
const rootBlock = /:root\{[\s\S]*?\n\}/.exec(text);
if (!rootBlock) throw new Error('no :root block in app.css');
const [rootStart, rootEnd] = [rootBlock.index, rootBlock.index + rootBlock[0].length];

const lineOf = (i) => text.slice(0, i).split('\n').length;
const allowedSize = (v) =>
  /^var\(--t-[a-z]+\)$/.test(v) ||
  /^[0-9.]+(em|%)$/.test(v) ||
  v === 'inherit' ||
  v === 'calc(var(--code-px,11.5px) * var(--fs))';

const problems = [];
for (const rule of text.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
  if (rule.index >= rootStart && rule.index < rootEnd) continue;
  const selector = rule[1].trim().split(/\s+/).pop() ?? '';
  if (EXEMPT.has(selector)) continue;
  const bodyAt = rule.index + rule[1].length + 1;
  for (const d of rule[2].matchAll(/(?:^|;)\s*(font-size|font)\s*:\s*([^;]+)/g)) {
    const [prop, value] = [d[1], d[2].trim()];
    const bad = prop === 'font-size' ? !allowedSize(value) : /\d(px|rem|pt)\b/.test(value);
    if (bad) problems.push(`app.css:${lineOf(bodyAt + d.index)}  ${rule[1].trim()} { ${prop}:${value} }`);
  }
}

if (problems.length) {
  console.error('A raw text size outside the type scale. Use a --t-* token from :root,');
  console.error('or add a step there on purpose:');
  for (const p of problems) console.error(`  ${p}`);
  process.exit(1);
}
