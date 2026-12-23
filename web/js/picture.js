// The picture on a refinement's question: the page behind each answer, in one spot,
// showing the answer that is marked.
//
// **Every answer's page is loaded at once and only one is shown**, so moving
// between answers changes the picture without a load in between. The pages are the
// agent's, served and sandboxed as the Preview tab's are (`annotate.js` says how),
// and here they are only looked at: no pointing, and no clicks, which would take
// the keyboard out of the pane.
//
// **The element must never leave the document while its question is asked.** An
// iframe that is moved reloads, so `refine.js` repaints *around* it (`keepIn`).
//
// A page is laid out as wide as a screen and scaled to the card. With `focus`, a
// selector, the card zooms in on that element instead: a whole screen in a card is
// too small to judge a tab or a button by.
//
// A page whose body carries `data-orch-figure` is a diagram drawn for the card: laid
// out as wide as one and as tall as it is, in the app's own colours, which it is
// handed because its origin cannot read them.

import { activeCheckout, callOn, checkoutOf, el, reason } from './core.js';

/** @typedef {import('../snapshot').RefineQuestion} RefineQuestion */
/** @typedef {import('../snapshot').SessionView} SessionView */
/** @typedef {{ x: number, y: number, w: number, h: number }} Rect */

/** The screen a page is laid out on: `orch preview capture`'s own width. */
const SCREEN = { x: 0, y: 0, w: 1280, h: 800 };
/** The width a diagram is drawn at, and the colours it is handed. */
const FIGURE = 640;
const COLOURS = ['--bg', '--surface', '--line', '--text', '--dim', '--work', '--ok', '--bad', '--sans'];
/** The most of the pane's height a picture takes, so the question stays in view. */
const TALLEST = 0.45;
/** Room left around a focused element, and how far it may be blown up. */
const MARGIN = 32;
const MOST_ZOOM = 1.6;

/** @type {{ key: string, box: HTMLElement, pages: Map<string, { frame: HTMLIFrameElement, screen: Rect, view: Rect }>, focus: string | null, shown: string | null, q: RefineQuestion } | null} */
let now = null;

/** The page an answer shows: its own, else the question's. */
const pageOf = (/** @type {RefineQuestion} */ q, /** @type {number} */ i) => q.options[i]?.show ?? q.show;

/** The picture for a question, or null when it has none. The same element for as
 *  long as the question is the one asked. */
export function pictureFor(/** @type {SessionView} */ s, /** @type {RefineQuestion} */ q) {
  const paths = [...new Set(q.options.map((_, i) => pageOf(q, i)).filter((p) => p != null))];
  if (!paths.length) return null;
  const key = JSON.stringify([s.id, q.id, q.round, paths, q.focus]);
  if (now?.key === key && now.box.isConnected) return now.box;
  const box = el('div', 'rf-pic');
  now = { key, box, pages: new Map(), focus: q.focus ?? null, shown: null, q };
  for (const path of paths) {
    const frame = /** @type {HTMLIFrameElement} */ (el('iframe', 'rf-page'));
    frame.setAttribute('sandbox', 'allow-scripts');
    frame.setAttribute('referrerpolicy', 'no-referrer');
    frame.tabIndex = -1;
    frame.title = path;
    now.pages.set(path, { frame, screen: SCREEN, view: SCREEN });
    box.appendChild(frame);
    void load(s, path, frame, box);
  }
  resized.disconnect();
  resized.observe(box);
  return box;
}

async function load(/** @type {SessionView} */ s, /** @type {string} */ path, /** @type {HTMLIFrameElement} */ frame, /** @type {HTMLElement} */ box) {
  const at = checkoutOf(s.id) ?? activeCheckout();
  try {
    const { token } = await callOn(at, '/api/preview', { workspace: s.workspace, path, annotate: true });
    frame.src = `${at.base}/preview/${token}/${path.split('/').map(encodeURIComponent).join('/')}`;
  } catch (e) {
    // In the card rather than a toast: the question is still there to answer.
    box.appendChild(el('div', 'rf-picerr', `no picture: ${reason(e)}`));
  }
}

/** Show one answer's page. */
export function showAnswer(/** @type {number} */ i) {
  if (!now) return;
  now.shown = pageOf(now.q, i) ?? null;
  fit();
}

/** Scale the page shown to the card, or the part of it that has the focus. */
function fit() {
  if (!now) return;
  const page = now.shown === null ? undefined : now.pages.get(now.shown);
  for (const p of now.pages.values()) p.frame.classList.toggle('on', p === page);
  const width = now.box.clientWidth;
  const pane = now.box.closest('.refinepane');
  if (!page || !width || !pane) return;
  const { screen } = page;
  const { y, h } = page.view;
  const zoom = Math.min(width / page.view.w, (pane.clientHeight * TALLEST) / h, MOST_ZOOM);
  // A part narrower than the card shows more of the page beside it, not an empty edge.
  const w = Math.min(screen.w, width / zoom);
  const x = Math.min(screen.w - w, Math.max(0, page.view.x - (w - page.view.w) / 2));
  now.box.style.height = `${Math.round(h * zoom)}px`;
  const { style } = page.frame;
  style.width = `${screen.w}px`;
  style.height = `${screen.h}px`;
  // Cut to the part shown, or a zoomed page would fill the card beside it.
  style.clipPath = `inset(${y}px ${screen.w - x - w}px ${screen.h - y - h}px ${x}px)`;
  style.transform = `translate(${(width - w * zoom) / 2 - x * zoom}px, ${-y * zoom}px) scale(${zoom})`;
}

const resized = new ResizeObserver(() => fit());
window.addEventListener('resize', () => fit());

/** The part of the screen around an element, kept on the screen. */
function around(/** @type {Rect} */ r) {
  const x = Math.max(0, r.x - MARGIN);
  const y = Math.max(0, r.y - MARGIN);
  const w = Math.min(SCREEN.w, r.x + r.w + MARGIN) - x;
  const h = Math.min(SCREEN.h, r.y + r.h + MARGIN) - y;
  return w > 0 && h > 0 ? { x, y, w, h } : SCREEN;
}

/* `event.source` is the whole check, for the reason `annotate.js` gives: the page
   may only say where its own element is. */
window.addEventListener('message', (e) => {
  const page = [...(now?.pages.values() ?? [])].find((p) => p.frame.contentWindow === e.source);
  const m = e.data;
  if (!now || !page || !m || m.orch !== true) return;
  if (m.type === 'ready' && m.figure === true) {
    const own = getComputedStyle(document.documentElement);
    const vars = Object.fromEntries(COLOURS.map((name) => [name, own.getPropertyValue(name).trim()]));
    page.frame.contentWindow?.postMessage({ orch: true, type: 'mode', comment: false }, '*');
    page.frame.contentWindow?.postMessage({ orch: true, type: 'theme', vars }, '*');
  } else if (m.type === 'size' && Number.isFinite(m.height) && m.height > 0) {
    page.screen = { x: 0, y: 0, w: FIGURE, h: Math.min(m.height, 2000) };
    page.view = page.screen;
    fit();
  } else if (m.type === 'ready') {
    page.frame.contentWindow?.postMessage({ orch: true, type: 'mode', comment: false }, '*');
    if (now.focus) page.frame.contentWindow?.postMessage({ orch: true, type: 'where', selector: now.focus }, '*');
  } else if (m.type === 'at' && m.rect) {
    const { x, y, w, h } = m.rect;
    if (![x, y, w, h].every(Number.isFinite)) return;
    page.view = around({ x, y, w, h });
    fit();
  }
});

/** Repaint the thread `was` as the one `slot` stands in, without moving the
 *  picture `slot` stands in for.
 *
 *  From the picture up to the thread, each level takes its new neighbours around
 *  the one element that has to stay where it is. */
export function keepIn(/** @type {HTMLElement} */ was, /** @type {HTMLElement} */ slot) {
  /** @type {HTMLElement} */
  let kept = /** @type {NonNullable<typeof now>} */ (now).box;
  let fresh = slot;
  while (kept !== was) {
    const into = /** @type {HTMLElement} */ (kept.parentElement);
    const from = /** @type {HTMLElement} */ (fresh.parentElement);
    const all = [...from.childNodes];
    const at = all.indexOf(fresh);
    for (const old of [...into.childNodes]) if (old !== kept) old.remove();
    kept.before(...all.slice(0, at));
    kept.after(...all.slice(at + 1));
    into.className = from.className;
    kept = into;
    fresh = from;
  }
}
