// What was said on a tab, drawn: the agent's words on the left, yours on the right, and
// the code in them. Shared by the Refine tab and the Review tab.

import { el } from './core.js';
import { parse } from './markdown.js';
import { detailEl, langFor, lineTokens, paintRanges } from './source.js';
import { paintMarkdown } from './viewer.js';

/** The agent's bubble, on the left. */
export function bubble(/** @type {string} */ cls = '') {
  return el('div', cls ? `rf-msg rf-agent ${cls}` : 'rf-msg rf-agent');
}

/** Yours, with whether it went, and a click back into the bar while it has not. */
export function mine(/** @type {string} */ text, /** @type {boolean} */ sent, /** @type {(() => void) | null} */ edit) {
  const wrap = el('div', 'rf-mine-wrap');
  const b = wrap.appendChild(el(edit ? 'button' : 'div', `rf-msg rf-mine${sent ? '' : ' staged'}`, text));
  if (edit) {
    /** @type {HTMLButtonElement} */ (b).type = 'button';
    b.title = 'Not sent yet · click to change';
    b.onclick = edit;
  }
  wrap.appendChild(el('span', 'rf-stat', sent ? 'sent' : 'not sent yet'));
  return wrap;
}

/** The agent at work: three dots and what it is doing. */
export function typing(/** @type {string} */ what) {
  const b = bubble('rf-typing');
  const dots = b.appendChild(el('span', 'rf-dots'));
  for (let i = 0; i < 3; i++) dots.appendChild(el('span'));
  b.appendChild(el('span', '', what));
  return b;
}

/** A fenced block's info string, ```` ```rust crates/x.rs:12 ````: a language,
 *  a path, or both. The language falls back to the path's. */
function fenceInfo(/** @type {string} */ info) {
  const words = info.trim().split(/\s+/).filter(Boolean);
  const path = words.find((w) => /[/.]/.test(w)) ?? '';
  const named = words.find((w) => w !== path) ?? '';
  const file = path.replace(/:\d+.*$/, '');
  const lang = (named && window.Prism?.languages[named] ? named : null) ?? langFor(named ? `x.${named}` : '') ?? langFor(file);
  const at = Number(/:(\d+)/.exec(path)?.[1] ?? 0);
  return { path, named, lang, at };
}

/** A code block, coloured as the file viewer colours it, with its line numbers
 *  when the fence named where it starts. */
function codeBlock(/** @type {string} */ info, /** @type {string} */ code) {
  const { path, named, lang, at } = fenceInfo(info);
  const box = el('div', at ? 'rf-code numbered' : 'rf-code');
  if (path || named) {
    const head = box.appendChild(el('div', 'rf-codehead'));
    head.appendChild(el('span', 'rf-codepath', path));
    head.appendChild(el('span', 'rf-codelang', named));
  }
  const body = box.appendChild(el('div', 'rf-codebody'));
  const text = code.replace(/\n$/, '');
  const toks = lineTokens(text, lang);
  text.split('\n').forEach((line, i) => {
    const row = body.appendChild(el('div', 'rf-ln'));
    if (at) row.appendChild(el('span', 'rf-no', String(at + i)));
    row.appendChild(paintRanges(el('span', 'rf-src'), line, toks[i] ?? []));
  });
  return box;
}

/** What the agent wrote, as markdown: its paragraphs and lists are what make a long
 *  answer readable. Fenced code is drawn as the rest of the tab draws it. */
export function prose(/** @type {string} */ text) {
  const box = el('div', 'rf-prose');
  let at = 0;
  const words = (/** @type {string} */ md) => { if (md.trim()) box.appendChild(paintMarkdown(parse(md.trim()))); };
  for (const m of text.matchAll(/```([^\n]*)\n([\s\S]*?)```/g)) {
    words(text.slice(at, m.index));
    box.appendChild(codeBlock(m[1] ?? '', m[2] ?? ''));
    at = m.index + m[0].length;
  }
  words(text.slice(at));
  // Nothing here opens a file, so a link to one is its name and not a dead link.
  for (const a of box.querySelectorAll('.md-file')) a.replaceWith(el('code', 'md-tick', a.textContent ?? ''));
  return box;
}

/** The evidence. Sentences and fenced code are prose; anything else, a `file:line`
 *  or a bare diff, keeps its own lines in a diff-aware block. */
export function evidence(/** @type {string} */ text) {
  const lines = text.split('\n').filter((l) => l.trim());
  return text.includes('```') || lines.every((l) => /[.?!:]$/.test(l.trim())) ? prose(text) : detailEl(text);
}
