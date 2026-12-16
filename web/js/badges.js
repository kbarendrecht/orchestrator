// A project's badge and band: the colour it carries on the rail and the panes,
// drawn from its own image, its owner's avatar, or a gradient seeded by its path.

import { CHECKOUTS, el } from './core.js';

/** @typedef {import('./core.js').Target} Target */

/** What each band is called, in band order (`--co-1` is blue): the rail header's
 *  colour menu and the settings pane's Projects group both name them from here. */
export const BAND_NAMES = ['blue', 'green', 'purple', 'sand', 'rose', 'teal', 'olive', 'indigo'];

/* **Badges only with several projects, unless you ask for them always.** With one
 * project open a badge names the only choice there is, so the rail draws no project
 * header and the panes no badge; some people want the colour anyway. This browser's
 * preference, like the zoom. */
const BADGES_KEY = 'orch.alwaysBadges';
let alwaysBadges = (() => {
  try {
    return localStorage.getItem(BADGES_KEY) === '1';
  } catch (e) {
    return false;
  }
})();
/** @type {(() => void)[]} */
const badgeListeners = [];

/** Whether badges and the rail's project headers show: with several projects
 *  open, or always when you asked for it. */
export const badgesShown = () => alwaysBadges || CHECKOUTS.length > 1;
export const badgesAlways = () => alwaysBadges;
export function onBadgesChange(/** @type {() => void} */ fn) { badgeListeners.push(fn); }
export function setBadgesAlways(/** @type {boolean} */ on) {
  alwaysBadges = on;
  try {
    if (on) localStorage.setItem(BADGES_KEY, '1');
    else localStorage.removeItem(BADGES_KEY);
  } catch (e) { /* kept for this page only */ }
  for (const fn of badgeListeners) fn();
}

/** A string's 32-bit FNV-1a hash: a badge's seed, the same on every launch. */
function hashOf(/** @type {string} */ text) {
  let h = 2166136261;
  for (const ch of text) {
    h ^= /** @type {number} */ (ch.codePointAt(0));
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

/** Numbers in [0, 1) from a seed, mulberry32: a badge draws its whole shape
 *  from one of these, so the same path always draws the same badge. */
function seeded(/** @type {string} */ seed) {
  let a = hashOf(seed);
  return () => {
    a = (a + 0x6D2B79F5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** `hsl()` as `[r, g, b]` in 0..255. */
function hslRgb(/** @type {number} */ h, /** @type {number} */ s, /** @type {number} */ l) {
  const a = (s / 100) * Math.min(l / 100, 1 - l / 100);
  const f = (/** @type {number} */ n) => {
    const k = (n + h / 30) % 12;
    return (l / 100 - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))) * 255;
  };
  return [f(0), f(8), f(4)];
}

/** White's contrast against a colour, WCAG's formula. */
function whiteContrast(/** @type {number[]} */ rgb) {
  const [r, g, b] = rgb.map((x) => {
    const c = x / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 1.05 / (0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05);
}

/** The hue of a `#rrggbb`, for a badge whose colour you picked. */
function hueOf(/** @type {string} */ hex) {
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
  const max = Math.max(r, g, b), d = max - Math.min(r, g, b);
  if (!d) return 0;
  const h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return Math.round(h * 60 + 360) % 360;
}

/** The hue you gave a checkout, a colour of your own or a band you picked, or
 *  `null` for one drawn from its name. */
function pickedHue(/** @type {Target} */ c) {
  if (c.colour) return hueOf(c.colour);
  if (!c.band) return null;
  const band = getComputedStyle(document.documentElement).getPropertyValue(`--co-${c.band}`).trim();
  return /^#[0-9a-f]{6}$/i.test(band) ? hueOf(band) : null;
}

/** How far apart two drawn hues have to be to read as two projects. */
const HUE_CLEARANCE = 60;

/** Each open checkout's badge hue, by path.
 *
 *  **Drawn from the name, then moved out of the way.** A hash alone gave scienta's
 *  picked orange and orchestrator's hashed one 7 degrees apart, and two badges a
 *  glance cannot tell apart are no badges. So a drawn hue steps round the wheel,
 *  30 degrees at a time, until it clears every picked hue and every drawn hue
 *  before it in the rail's order. A picked hue never moves: that one is yours.
 *  The same name keeps its hue unless it would clash with another open project.
 */
function badgeHues() {
  /** @type {Map<string, number>} */
  const hues = new Map();
  const picked = CHECKOUTS.map(pickedHue).filter((h) => h !== null);
  const apart = (/** @type {number} */ a, /** @type {number} */ b) => Math.min(Math.abs(a - b), 360 - Math.abs(a - b));
  for (const c of CHECKOUTS) {
    const own = pickedHue(c);
    if (own !== null) {
      hues.set(c.path, own);
      continue;
    }
    const taken = [...picked, ...hues.values()];
    const gap = (/** @type {number} */ h) => Math.min(360, ...taken.map((t) => apart(h, t)));
    const start = Math.floor(seeded(c.name)() * 360);
    let best = start;
    for (let i = 0; i < 12; i++) {
      const h = (start + i * 30) % 360;
      if (gap(h) >= HUE_CLEARANCE) {
        best = h;
        break;
      }
      if (gap(h) > gap(best)) best = h;
    }
    hues.set(c.path, best);
  }
  return hues;
}

/** One checkout's badge hue; see [`badgeHues`]. */
function badgeHue(/** @type {Target} */ c) {
  return badgeHues().get(c.path) ?? pickedHue(c) ?? Math.floor(seeded(c.name)() * 360);
}

/** Everything a checkout's badge draws from, for a pane's paint signature: the
 *  hue moves when another project opens, so the row alone does not say. */
export function badgeKey(/** @type {Target} */ c) {
  return [c.name, c.icon, c.image, c.repo, badgeHue(c)];
}

/** A gradient badge's two stops, its angle and where its light sits.
 *
 *  **Each stop is darkened until white clears 4.5 on it**, WCAG's bar for small
 *  text, because the initial is white and one letter colour cannot read on two
 *  hues of any lightness: a yellow stop goes olive rather than leave the letter
 *  unreadable. Exported for the e2e flow, which checks that over every hue.
 *
 *  @param {string} seed the project's name
 *  @param {number} hue
 */
export function gradientStops(seed, hue) {
  const next = seeded(seed);
  const turn = (35 + next() * 80) * (next() < 0.5 ? -1 : 1);
  const h2 = Math.round(hue + turn + 360) % 360;
  const h1 = hue;
  const stop = (/** @type {number} */ h, /** @type {number} */ s, /** @type {number} */ l) => {
    while (l > 0 && whiteContrast(hslRgb(h, s, l)) < 4.5) l -= 1;
    return { h, s, l };
  };
  return {
    from: stop(h1, 68, 56),
    to: stop(h2, 62, 42),
    angle: Math.floor(next() * 360),
    light: [0.15 + next() * 0.65, 0.15 + next() * 0.4],
  };
}

const SVG_NS = 'http://www.w3.org/2000/svg';
/** An SVG element with its attributes, node by node like the rest of the SPA. */
function svgNode(/** @type {string} */ tag, /** @type {Record<string, string | number>} */ attrs = {}, /** @type {Element[]} */ kids = []) {
  const n = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, String(v));
  n.append(...kids);
  return n;
}
const css = (/** @type {{ h: number, s: number, l: number }} */ c) => `hsl(${c.h} ${c.s}% ${c.l}%)`;
/** Gradient ids have to be unique across the document, and badges are rebuilt. */
let svgIds = 0;

/** Two hues, a soft light and the initial. Auto's fallback as well as a style. */
function gradientBadge(/** @type {Target} */ c) {
  const { from, to, angle, light } = gradientStops(c.name, badgeHue(c));
  const id = `cob${svgIds++}`;
  const initial = (c.name.replace(/^[^\p{L}\p{N}]+/u, '')[0] ?? '?').toUpperCase();
  return svgNode('svg', { viewBox: '0 0 24 24' }, [
    svgNode('defs', {}, [
      svgNode('linearGradient', { id: `${id}a`, gradientTransform: `rotate(${angle} .5 .5)` }, [
        svgNode('stop', { offset: 0, 'stop-color': css(from) }),
        svgNode('stop', { offset: 1, 'stop-color': css(to) }),
      ]),
      svgNode('radialGradient', { id: `${id}b`, cx: light[0], cy: light[1], r: 0.7 }, [
        svgNode('stop', { offset: 0, 'stop-color': '#fff', 'stop-opacity': 0.22 }),
        svgNode('stop', { offset: 1, 'stop-color': '#fff', 'stop-opacity': 0 }),
      ]),
    ]),
    svgNode('rect', { width: 24, height: 24, rx: 6.5, fill: `url(#${id}a)` }),
    svgNode('rect', { width: 24, height: 24, rx: 6.5, fill: `url(#${id}b)` }),
    Object.assign(svgNode('text', { x: 12, y: 16.6, 'text-anchor': 'middle', fill: '#fff' }), { textContent: initial }),
  ]);
}

/** A mirrored 5x5 grid in one hue, no letters: the pattern is the name. */
function identiconBadge(/** @type {Target} */ c) {
  const next = seeded(c.name);
  const hue = badgeHue(c);
  /** @type {Element[]} */
  const cells = [];
  for (let y = 0; y < 5; y++) {
    for (let x = 0; x < 3; x++) {
      if (next() <= 0.5) continue;
      for (const col of x === 2 ? [2] : [x, 4 - x]) {
        cells.push(svgNode('rect', { x: 2 + col * 4, y: 2 + y * 4, width: 4, height: 4 }));
      }
    }
  }
  return svgNode('svg', { viewBox: '0 0 24 24' }, [
    svgNode('rect', { width: 24, height: 24, rx: 5, fill: `hsl(${hue} 30% 16%)` }),
    svgNode('g', { fill: `hsl(${hue} 60% 66%)` }, cells),
  ]);
}

/** The GitHub owner's avatar for a checkout's repository, or `null` without one.
 *  GitHub has no icon per repository; the owner's avatar is what it shows.
 *
 *  **The profile route, not the avatar host by login.** `avatars.githubusercontent.com/<login>`
 *  answers an organisation with a placeholder octocat; `github.com/<login>.png`
 *  redirects to the real avatar for users and organisations alike. */
export function ownerAvatar(/** @type {Target} */ c) {
  const owner = c.repo?.split('/')[0] ?? '';
  return /^[A-Za-z0-9-]+$/.test(owner) ? `https://github.com/${owner}.png?size=64` : null;
}

/** A checkout's badge: an image of its own, or one drawn from its name.
 *
 *  **Auto is a chain**: the image the host found or was given, then the GitHub
 *  owner's avatar, then the gradient. Each image that fails to load, offline or
 *  gone, hands over to the next rather than leaving a hole. A style you picked
 *  wins over all of it, and the avatar style is that chain without the image. The colour you picked sets the hue; with none, the name
 *  does ([`badgeHues`]).
 *
 *  @param {Target} c
 */
export function checkoutBadge(c) {
  const node = el('span', 'co-badge');
  node.title = c.name;
  const chain = c.icon === 'avatar' ? [ownerAvatar(c)] : c.icon ? [] : [c.image, ownerAvatar(c)];
  const images = chain.filter((src) => src !== null);
  if (images.length) {
    const img = node.appendChild(el('img'));
    img.alt = '';
    img.src = /** @type {string} */ (images.shift());
    img.onerror = () => {
      const next = images.shift();
      if (next) img.src = next;
      else node.replaceChildren(gradientBadge(c));
    };
    return node;
  }
  node.appendChild(c.icon === 'identicon' ? identiconBadge(c) : gradientBadge(c));
  return node;
}

