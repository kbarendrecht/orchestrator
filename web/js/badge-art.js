// How a project's badge is drawn from its name and the colour you gave it.
//
// Nothing is imported, for the reason `row.js` gives: the phone draws the same badge.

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

/** What a hue is drawn from. `colour` is your own `#rrggbb`, `band` one of the page's.
 *  @typedef {{ path: string, name: string, colour?: string | null, band?: number | null }} Project */
/** A band's colour, off the page's own stylesheet.
 *  @typedef {(band: number) => string} BandColour */

/** The hue you gave a project, a colour of your own or a band you picked, or `null` for
 *  one drawn from its name. */
function pickedHue(/** @type {Project} */ c, /** @type {BandColour} */ colourOf) {
  if (c.colour) return hueOf(c.colour);
  if (!c.band) return null;
  const band = colourOf(c.band);
  return /^#[0-9a-f]{6}$/i.test(band) ? hueOf(band) : null;
}

/** The hue of a project that is not among the open ones. */
export const drawnHue = (/** @type {Project} */ c, /** @type {BandColour} */ colourOf) =>
  pickedHue(c, colourOf) ?? Math.floor(seeded(c.name)() * 360);

/** How far apart two drawn hues have to be to read as two projects. */
const HUE_CLEARANCE = 60;

/** Each open checkout's badge hue, by path.
 *
 *  **Drawn from the name, then moved out of the way.** A hash alone gave one project's
 *  picked orange and another's hashed one 7 degrees apart, and two badges a
 *  glance cannot tell apart are no badges. So a drawn hue steps round the wheel,
 *  30 degrees at a time, until it clears every picked hue and every drawn hue
 *  before it in the rail's order. A picked hue never moves: that one is yours.
 *  The same name keeps its hue unless it would clash with another open project.
 */
export function badgeHues(/** @type {Project[]} */ projects, /** @type {BandColour} */ colourOf) {
  /** @type {Map<string, number>} */
  const hues = new Map();
  const picked = projects.map((c) => pickedHue(c, colourOf)).filter((h) => h !== null);
  const apart = (/** @type {number} */ a, /** @type {number} */ b) => Math.min(Math.abs(a - b), 360 - Math.abs(a - b));
  for (const c of projects) {
    const own = pickedHue(c, colourOf);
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
export function gradientBadge(/** @type {string} */ name, /** @type {number} */ hue) {
  const { from, to, angle, light } = gradientStops(name, hue);
  const id = `cob${svgIds++}`;
  const initial = (name.replace(/^[^\p{L}\p{N}]+/u, '')[0] ?? '?').toUpperCase();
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
export function identiconBadge(/** @type {string} */ name, /** @type {number} */ hue) {
  const next = seeded(name);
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

