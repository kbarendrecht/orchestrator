// The Preview tab: a page the agent put up, which you point at and comment on.
//
// **The page runs in a sandboxed frame and talks only by `postMessage`.** It is
// served by `preview.rs` with one script added (`web/frame/annotate.js`), in an
// opaque origin that cannot read this page or its token. That script reports what
// you clicked or selected — a selector, a label, the words, where it is on screen —
// and this side decides everything else. **A message counts only when it comes from
// this pane's own frame** (`event.source`): any other window can post here, and
// none of them may open a comment box or put words in your queue.
//
// **Comments are queue items**, source `preview`, staged beside the refinement's answers
// and sent by the same Send. The agent reads them from `orch wait` as
// `preview · <selector>` with the label and the words. Nothing is kept here: the
// queue is the truth, read again after each change.
//
// **A new open reloads the frame.** The agent edits its page and runs `orch preview
// open` again; the snapshot's `opened` count moves, and the frame is pointed at the
// page anew. `data-orch-rev` on what it changed is what "Show" flashes.
//
// A pane over the terminal, inside `#termwrap`, for the reason `refine.js` gives.

import { $, MOD_LABEL, activeCheckout, callOn, checkoutOf, currentSession, el, getOn, reason, snap, toast } from './core.js';
import { startBar, startQuestion, topicIn } from './startbox.js';

/** @typedef {import('../snapshot').QueueItem} QueueItem */
/** @typedef {import('../snapshot').SessionView} SessionView */

/** The queue source the daemon carries a comment under. */
const COMMENT = 'preview';

const state = {
  /** The session whose Preview pane is up, or null. */
  open: /** @type {string | null} */ (null),
  /** The `opened` count the frame was last pointed at; a new one reloads it. */
  loaded: -1,
  frame: /** @type {HTMLIFrameElement | null} */ (null),
  /** Pointing at the page, or using it as a page. */
  comment: true,
  /** The element or words a comment is being written about. */
  pop: /** @type {{ selector: string, label: string, quote: string | null, rect: { x: number, y: number, w: number, h: number } } | null} */ (null),
  items: /** @type {QueueItem[]} */ ([]),
  /** How many elements each `data-orch-rev` round marks, as the page reported. */
  revs: /** @type {Record<string, number>} */ ({}),
  busy: false,
  drawn: '',
  /** What the snapshot last said about the queue; a change reads it again. */
  queueSig: '',
};

/** Called when the pane closes, so the tabs repaint. Set by `refine.js`. */
let onClose = () => {};
export function closed(/** @type {() => void} */ fn) { onClose = fn; }

const endpoint = (/** @type {string} */ id) => checkoutOf(id) ?? activeCheckout();

export const isOpen = () => state.open !== null && state.open === currentSession()?.id;

const comments = () => state.items.filter((i) => i.source === COMMENT);
const staged = () => state.items.filter((i) => i.state === 'staged');

/** What the agent reads: what it is about, the words if any, then the comment. */
function itemText(/** @type {string} */ label, /** @type {string | null} */ quote, /** @type {string} */ words) {
  return [`on ${label}`, quote ? `“${quote}”` : null, words].filter(Boolean).join('\n');
}

/** The label a comment was written on, read back from its first line. */
const labelOf = (/** @type {QueueItem} */ i) => i.text.split('\n')[0].replace(/^on /, '');
const wordsOf = (/** @type {QueueItem} */ i) => i.text.split('\n').slice(1).join('\n');

function post(/** @type {Record<string, unknown>} */ msg) {
  state.frame?.contentWindow?.postMessage({ orch: true, ...msg }, '*');
}

function sendPins() {
  post({ type: 'pins', pins: comments().map((i, n) => ({ n: n + 1, selector: i.ref })) });
}

async function refresh(/** @type {string} */ id) {
  try {
    const r = await getOn(endpoint(id), `/api/session/${id}/queue`);
    if (state.open !== id) return;
    state.items = r.items ?? [];
    sendPins();
    paint();
  } catch (e) {
    toast(`preview: ${reason(e)}`, true);
  }
}

async function change(/** @type {string} */ path, /** @type {any} */ body) {
  const id = state.open;
  if (!id || state.busy) return;
  state.busy = true;
  try {
    await callOn(endpoint(id), `/api/session/${id}${path}`, body);
  } catch (e) {
    toast(`preview: ${reason(e)}`, true);
  } finally {
    state.busy = false;
  }
  await refresh(id);
}

/** Point the frame at the session's page, on a grant that adds the comment script. */
async function load(/** @type {SessionView} */ s) {
  const page = s.preview;
  if (!page) return;
  state.loaded = page.opened;
  try {
    const { token } = await callOn(endpoint(s.id), '/api/preview', {
      workspace: s.workspace,
      path: page.path,
      annotate: true,
    });
    if (state.open !== s.id || !state.frame) return;
    state.revs = {};
    state.frame.src = `${endpoint(s.id).base}/preview/${token}/${page.path.split('/').map(encodeURIComponent).join('/')}`;
  } catch (e) {
    toast(`preview: ${reason(e)}`, true);
  }
}

/* The one way in from the page. `event.source` is the whole check: the frame is an
   opaque origin, so `origin` is `null` for it and for every other sandboxed page
   alike, and only the window object says which frame spoke. */
window.addEventListener('message', (e) => {
  if (!state.frame || e.source !== state.frame.contentWindow) return;
  const m = e.data;
  if (!m || m.orch !== true || typeof m.type !== 'string') return;
  if (m.type === 'ready') {
    state.revs = m.revs && typeof m.revs === 'object' ? m.revs : {};
    post({ type: 'mode', comment: state.comment });
    sendPins();
    paint();
  } else if (m.type === 'target' && state.comment && typeof m.selector === 'string') {
    const r = m.rect ?? {};
    state.pop = {
      selector: m.selector.slice(0, 500),
      label: String(m.label ?? 'element').slice(0, 120),
      quote: typeof m.quote === 'string' ? m.quote.slice(0, 300) : null,
      rect: { x: Number(r.x) || 0, y: Number(r.y) || 0, w: Number(r.w) || 0, h: Number(r.h) || 0 },
    };
    paint();
    /** @type {HTMLTextAreaElement | null} */ ($('previewpane').querySelector('.pv-pop textarea'))?.focus();
  }
});

/** Close the comment box. Its textarea gives the focus back first: `paint` holds
 *  still while a textarea in the pane has focus, so a box closed with the focus
 *  still in it would never be repainted away. */
function closePop() {
  const at = document.activeElement;
  if (at instanceof HTMLElement && $('previewpane').contains(at)) at.blur();
  state.pop = null;
}

async function addComment(/** @type {string} */ words) {
  const pop = state.pop;
  if (!pop || !words.trim()) return;
  closePop();
  await change('/queue/item', { source: COMMENT, ref: pop.selector, text: itemText(pop.label, pop.quote, words.trim()) });
}

function setMode(/** @type {boolean} */ on) {
  state.comment = on;
  closePop();
  post({ type: 'mode', comment: on });
  paint();
}

export function open(/** @type {string} */ id) {
  state.open = id;
  state.loaded = -1;
  state.pop = null;
  state.drawn = '';
  state.queueSig = '';
  state.frame = null;
  $('previewpane').replaceChildren();
  paint();
  const s = currentSession();
  if (s) void load(s);
  void refresh(id);
  const pane = $('previewpane');
  (topicIn(pane) ?? pane).focus({ preventScroll: true });
}

export function close() {
  if (state.open === null) return;
  state.open = null;
  state.pop = null;
  paint();
  onClose();
}

/** Called with every snapshot: reload on a new open, and drop the pane for another
 *  session or once the feature is off. */
export function render() {
  const s = currentSession();
  if (state.open !== null && (!s || s.id !== state.open || snap.refine_preview !== true)) {
    state.open = null;
    state.pop = null;
  }
  if (isOpen() && s?.preview && s.preview.opened !== state.loaded) void load(s);
  if (isOpen() && s) {
    const sig = JSON.stringify(s.queue);
    if (sig !== state.queueSig && !state.busy) {
      state.queueSig = sig;
      void refresh(s.id);
    }
  }
  paint();
}

/** The latest round the page marks, and how many elements it changed. */
function latestRev() {
  const rounds = Object.keys(state.revs).map(Number).filter((n) => n > 0);
  if (!rounds.length) return null;
  const rev = Math.max(...rounds);
  return { rev, count: state.revs[rev] ?? 0 };
}

/** No page yet: ask what to show. Once it is started the pane hands over to the
 *  agent, whose terminal is where the capture happens. */
function paintStart(/** @type {HTMLElement} */ pane, /** @type {SessionView} */ s) {
  if (topicIn(pane)) return;
  // A page shown after this gets a new frame, whatever its count says.
  state.frame = null;
  state.loaded = -1;
  state.pop = null;
  pane.dataset.form = '';
  const scroll = el('div', 'rf-thread');
  scroll.appendChild(el('div', 'rf-col')).appendChild(startQuestion('preview'));
  pane.replaceChildren(scroll, startBar(s, 'preview', { started: () => { if (state.open === s.id) close(); } }));
}

function paint() {
  const pane = $('previewpane');
  const s = currentSession();
  const up = isOpen() && !!s;
  pane.hidden = !up;
  if (!up || !s) {
    state.frame = null;
    return;
  }
  if (!s.preview) {
    paintStart(pane, s);
    return;
  }
  // A comment being written keeps its box through a snapshot.
  if (pane.contains(document.activeElement) && document.activeElement?.tagName === 'TEXTAREA') return;
  const sig = JSON.stringify([s.id, s.preview.path, state.items, state.comment, state.pop, state.revs, state.busy]);
  if (sig === state.drawn && state.frame) return;
  state.drawn = sig;

  /* **The skeleton is built once, and the frame's container is never touched
     again.** An iframe that leaves the document is unloaded, so moving it — even
     out and straight back in — reloads the page and loses its scroll position.
     Each repaint replaces what is *around* the frame: the head, the comment box,
     the list and the footer. */
  if (!state.frame || !pane.contains(state.frame)) {
    const inTopic = !!document.activeElement && document.activeElement === topicIn(pane);
    const f = /** @type {HTMLIFrameElement} */ (el('iframe', 'pv-frame'));
    f.setAttribute('sandbox', 'allow-scripts');
    f.setAttribute('referrerpolicy', 'no-referrer');
    state.frame = f;
    const bodyEl = el('div', 'pv-body');
    const wrapEl = bodyEl.appendChild(el('div', 'pv-wrap'));
    wrapEl.appendChild(f);
    wrapEl.appendChild(el('div', 'pv-popslot'));
    bodyEl.appendChild(el('aside', 'pv-side'));
    pane.replaceChildren(el('div', 'pv-head'), bodyEl, el('div', 'rf-foot'));
    if (inTopic) pane.focus({ preventScroll: true });
  }
  const frame = state.frame;
  frame.title = s.preview.path;

  pane.dataset.form = '';
  const head = /** @type {HTMLElement} */ (pane.querySelector('.pv-head'));
  head.replaceChildren();
  head.appendChild(el('span', 'pv-path', s.preview.path));
  const rev = latestRev();
  if (rev) {
    const legend = head.appendChild(el('span', 'pv-rev'));
    legend.appendChild(el('span', 'pv-sw'));
    legend.appendChild(document.createTextNode(`rev ${rev.rev} · ${rev.count} change${rev.count === 1 ? '' : 's'} · `));
    const show = legend.appendChild(el('button', 'pv-show', 'Show'));
    show.type = 'button';
    show.onclick = () => post({ type: 'flash', rev: rev.rev });
  }
  head.appendChild(el('span', 'rf-sp'));
  head.appendChild(el('span', 'pv-hint', state.comment ? 'click an element or select text' : 'the page works as a page'));
  const modes = head.appendChild(el('span', 'fnmode'));
  for (const [on, label] of /** @type {const} */ ([[true, 'Comment'], [false, 'Use']])) {
    const b = modes.appendChild(el('button', '', label));
    b.type = 'button';
    b.setAttribute('aria-pressed', String(state.comment === on));
    b.title = `${label} · C`;
    b.onclick = () => setMode(on);
  }

  const slot = /** @type {HTMLElement} */ (pane.querySelector('.pv-popslot'));
  slot.replaceChildren();
  if (state.pop) {
    const pop = state.pop;
    const box = slot.appendChild(el('div', 'pv-pop'));
    // Its own form, so `MOD Enter` in the box adds the comment rather than sending.
    box.dataset.form = '';
    box.style.left = `${Math.max(8, pop.rect.x)}px`;
    box.style.top = `${Math.max(8, pop.rect.y + pop.rect.h + 8)}px`;
    box.appendChild(el('span', 'pv-target', pop.quote ? `“${pop.quote}”` : pop.label));
    const area = /** @type {HTMLTextAreaElement} */ (box.appendChild(el('textarea', 'rf-note')));
    area.placeholder = 'What should change here?';
    area.setAttribute('aria-label', `Comment on ${pop.label}`);
    const row = box.appendChild(el('div', 'pv-row'));
    const add = /** @type {HTMLButtonElement} */ (row.appendChild(el('button', 'head-btn', 'Add to queue')));
    add.type = 'button';
    add.dataset.submit = '';
    add.onclick = () => { void addComment(area.value); };
    row.appendChild(el('span', 'rf-keys', `${MOD_LABEL} ↩ add · Esc cancel`));
  }
  const side = /** @type {HTMLElement} */ (pane.querySelector('.pv-side'));
  side.replaceChildren();
  const sideHead = side.appendChild(el('div', 'rf-round'));
  sideHead.appendChild(el('span', 'eyebrow', 'Comments'));
  const mine = comments();
  sideHead.appendChild(el('span', 'ws-count', mine.filter((i) => i.state === 'staged').length ? `${mine.filter((i) => i.state === 'staged').length} in the queue` : ''));
  if (!mine.length) {
    side.appendChild(el('div', 'pv-empty', 'No comments yet. In Comment mode, click any part of the page, or select some text.'));
  }
  mine.forEach((i, n) => {
    const row = side.appendChild(el('div', 'pv-cmt'));
    row.appendChild(el('span', 'pv-pin', String(n + 1)));
    row.appendChild(el('span', 'pv-label', labelOf(i)));
    if (i.state === 'staged') {
      const x = /** @type {HTMLButtonElement} */ (row.appendChild(el('button', 'pv-x', '×')));
      x.type = 'button';
      x.title = 'Take it out of the queue';
      x.onclick = () => { void change(`/queue/item/${i.id}/remove`, {}); };
    } else {
      row.appendChild(el('span', 'pv-sent', 'sent'));
    }
    row.appendChild(el('div', 'pv-words', wordsOf(i)));
  });

  const foot = /** @type {HTMLElement} */ (pane.querySelector('.rf-foot'));
  foot.replaceChildren();
  const n = staged().length;
  const answers = staged().filter((i) => i.source !== COMMENT).length;
  foot.appendChild(el('span', 'rf-count', `${n - answers} comment${n - answers === 1 ? '' : 's'} · ${answers} refine answer${answers === 1 ? '' : 's'} in the queue`));
  foot.appendChild(el('span', 'rf-sp'));
  const go = /** @type {HTMLButtonElement} */ (foot.appendChild(el('button', 'oqsend', n ? `Send ${n}` : 'Send')));
  go.type = 'button';
  go.dataset.submit = '';
  go.disabled = !n || state.busy;
  go.onclick = () => { void change('/queue/send', {}).then(() => toast('sent to the agent')); };
}

/** The pane's own keys, asked by `keymap` while it is open. */
export function key(/** @type {KeyboardEvent} */ e) {
  if (!isOpen()) return false;
  const typing = !!/** @type {HTMLElement} */ (e.target).closest?.('textarea, input');
  if (e.key === 'Escape') {
    // An empty topic box has nothing to keep, so one Esc is enough to leave.
    const topic = topicIn($('previewpane'));
    if (state.pop) { closePop(); paint(); } else if (typing && !(e.target === topic && !topic?.value)) /** @type {HTMLElement} */ (e.target).blur();
    else close();
    return true;
  }
  if (typing || e.ctrlKey || e.altKey || e.metaKey) return false;
  if (e.key === 'c' && state.frame) { setMode(!state.comment); return true; }
  return false;
}
