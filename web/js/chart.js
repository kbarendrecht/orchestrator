// The chart on a refinement's question, drawn from the agent's numbers.
//
// **The agent sends numbers and never a drawing of them.** A bar placed by hand can
// be the wrong length and still look right, so every length here is worked out from
// the value beside it. Both kinds start at zero for the same reason: a cut axis
// makes a small difference look like a large one. The daemon has checked the
// numbers and that a source is named (`crate::refine`).

import { el } from './core.js';

/** @typedef {import('../snapshot').RefineChart} RefineChart */
/** @typedef {import('../snapshot').RefineQuestion} RefineQuestion */

const said = new Intl.NumberFormat('en', { maximumSignificantDigits: 4 });
const withUnit = (/** @type {number} */ n, /** @type {string} */ unit) => unit ? `${said.format(n)} ${unit}` : said.format(n);

/** The chart, with its source under it. Without answers no bar is one's. */
export function chartEl(/** @type {Pick<RefineQuestion, 'options'>} */ q, /** @type {RefineChart} */ chart) {
  const box = el('figure', 'rf-chart');
  box.appendChild(chart.bars.length ? bars(q, chart) : lines(chart));
  box.appendChild(el('figcaption', 'rf-source', chart.source));
  return box;
}

/** One row per bar. A bar named after an answer is that answer's, and lights up
 *  while it is marked (`data-answer`). */
function bars(/** @type {Pick<RefineQuestion, 'options'>} */ q, /** @type {RefineChart} */ chart) {
  const rows = el('div', 'rf-bars');
  const most = Math.max(...chart.bars.map((b) => b.value));
  for (const { label, value } of chart.bars) {
    const row = rows.appendChild(el('div', 'rf-barline'));
    const answer = q.options.findIndex((o) => o.label === label);
    if (answer >= 0) row.dataset.answer = String(answer);
    row.appendChild(el('span', 'rf-barname', label));
    const fill = row.appendChild(el('span', 'rf-track')).appendChild(el('span', 'rf-fill'));
    fill.style.width = `${most > 0 ? (value / most) * 100 : 0}%`;
    row.appendChild(el('span', 'rf-barvalue', withUnit(value, chart.unit)));
  }
  return rows;
}

/** A colour per line, as many as the daemon lets a chart have. */
const LINE = ['n0', 'n1', 'n2', 'n3'];

const W = 640;
const H = 220;
const EDGE = { top: 12, right: 110, bottom: 26, left: 64 };

/** An SVG element with its attributes set. */
function svg(/** @type {string} */ tag, /** @type {Record<string, string | number>} */ attrs, text = '') {
  const node = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, String(v));
  if (text) node.textContent = text;
  return node;
}

/** A round step that puts about four ticks on `span`. */
function stepFor(/** @type {number} */ span) {
  const rough = span / 4;
  const ten = 10 ** Math.floor(Math.log10(rough));
  return ([1, 2, 5, 10].find((n) => n * ten >= rough) ?? 10) * ten;
}

function lines(/** @type {RefineChart} */ chart) {
  const points = chart.lines.flatMap((l) => l.points);
  const xs = points.map((p) => p[0]);
  const ys = points.map((p) => p[1]);
  const [x0, x1] = [Math.min(...xs), Math.max(...xs)];
  const low = Math.min(0, ...ys);
  const step = stepFor(Math.max(0, ...ys) - low || 1);
  const first = Math.floor(low / step);
  const last = Math.max(first + 1, Math.ceil(Math.max(0, ...ys) / step));
  const [y0, y1] = [first * step, last * step];
  const x = (/** @type {number} */ v) => EDGE.left + ((v - x0) / (x1 - x0)) * (W - EDGE.left - EDGE.right);
  const y = (/** @type {number} */ v) => H - EDGE.bottom - ((v - y0) / (y1 - y0)) * (H - EDGE.top - EDGE.bottom);

  const out = svg('svg', { viewBox: `0 0 ${W} ${H}`, class: 'rf-lines', role: 'img', 'aria-label': chart.lines.map((l) => l.label).join(', ') });
  for (let i = first; i <= last; i++) {
    const at = y(i * step);
    out.appendChild(svg('line', { x1: EDGE.left, x2: W - EDGE.right, y1: at, y2: at, class: 'rf-grid' }));
    out.appendChild(svg('text', { x: EDGE.left - 8, y: at + 4, 'text-anchor': 'end' }, i === last ? withUnit(i * step, chart.unit) : said.format(i * step)));
  }
  out.appendChild(svg('text', { x: x(x0), y: H - 6 }, said.format(x0)));
  out.appendChild(svg('text', { x: x(x1), y: H - 6, 'text-anchor': 'end' }, withUnit(x1, chart.x_unit)));

  // Each line is named at its end, where the eye already is, so there is no legend.
  // Names that would overlap are pushed apart, from the top down.
  const names = chart.lines.map((l, i) => ({ i, label: l.label, at: y((l.points.at(-1) ?? [0, 0])[1]) + 4 })).sort((a, b) => a.at - b.at);
  names.forEach((n, i) => { if (i) n.at = Math.max(n.at, (names[i - 1]?.at ?? 0) + 15); });
  chart.lines.forEach((l, i) => {
    out.appendChild(svg('polyline', { points: l.points.map((p) => `${x(p[0])},${y(p[1])}`).join(' '), class: `rf-line ${LINE[i]}` }));
  });
  for (const n of names) out.appendChild(svg('text', { x: W - EDGE.right + 8, y: n.at, class: `rf-linename ${LINE[n.i]}` }, n.label));
  return out;
}
