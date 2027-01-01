// Text into nodes. No HTML anywhere: the page's own CSP refuses it
// (`require-trusted-types-for`), and an agent's words are somebody else's.

import { badgeHues, gradientBadge, identiconBadge } from '../../web/js/badge-art.js';
import { parse } from '../../web/js/markdown.js';

/** An element `index.html` has. */
export const $ = (/** @type {string} */ id) => /** @type {HTMLElement} */ (document.getElementById(id));

/** @template {keyof HTMLElementTagNameMap} T
 *  @param {T} tag @param {string} [cls] @param {(string | Node)[]} kids @returns {HTMLElementTagNameMap[T]} */
export function el(tag, cls = '', ...kids) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  node.append(...kids);
  return node;
}

/** A button that says what it does with its words, or with `label` when it has none. */
export function button(/** @type {string} */ cls, /** @type {(string | Node)[]} */ kids, /** @type {() => void} */ press, label = '') {
  const b = el('button', cls, ...kids);
  b.type = 'button';
  if (label) b.setAttribute('aria-label', label);
  b.onclick = press;
  return b;
}

const SVG = 'http://www.w3.org/2000/svg';
/** A line drawing on the desktop's 16px grid. */
function drawing(/** @type {number} */ size, /** @type {number} */ width, /** @type {string[]} */ paths) {
  const svg = document.createElementNS(SVG, 'svg');
  for (const [k, v] of Object.entries({
    viewBox: '0 0 16 16', width: size, height: size, fill: 'none', stroke: 'currentColor',
    'stroke-width': width, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true',
  })) svg.setAttribute(k, String(v));
  for (const d of paths) {
    const p = document.createElementNS(SVG, 'path');
    p.setAttribute('d', d);
    svg.append(p);
  }
  return svg;
}
export const ICON = {
  caret: () => {
    const c = drawing(14, 1.6, ['m6 3 5 5-5 5']);
    c.setAttribute('class', 'car');
    return c;
  },
  plus: () => drawing(17, 1.3, ['M8 3.5v9M3.5 8h9']),
  archive: () => drawing(17, 1.3, ['M2.5 4.5h11v2h-11z', 'M3.5 6.5v6h9v-6', 'M6.5 9h3']),
  find: () => drawing(15, 1.5, ['M11.5 7a4.5 4.5 0 1 1-9 0a4.5 4.5 0 0 1 9 0', 'm10.5 10.5 3.5 3.5']),
  back: () => drawing(20, 1.5, ['m10 3-5 5 5 5']),
  settings: () => drawing(21, 1.3, ['M2 5h7M12 5h2M2 11h2M7 11h7', 'M12 5a1.5 1.5 0 1 1-3 0a1.5 1.5 0 0 1 3 0', 'M7 11a1.5 1.5 0 1 1-3 0a1.5 1.5 0 0 1 3 0']),
  send: () => drawing(18, 1.8, ['M8 13V3M3.5 7.5 8 3l4.5 4.5']),
  stop: () => {
    const s = drawing(18, 1, ['M5 3.5h6A1.5 1.5 0 0 1 12.500 5v6a1.5 1.5 0 0 1-1.500 1.500H5A1.5 1.5 0 0 1 3.500 11V5A1.5 1.5 0 0 1 5 3.500z']);
    s.setAttribute('fill', 'currentColor');
    return s;
  },
};
/** The product's mark, `docs/logo-dark.svg` without the name. */
export function mark() {
  const svg = drawing(20, 13, ['M18 34 44 60 18 86', 'M46 34 72 60 46 86', 'M86 86h16']);
  svg.setAttribute('viewBox', '8 24 104 72');
  svg.setAttribute('class', 'mark');
  return svg;
}

const bandColour = (/** @type {number} */ band) =>
  getComputedStyle(document.documentElement).getPropertyValue(`--co-${band}`).trim();
/** A project's badge as the desktop draws it, without an image: those are on the desktop. */
export function badge(/** @type {import('../types').Project} */ c, /** @type {import('../types').Project[]} */ all) {
  const hue = badgeHues(all, bandColour).get(c.path) ?? 0;
  const svg = (c.identicon ? identiconBadge : gradientBadge)(c.name, hue);
  svg.setAttribute('class', 'bdg');
  svg.setAttribute('aria-hidden', 'true');
  return svg;
}

/** @typedef {{ key: string, sig: unknown, make: () => Element }} Part */
/** @type {WeakMap<Element, Map<string, { sig: string, node: Element }>>} */
const drawn = new WeakMap();
/** Make `into` hold these parts, and touch only what differs.
 *
 *  **A part whose `sig` is the same keeps its node.** A press that lands while its own
 *  button is rebuilt is lost, an opened tool would shut, and the list moves every two
 *  seconds while an agent works. So `sig` names everything `make` draws. */
export function patch(/** @type {Element} */ into, /** @type {Part[]} */ parts) {
  const old = drawn.get(into) ?? new Map();
  const now = new Map();
  /** @type {Element | null} */
  let last = null;
  for (const { key, sig, make } of parts) {
    const s = JSON.stringify(sig);
    const had = old.get(key);
    const node = had && had.sig === s ? had.node : make();
    now.set(key, { sig: s, node });
    const at = last ? last.nextElementSibling : into.firstElementChild;
    if (at !== node) into.insertBefore(node, at);
    last = node;
  }
  drawn.set(into, now);
  const keep = new Set([...now.values()].map((p) => p.node));
  for (const child of [...into.children]) if (!keep.has(child)) child.remove();
}

/** Inline markdown: code, strong, emphasis and links. A link opens outside the app, and
 *  only on the web: a path in the repo is a name here and nothing to press. */
function inline(/** @type {HTMLElement} */ into, /** @type {string} */ text) {
  const marks = /(`+)([\s\S]+?)\1|\*\*([\s\S]+?)\*\*|__([\s\S]+?)__|(?<![\w*])\*([^\s*](?:[^*]*[^\s*])?)\*(?![\w*])|!?\[([^\]]*)\]\(([^)\s]+)[^)]*\)|(https?:\/\/[^\s<>)\]]*[^\s<>)\].,;:!?'"])/g;
  let at = 0;
  for (const m of text.matchAll(marks)) {
    into.append(text.slice(at, m.index));
    at = m.index + m[0].length;
    const [, , code, strong, strong2, em, name, to, bare] = m;
    if (code !== undefined) into.append(el('code', '', code.trim() || code));
    else if (strong ?? strong2) into.append(inline(el('strong'), strong ?? strong2 ?? ''));
    else if (em) into.append(inline(el('em'), em));
    else into.append(link(bare ?? to ?? '', bare ?? name ?? ''));
  }
  into.append(text.slice(at));
  return into;
}
export function link(/** @type {string} */ to, /** @type {string} */ words, cls = '') {
  if (!/^https?:\/\//.test(to)) return el('code', cls, words || to);
  const a = el('a', cls, words || to);
  a.href = to;
  a.target = '_blank';
  a.rel = 'noopener noreferrer';
  return a;
}

/** What an agent wrote, with its paragraphs, lists and code. */
export function prose(/** @type {string} */ text) {
  const out = el('div', 'ag');
  blocks(out, text);
  return out;
}
function blocks(/** @type {HTMLElement} */ into, /** @type {string} */ text) {
  for (const b of parse(text)) {
    if (b.kind === 'heading') into.append(inline(el('h3'), b.text));
    else if (b.kind === 'code') into.append(el('pre', 'code', el('code', '', b.text)));
    else if (b.kind === 'rule') into.append(el('hr'));
    else if (b.kind === 'quote') blocks(into.appendChild(el('blockquote')), b.lines.join('\n'));
    else if (b.kind === 'table') into.append(table(b));
    else if (b.kind === 'list') into.append(list(b));
    else into.append(inline(el('p'), b.text));
  }
}
function list(/** @type {{ ordered: boolean, items: { text: string, depth: number }[] }} */ { ordered, items }) {
  const root = el(ordered ? 'ol' : 'ul');
  /** @type {HTMLElement[]} */
  const open = [root];
  for (const item of items) {
    const want = Math.min(item.depth, open.length) + 1;
    while (open.length > want) open.pop();
    if (open.length < want) {
      const nested = el(ordered ? 'ol' : 'ul');
      (open.at(-1)?.lastElementChild ?? root).append(nested);
      open.push(nested);
    }
    open.at(-1)?.append(inline(el('li'), item.text));
  }
  return root;
}
function table(/** @type {{ head: string[], rows: string[][] }} */ { head, rows }) {
  const t = el('table');
  t.append(el('tr', '', ...head.map((c) => inline(el('th'), c))));
  for (const r of rows) t.append(el('tr', '', ...r.map((c) => inline(el('td'), c))));
  // Its own sideways scroll, or a wide one makes the whole chat as wide.
  return el('div', 'wide', t);
}

/** The lines of a change, coloured as the desktop's diff. */
export function diff(/** @type {string} */ file, /** @type {string[]} */ lines) {
  const pre = el('pre');
  const kind = (/** @type {string} */ l) => (/^(\+\+\+|---) /.test(l) ? '' : l.startsWith('+') ? 'a' : l.startsWith('-') ? 'd' : '');
  for (const l of lines) pre.append(el('div', kind(l), l || ' '));
  const count = (/** @type {string} */ c) => lines.filter((l) => kind(l) && l.startsWith(c)).length;
  const head = el('header', '', el('span', '', file.split('/').slice(-3).join('/')), el('i', '', `+${count('+')}`), el('i', '', `-${count('-')}`));
  return el('div', 'cd', ...(file ? [head] : []), pre);
}

/** Said to a screen reader as well, under what was pressed. */
export const why = (/** @type {string} */ text) => {
  const p = el('div', 'er', text);
  p.setAttribute('role', 'status');
  return p;
};
