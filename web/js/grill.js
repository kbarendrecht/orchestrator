// The Grill tab: the agent's questions in rounds, answered as a batch.
//
// **The agent writes the board; you answer through the session's queue.** The
// board (`crate::grill`) says what was asked and what was decided; the queue
// (`crate::queue`) says what you staged and what is on its way. Picking an option
// stages a queue item, Send hands everything staged to the agent's `orch wait`,
// and the daemon settles each question as its answer is delivered. Nothing here
// keeps an answer of its own, so a reload or the phone sees the same staged set.
//
// **A pane over the terminal, inside `#termwrap`.** Hiding the terminal instead
// would give xterm no size, and a refit at zero columns resizes the agent's pty.
// The pane covers it and the terminal keeps its size underneath.
//
// **Bare keys are the pane's while it is open**, the keyboard contract's first
// line: Enter takes the recommendation, 1–6 pick, j/k move, n writes a note, Esc
// goes back to the agent. Send is the app's `MOD Enter` form binding, through
// `data-form` and `data-submit`, so it is no new chord.
//
// Behind `grill_preview` (`docs/grill-preview.md`): with it off the snapshot says
// so and none of this draws.

import * as Annotate from './annotate.js';
import * as PrTab from './prtab.js';
import { $, MOD_LABEL, activeCheckout, callOn, checkoutOf, currentSession, el, getOn, grillWaiting, promptBox, reason, snap, toast } from './core.js';

/** @typedef {import('../snapshot').GrillBoard} GrillBoard */
/** @typedef {import('../snapshot').GrillQuestion} GrillQuestion */
/** @typedef {import('../snapshot').QueueItem} QueueItem */
/** @typedef {import('../snapshot').QueueCounts} QueueCounts */
/** @typedef {import('../snapshot').SessionView} SessionView */

/** The queue sources the daemon reads (`grill::ANSWER`, `grill::NOTE`). */
const ANSWER = 'grill';
const NOTE = 'grill-note';

const state = {
  /** The session whose Grill pane is up, or null for the terminal. */
  open: /** @type {string | null} */ (null),
  board: /** @type {GrillBoard | null} */ (null),
  items: /** @type {QueueItem[]} */ ([]),
  counts: /** @type {QueueCounts | null} */ (null),
  /** The question on the card. */
  sel: /** @type {string | null} */ (null),
  /** What the snapshot said when the board was last fetched; a change refetches. */
  fetched: '',
  /** What the pane last drew; the same again draws nothing. */
  drawn: '',
  busy: false,
  /** The round last drawn, so a new one moves the card to its first question. */
  round: 0,
};

const endpoint = (/** @type {string} */ id) => checkoutOf(id) ?? activeCheckout();

/** Whether the pane is up for the session on screen. */
export const isOpen = () => state.open !== null && state.open === currentSession()?.id;

/** Whether this checkout has the feature turned on at all. */
const enabled = () => snap.grill_preview === true;

/** The staged or sent answer for a question, and its note. */
function itemsFor(/** @type {string} */ qid) {
  return {
    answer: state.items.find((i) => i.source === ANSWER && i.ref === qid) ?? null,
    note: state.items.find((i) => i.source === NOTE && i.ref === qid) ?? null,
  };
}

/** Questions still to decide: no answer settled and none sent. */
function openQuestions() {
  return (state.board?.questions ?? []).filter((q) => !q.answer && itemsFor(q.id).answer?.state !== 'sent');
}

async function fetchBoard(/** @type {string} */ id) {
  try {
    const r = await getOn(endpoint(id), `/api/session/${id}/grill`);
    if (state.open !== id) return;
    state.board = r.board ?? null;
    state.items = r.items ?? [];
    state.counts = r.counts ?? null;
    const qs = state.board?.questions ?? [];
    const round = state.board?.round ?? 0;
    // A new round is what the agent is waiting on, so the card goes to it.
    const fresh = round > state.round ? qs.find((q) => q.round === round && !q.answer) : undefined;
    state.round = round;
    if (fresh) state.sel = fresh.id;
    else if (!qs.some((q) => q.id === state.sel)) state.sel = (openQuestions()[0] ?? qs[qs.length - 1])?.id ?? null;
    paint();
  } catch (e) {
    toast(`grill: ${reason(e)}`, true);
  }
}

/** Ask the daemon, then read the board again: the queue is the truth, and a second
 *  copy of it here is what would drift. */
async function change(/** @type {string} */ path, /** @type {any} */ body) {
  const id = state.open;
  if (!id || state.busy) return;
  state.busy = true;
  try {
    await callOn(endpoint(id), `/api/session/${id}${path}`, body);
  } catch (e) {
    toast(`grill: ${reason(e)}`, true);
  } finally {
    state.busy = false;
  }
  await fetchBoard(id);
}

async function removeItem(/** @type {QueueItem | null} */ item) {
  if (item && item.state === 'staged') await change(`/queue/item/${item.id}/remove`, {});
}

/** Stage an option as the answer, replacing an earlier pick, then move on. */
async function pick(/** @type {GrillQuestion} */ q, /** @type {number} */ i) {
  const choice = q.options[i];
  const { answer } = itemsFor(q.id);
  if (!choice || q.answer || answer?.state === 'sent') return;
  if (answer?.text !== choice.label) {
    await removeItem(answer);
    await change('/queue/item', { source: ANSWER, ref: q.id, text: choice.label });
  }
  const next = openQuestions().find((x) => x.id !== q.id && !itemsFor(x.id).answer);
  if (next) {
    state.sel = next.id;
    paint();
  }
}

async function saveNote(/** @type {GrillQuestion} */ q, /** @type {string} */ text) {
  const { note } = itemsFor(q.id);
  await removeItem(note);
  if (text.trim()) await change('/queue/item', { source: NOTE, ref: q.id, text: text.trim() });
}

/** Stage the recommendation for every open question that has none staged. */
async function takeRest() {
  for (const q of openQuestions()) {
    if (!itemsFor(q.id).answer && q.recommended != null) {
      const choice = q.options[q.recommended];
      if (choice) await change('/queue/item', { source: ANSWER, ref: q.id, text: choice.label });
    }
  }
}

const staged = () => state.items.filter((i) => i.state === 'staged' && (i.source === ANSWER || i.source === NOTE));

async function send() {
  // A note still being typed has not fired its `change`, which waits for a blur;
  // `MOD Enter` from inside it would otherwise send without it.
  const writing = document.activeElement;
  if (writing instanceof HTMLTextAreaElement && writing.classList.contains('gr-note')) {
    const q = state.board?.questions.find((x) => x.id === state.sel);
    writing.blur();
    if (q) await saveNote(q, writing.value);
  }
  if (!staged().length) return;
  await change('/queue/send', {});
  toast('sent to the agent');
}

/** Open the pane for a session, or start its grill when it has none. */
/** What each tab's start box asks, when its skill has not run in this session. */
const START = {
  grill: { ask: 'Start a grill. What should the agent grill you on?', placeholder: 'the work in front of it', done: 'started; the agent prepares round 1' },
  preview: { ask: 'Start a preview. What should the agent show you?', placeholder: 'the screen you are about to change', done: 'started; the agent captures a page to show' },
};

/** A tab's click: the pane when its skill has something to show, else its start box.
 *  The two panes are never up together; the tab pressed is the one on screen. */
async function choose(/** @type {SessionView} */ s, /** @type {'agent' | 'grill' | 'preview' | 'prs'} */ tab) {
  if (tab === 'agent') {
    close();
    Annotate.close();
    PrTab.close();
    return;
  }
  if (tab === 'prs') {
    close();
    Annotate.close();
    PrTab.open(s.id);
    renderTabs();
    return;
  }
  PrTab.close();
  const ready = tab === 'grill' ? !!s.grill : !!s.preview;
  if (ready) {
    if (tab === 'grill') {
      Annotate.close();
      open(s.id);
    } else {
      close();
      Annotate.open(s.id);
      renderTabs();
    }
    return;
  }
  const words = START[tab];
  const topic = await promptBox(words.ask, { placeholder: words.placeholder, ok: 'Start' });
  if (topic === null) return;
  try {
    const r = await callOn(endpoint(s.id), `/api/session/${s.id}/grill/start`, { skill: tab, topic });
    toast(r.via === 'queue' ? 'sent to the waiting agent' : words.done);
    if (tab === 'grill') open(s.id);
  } catch (e) {
    toast(`${tab}: ${reason(e)}`, true);
  }
}

// The preview and PR panes close themselves on Esc; the tabs then say so.
Annotate.closed(() => renderTabs());
PrTab.closed(() => renderTabs());

export function open(/** @type {string} */ id) {
  state.open = id;
  state.board = null;
  state.items = [];
  state.drawn = '';
  state.fetched = '';
  state.round = 0;
  paint();
  renderTabs();
  void fetchBoard(id);
  // Off the terminal, so a bare key reaches the pane and not the pty under it.
  $('grillpane').focus({ preventScroll: true });
}

export function close() {
  if (state.open === null) return;
  state.open = null;
  paint();
  renderTabs();
}

/** The tabs in the context bar, beside the branch. Agent and PRs for every
 *  session; Grill and Preview only while the checkout has `grill_preview` on. */
export function renderTabs() {
  const strip = $('ctxtabs');
  const s = currentSession();
  const show = !!s && s.state.state !== 'archived';
  strip.hidden = !show;
  if (!show || !s) return;
  const on = PrTab.isOpen() ? 'prs' : isOpen() ? 'grill' : Annotate.isOpen() ? 'preview' : 'agent';
  const open = s.grill && !s.grill.finished ? s.grill.open : 0;
  const prs = PrTab.badge(s);
  const sig = JSON.stringify([s.id, on, enabled(), !!s.grill, open, grillWaiting(s), !!s.preview, prs]);
  if (strip.dataset.sig === sig) return;
  strip.dataset.sig = sig;
  strip.replaceChildren();
  const label = { agent: 'Agent', grill: 'Grill', preview: 'Preview', prs: 'PRs' };
  /** @type {('agent' | 'grill' | 'preview' | 'prs')[]} */
  const tabs = enabled() ? ['agent', 'grill', 'preview', 'prs'] : ['agent', 'prs'];
  for (const tab of tabs) {
    const started = tab === 'agent' || tab === 'prs' || (tab === 'grill' ? !!s.grill : !!s.preview);
    const b = el('button', started ? 'ctxtab' : 'ctxtab off', label[tab]);
    b.type = 'button';
    b.setAttribute('role', 'tab');
    b.setAttribute('aria-pressed', String(on === tab));
    b.title = !started ? `Start a ${tab} in this session`
      : tab === 'agent' ? 'The agent\'s terminal'
      : tab === 'prs' ? 'The pull requests linked to this session · Esc goes back'
      : `The ${tab} · Esc goes back`;
    if (tab === 'grill' && open) b.appendChild(el('span', grillWaiting(s) ? 'ctxn attn' : 'ctxn', String(open)));
    if (tab === 'prs' && prs.count) b.appendChild(el('span', prs.bad ? 'ctxn bad' : 'ctxn', String(prs.count)));
    b.onclick = () => { void choose(s, tab); };
    strip.appendChild(b);
  }
}

/** Called with every snapshot: the tabs, and the board when what the snapshot says
 *  about it moved. */
export function render() {
  renderTabs();
  const s = currentSession();
  if (state.open !== null && (!s || s.id !== state.open || !enabled())) {
    state.open = null;
  }
  if (isOpen() && s) {
    const sig = JSON.stringify([s.grill, s.queue]);
    if (sig !== state.fetched) {
      state.fetched = sig;
      void fetchBoard(s.id);
    }
  }
  paint();
}

function optionButton(/** @type {GrillQuestion} */ q, /** @type {number} */ i, /** @type {string | null} */ picked, /** @type {boolean} */ locked) {
  const c = q.options[i];
  const isPick = picked === c.label;
  const cls = 'oqopt gr-opt' + (isPick ? ' gr-pick' : '') + (q.recommended === i && !isPick ? ' gr-rec' : '');
  const b = el('button', cls);
  b.type = 'button';
  b.disabled = locked;
  b.appendChild(el('span', 'gr-k', String(i + 1)));
  b.appendChild(el('span', 'ol', c.label));
  b.appendChild(el('span', 'gr-rectag', q.recommended === i ? 'recommended' : ''));
  if (c.detail) b.appendChild(el('span', 'od', c.detail));
  b.onclick = () => { void pick(q, i); };
  return b;
}

function card(/** @type {GrillQuestion} */ q) {
  const box = el('div', 'gr-cardin');
  const { answer, note } = itemsFor(q.id);
  const meta = box.appendChild(el('div', 'gr-meta', `${q.id} · round ${q.round}`));
  if (q.from) meta.appendChild(el('span', 'gr-tag', `from ${q.from}`));
  if (state.board && q.round === state.board.round && state.board.round > 1 && !q.answer) meta.appendChild(el('span', 'gr-tag new', 'new'));
  box.appendChild(el('div', 'gr-title', q.title));
  if (q.body) box.appendChild(el('div', 'gr-body', q.body));
  if (q.evidence) box.appendChild(el('pre', 'oqd', q.evidence));
  const settled = q.answer ?? (answer?.state === 'sent' ? answer.text : null);
  if (settled) {
    box.appendChild(el('div', 'gr-settled', q.answer ? `Decided: ${settled}` : `Sent: ${settled}`));
  }
  const opts = box.appendChild(el('div', 'oqopts'));
  q.options.forEach((_, i) => opts.appendChild(optionButton(q, i, settled ?? answer?.text ?? null, !!settled)));
  for (const r of q.replies) box.appendChild(el('div', 'gr-reply', r));
  if (!q.answer) {
    const area = /** @type {HTMLTextAreaElement} */ (el('textarea', 'gr-note'));
    area.placeholder = 'A note for the agent: a question back, a condition, a reason.';
    area.value = note?.text ?? '';
    area.disabled = note?.state === 'sent';
    area.setAttribute('aria-label', `Note on ${q.id}`);
    area.onchange = () => { void saveNote(q, area.value); };
    box.appendChild(area);
  }
  return box;
}

function paint() {
  const pane = $('grillpane');
  const s = currentSession();
  const up = isOpen() && !!s;
  pane.hidden = !up;
  if (!up || !s) {
    state.drawn = '';
    return;
  }
  // A note being written keeps its box: a snapshot lands every few seconds, and a
  // rebuild would throw the half-written words away.
  if (pane.contains(document.activeElement) && document.activeElement?.tagName === 'TEXTAREA') return;
  const sig = JSON.stringify([s.id, state.board, state.items, state.sel, state.busy]);
  if (sig === state.drawn) return;
  state.drawn = sig;
  pane.replaceChildren();

  const board = state.board;
  if (!board) {
    pane.appendChild(el('div', 'gr-empty', s.grill ? 'Reading the grill…' : 'The agent prepares round 1. It appears here when it is written.'));
    return;
  }
  if (board.finished) {
    const fin = pane.appendChild(el('div', 'gr-fin'));
    fin.appendChild(el('div', 'gr-fintitle', 'Grill finished'));
    const decided = board.questions.filter((q) => q.answer);
    fin.appendChild(el('div', 'gr-body', `${decided.length} decisions.${board.finished.plan ? ` The plan for the agent is in ${board.finished.plan}.` : ''}`));
    const list = fin.appendChild(el('ol', 'gr-finlist'));
    for (const q of decided) {
      const li = list.appendChild(el('li', '', `${q.title} `));
      li.appendChild(el('b', '', q.answer ?? ''));
    }
    return;
  }

  const wrap = pane.appendChild(el('div', 'gr-board'));
  const list = wrap.appendChild(el('nav', 'gr-list'));
  for (let r = board.round; r >= 1; r--) {
    const qs = board.questions.filter((q) => q.round === r);
    if (!qs.length) continue;
    const head = list.appendChild(el('div', 'gr-round'));
    head.appendChild(el('span', 'eyebrow', `Round ${r}`));
    const left = qs.filter((q) => !q.answer).length;
    head.appendChild(el('span', 'ws-count', left ? `${left} open` : 'settled'));
    for (const q of qs) {
      const { answer } = itemsFor(q.id);
      const row = el('button', 'gr-q' + (q.answer ? ' settled' : ''));
      row.type = 'button';
      row.setAttribute('aria-current', String(q.id === state.sel));
      const line = row.appendChild(el('div', 'sess-row'));
      const dot = q.answer ? 'dot gr-dot-done' : answer ? 'dot gr-dot-staged' : 'dot sdot blocked';
      line.appendChild(el('span', dot));
      line.appendChild(el('span', 'gr-qt', q.title));
      const sub = row.appendChild(el('div', 'sess-sub'));
      if (q.answer) sub.appendChild(el('span', 'sess-state', q.answer));
      else if (answer) sub.appendChild(el('span', 'sess-state gr-staged', answer.state === 'sent' ? `sent: ${answer.text}` : answer.text));
      else sub.appendChild(el('span', 'sess-state blocked', 'open'));
      row.onclick = () => { state.sel = q.id; paint(); };
      list.appendChild(row);
    }
  }
  const q = board.questions.find((x) => x.id === state.sel);
  const cardEl = wrap.appendChild(el('div', 'gr-card'));
  if (q) cardEl.appendChild(card(q));

  // The form is the whole pane, not the footer: `MOD Enter` looks up from the
  // focus for `data-form`, and the focus is on the pane or a note inside it.
  pane.dataset.form = '';
  const foot = pane.appendChild(el('div', 'gr-foot'));
  const n = staged().length;
  const toDecide = openQuestions().filter((x) => !itemsFor(x.id).answer).length;
  foot.appendChild(el('span', 'gr-count', `${n} staged · ${toDecide} to decide`));
  foot.appendChild(el('span', 'gr-keys', `↩ recommended · 1–6 pick · j k move · n note · ${MOD_LABEL} ↩ send`));
  foot.appendChild(el('span', 'gr-sp'));
  const rest = foot.appendChild(el('button', 'head-btn', `Take the rest${toDecide ? ` (${toDecide})` : ''}`));
  rest.disabled = !toDecide || state.busy;
  rest.onclick = () => { void takeRest(); };
  const go = /** @type {HTMLButtonElement} */ (foot.appendChild(el('button', 'oqsend', n ? `Send ${n}` : 'Send')));
  go.dataset.submit = '';
  go.disabled = !n || state.busy;
  go.onclick = () => { void send(); };
}

function move(/** @type {number} */ step) {
  const qs = state.board?.questions ?? [];
  const at = qs.findIndex((q) => q.id === state.sel);
  const next = qs[Math.max(0, Math.min(qs.length - 1, at + step))];
  if (next) {
    state.sel = next.id;
    paint();
  }
}

/** The pane's own keys, asked by `keymap` while it is open. Answers whether it
 *  took the key. */
export function key(/** @type {KeyboardEvent} */ e) {
  if (!isOpen()) return false;
  const typing = !!/** @type {HTMLElement} */ (e.target).closest?.('textarea, input');
  if (e.key === 'Escape') {
    if (typing) /** @type {HTMLElement} */ (e.target).blur();
    else close();
    return true;
  }
  if (typing || e.ctrlKey || e.altKey || e.metaKey) return false;
  const q = state.board?.questions.find((x) => x.id === state.sel);
  if (e.key === 'j' || e.key === 'ArrowDown') { move(1); return true; }
  if (e.key === 'k' || e.key === 'ArrowUp') { move(-1); return true; }
  if (!q) return false;
  if (/^[1-6]$/.test(e.key) && Number(e.key) <= q.options.length) {
    void pick(q, Number(e.key) - 1);
    return true;
  }
  if (e.key === 'Enter' && q.recommended != null && !/** @type {HTMLElement} */ (e.target).closest?.('button')) {
    void pick(q, q.recommended);
    return true;
  }
  if (e.key === 'n') {
    /** @type {HTMLTextAreaElement | null} */ ($('grillpane').querySelector('.gr-note'))?.focus();
    return true;
  }
  return false;
}
