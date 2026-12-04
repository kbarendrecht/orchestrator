// The Grill tab: the agent's questions in rounds, answered as a batch.
//
// **The agent writes the board; you answer through the session's queue.** The
// board (`crate::grill`) says what was asked and what was decided; the queue
// (`crate::queue`) says what you staged and what is on its way. Picking an option
// stages a queue item, Send hands everything staged to the agent's `orch wait`,
// and the daemon settles each question as its answer is delivered. Nothing here
// keeps an answer of its own, so a reload or the phone sees the same staged set.
//
// **A thread, read from the bottom.** The agent's questions on the left, your
// answers on the right, and the answers to pick in a bar under it, where the
// agent pane has its prompt: you read and type at the bottom of the pane already.
// A finished grill stays readable, and the bar then starts the next one.
//
// **A pane over the terminal, inside `#termwrap`.** Hiding the terminal instead
// would give xterm no size, and a refit at zero columns resizes the agent's pty.
// The pane covers it and the terminal keeps its size underneath.
//
// **Bare keys are the pane's while it is open**, the keyboard contract's first
// line: ↑↓ move between the answers, Enter takes the one marked (the
// recommendation, until you move), 1–6 pick, n writes a note, Esc goes back to
// the agent. Send is the app's `MOD Enter` form binding, through `data-form` and
// `data-submit`, so it is no new chord.
//
// Behind `grill_preview` (`docs/grill-preview.md`): with it off the snapshot says
// so and none of this draws.

import * as Annotate from './annotate.js';
import * as PrTab from './prtab.js';
import { $, activeCheckout, callOn, checkoutOf, currentSession, el, getOn, grillWaiting, promptBox, reason, snap, toast } from './core.js';
import { detailEl, langFor, lineTokens, paintRanges } from './source.js';

/** @typedef {import('../snapshot').GrillBoard} GrillBoard */
/** @typedef {import('../snapshot').GrillQuestion} GrillQuestion */
/** @typedef {import('../snapshot').QueueItem} QueueItem */
/** @typedef {import('../snapshot').QueueCounts} QueueCounts */
/** @typedef {import('../snapshot').SessionView} SessionView */
/** @typedef {'agent' | 'grill' | 'preview' | 'prs'} Tab */

/** The queue sources the daemon reads (`grill::ANSWER`, `grill::NOTE`). */
const ANSWER = 'grill';
const NOTE = 'grill-note';

const state = {
  /** The session whose Grill pane is up, or null for the terminal. */
  open: /** @type {string | null} */ (null),
  board: /** @type {GrillBoard | null} */ (null),
  items: /** @type {QueueItem[]} */ ([]),
  counts: /** @type {QueueCounts | null} */ (null),
  /** The question in the bar, or null when none is left to answer. */
  sel: /** @type {string | null} */ (null),
  /** The answer marked in the bar: what Enter takes. */
  opt: 0,
  /** What the snapshot said when the board was last fetched; a change refetches. */
  fetched: '',
  /** What the pane last drew; the same again draws nothing. */
  drawn: '',
  busy: false,
  /** The session the last render was for, so a switch is seen once. */
  seen: /** @type {string | null} */ (null),
};

/** The tab each session was left on. Page memory only: a reload starts on the
 *  agent, which is where a session starts anyway. */
const left = /** @type {Map<string, Tab>} */ (new Map());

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

/** The first question with nothing staged either: the one the bar asks next. */
const nextUnanswered = (/** @type {string | null} */ after = null) =>
  openQuestions().find((x) => x.id !== after && !itemsFor(x.id).answer) ?? null;

/** Put a question in the bar, marking the answer staged for it, else the
 *  recommendation. */
function select(/** @type {GrillQuestion | null} */ q) {
  state.sel = q?.id ?? null;
  if (!q) return;
  const staged = itemsFor(q.id).answer?.text;
  const at = q.options.findIndex((o) => o.label === staged);
  state.opt = at >= 0 ? at : q.recommended ?? 0;
}

const current = () => openQuestions().find((q) => q.id === state.sel) ?? null;

async function fetchBoard(/** @type {string} */ id) {
  try {
    const r = await getOn(endpoint(id), `/api/session/${id}/grill`);
    if (state.open !== id) return;
    state.board = r.board ?? null;
    state.items = r.items ?? [];
    state.counts = r.counts ?? null;
    // The bar keeps its question while it is still open, so a snapshot landing
    // mid-thought does not move it; a settled or sent one gives way to the next.
    if (!current()) select(nextUnanswered());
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
  // Moved on before the round trip, so a fast second key answers the next one.
  select(nextUnanswered(q.id));
  paint();
  if (answer?.text !== choice.label) {
    await removeItem(answer);
    await change('/queue/item', { source: ANSWER, ref: q.id, text: choice.label });
  }
}

async function saveNote(/** @type {GrillQuestion} */ q, /** @type {string} */ text) {
  const { note } = itemsFor(q.id);
  if ((note?.text ?? '') === text.trim()) return;
  await removeItem(note);
  if (text.trim()) await change('/queue/item', { source: NOTE, ref: q.id, text: text.trim() });
}

/** Stage the recommendation for every open question that has none staged. */
async function useRecommended() {
  for (const q of openQuestions()) {
    if (!itemsFor(q.id).answer && q.recommended != null) {
      const choice = q.options[q.recommended];
      if (choice) await change('/queue/item', { source: ANSWER, ref: q.id, text: choice.label });
    }
  }
  select(null);
  paint();
}

const staged = () => state.items.filter((i) => i.state === 'staged' && (i.source === ANSWER || i.source === NOTE));

async function send() {
  // A note still being typed has not fired its `change`, which waits for a blur;
  // `MOD Enter` from inside it would otherwise send without it.
  const writing = document.activeElement;
  if (writing instanceof HTMLTextAreaElement && writing.classList.contains('gr-note')) {
    const q = current();
    writing.blur();
    if (q) await saveNote(q, writing.value);
  }
  if (!staged().length) return;
  const s = currentSession();
  await change('/queue/send', {});
  toast('sent to the agent');
  // What happens next happens in the agent's terminal, so that is where you go.
  if (s) void choose(s, 'agent');
}

/** What each tab's start box asks, when its skill has not run in this session. */
const START = {
  grill: { ask: 'Start a grill. What should the agent grill you on?', placeholder: 'the work in front of it', done: 'started; the agent prepares round 1' },
  preview: { ask: 'Start a preview. What should the agent show you?', placeholder: 'the screen you are about to change', done: 'started; the agent captures a page to show' },
};

/** Type a skill's start into the session. Answers whether it went. */
async function start(/** @type {SessionView} */ s, /** @type {'grill' | 'preview'} */ tab, /** @type {string} */ topic) {
  try {
    const r = await callOn(endpoint(s.id), `/api/session/${s.id}/grill/start`, { skill: tab, topic });
    toast(r.via === 'queue' ? 'sent to the waiting agent' : START[tab].done);
    return true;
  } catch (e) {
    toast(`${tab}: ${reason(e)}`, true);
    return false;
  }
}

/** A tab's click: the pane when its skill has something to show, else its start box.
 *  The two panes are never up together; the tab pressed is the one on screen.
 *  A grill that is starting has something to show: that it is starting. */
async function choose(/** @type {SessionView} */ s, /** @type {Tab} */ tab) {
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
  if (await start(s, tab, topic) && tab === 'grill') open(s.id);
}

/** Back on a session, the tab it was left on, if that tab still has something. */
function restore(/** @type {SessionView} */ s) {
  const tab = left.get(s.id);
  if (tab === 'grill' && enabled() && s.grill) open(s.id);
  else if (tab === 'preview' && enabled() && s.preview) Annotate.open(s.id);
  else if (tab === 'prs') PrTab.open(s.id);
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
  state.sel = null;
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

/** The tabs in the context bar. Agent and PRs for every session; Grill and Preview
 *  only while the checkout has `grill_preview` on. */
export function renderTabs() {
  const strip = $('ctxtabs');
  const s = currentSession();
  const show = !!s && s.state.state !== 'archived';
  strip.hidden = !show;
  if (!show || !s) return;
  /** @type {Tab} */
  const on = PrTab.isOpen() ? 'prs' : isOpen() ? 'grill' : Annotate.isOpen() ? 'preview' : 'agent';
  left.set(s.id, on);
  const open = s.grill && !s.grill.finished ? s.grill.open : 0;
  const starting = !!s.grill?.starting;
  const prs = PrTab.count(s);
  const sig = JSON.stringify([s.id, on, enabled(), !!s.grill, open, starting, grillWaiting(s), !!s.preview, prs]);
  if (strip.dataset.sig === sig) return;
  strip.dataset.sig = sig;
  strip.replaceChildren();
  const label = { agent: 'Agent', grill: 'Grill', preview: 'Preview', prs: 'PRs' };
  /** @type {Tab[]} */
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
      : tab === 'grill' && starting ? 'The agent prepares round 1 · Esc goes back'
      : `The ${tab} · Esc goes back`;
    if (tab === 'grill' && starting) {
      const spin = b.appendChild(el('span', 'rvspin'));
      spin.setAttribute('aria-label', 'starting');
    } else if (tab === 'grill' && open) b.appendChild(el('span', grillWaiting(s) ? 'ctxn attn' : 'ctxn', String(open)));
    if (tab === 'prs' && prs) b.appendChild(el('span', 'ctxn', String(prs)));
    b.onclick = () => { void choose(s, tab); };
    strip.appendChild(b);
  }
}

/** Called with every snapshot: the tab a session was left on, the tabs, and the
 *  board when what the snapshot says about it moved. */
export function render() {
  const s = currentSession();
  if (s && s.id !== state.seen) {
    state.seen = s.id;
    restore(s);
  }
  if (state.open !== null && (!s || s.id !== state.open || !enabled())) {
    state.open = null;
  }
  renderTabs();
  if (isOpen() && s) {
    const sig = JSON.stringify([s.grill, s.queue]);
    if (sig !== state.fetched) {
      state.fetched = sig;
      void fetchBoard(s.id);
    }
  }
  paint();
}

/* ---------- the thread ---------- */

/** The agent's bubble, on the left. */
function bubble(/** @type {string} */ cls = '') {
  return el('div', cls ? `gr-msg gr-agent ${cls}` : 'gr-msg gr-agent');
}

/** Yours, with whether it went, and a click back into the bar while it has not. */
function mine(/** @type {string} */ text, /** @type {boolean} */ sent, /** @type {(() => void) | null} */ edit) {
  const wrap = el('div', 'gr-mine-wrap');
  const b = wrap.appendChild(el(edit ? 'button' : 'div', `gr-msg gr-mine${sent ? '' : ' staged'}`, text));
  if (edit) {
    /** @type {HTMLButtonElement} */ (b).type = 'button';
    b.title = 'Not sent yet · click to change';
    b.onclick = edit;
  }
  wrap.appendChild(el('span', 'gr-stat', sent ? 'sent' : 'not sent yet'));
  return wrap;
}

/** The agent at work: three dots and what it is doing. */
function typing(/** @type {string} */ what) {
  const b = bubble('gr-typing');
  const dots = b.appendChild(el('span', 'gr-dots'));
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
  const box = el('div', at ? 'gr-code numbered' : 'gr-code');
  if (path || named) {
    const head = box.appendChild(el('div', 'gr-codehead'));
    head.appendChild(el('span', 'gr-codepath', path));
    head.appendChild(el('span', 'gr-codelang', named));
  }
  const body = box.appendChild(el('div', 'gr-codebody'));
  const text = code.replace(/\n$/, '');
  const toks = lineTokens(text, lang);
  text.split('\n').forEach((line, i) => {
    const row = body.appendChild(el('div', 'gr-ln'));
    if (at) row.appendChild(el('span', 'gr-no', String(at + i)));
    row.appendChild(paintRanges(el('span', 'gr-src'), line, toks[i] ?? []));
  });
  return box;
}

/** The evidence: prose and fenced code blocks. Without a fence it is drawn as it
 *  always was, a diff-aware block, because most evidence is a line or a diff. */
function evidence(/** @type {string} */ text) {
  const fence = /```([^\n]*)\n([\s\S]*?)```/g;
  if (!fence.test(text)) return detailEl(text);
  fence.lastIndex = 0;
  const box = el('div', 'gr-ev');
  let at = 0;
  for (const m of text.matchAll(fence)) {
    const prose = text.slice(at, m.index).trim();
    if (prose) box.appendChild(el('div', 'gr-evtext', prose));
    box.appendChild(codeBlock(m[1] ?? '', m[2] ?? ''));
    at = (m.index ?? 0) + m[0].length;
  }
  const tail = text.slice(at).trim();
  if (tail) box.appendChild(el('div', 'gr-evtext', tail));
  return box;
}

/** One question's turn: the agent asks, your note and its replies, your answer. */
function turn(/** @type {GrillQuestion} */ q, /** @type {number} */ n, /** @type {number} */ total, /** @type {boolean} */ asking) {
  const out = el('div', 'gr-turn');
  const { answer, note } = itemsFor(q.id);
  const ask = out.appendChild(bubble(asking ? 'full' : ''));
  const qn = ask.appendChild(el('span', 'gr-qn', asking ? `Q${n} of ${total}` : `Q${n}`));
  if (q.from) qn.append(` · from ${q.from}`);
  if (asking) {
    ask.appendChild(el('div', 'gr-title', q.title));
    if (q.body) ask.appendChild(el('div', 'gr-body', q.body));
    if (q.evidence) ask.appendChild(evidence(q.evidence));
  } else {
    ask.appendChild(el('span', 'gr-qt', q.title));
  }
  if (note) out.appendChild(mine(note.text, note.state === 'sent', null));
  for (const r of q.replies) out.appendChild(bubble()).textContent = r;
  if (!asking) {
    const said = q.answer ?? answer?.text;
    const sent = !!q.answer || answer?.state === 'sent';
    if (said) out.appendChild(mine(said, sent, sent ? null : () => { select(q); paint(); }));
  }
  return out;
}

function thread(/** @type {SessionView} */ s, /** @type {GrillBoard | null} */ board) {
  const scroll = el('div', 'gr-thread');
  const col = scroll.appendChild(el('div', 'gr-col'));
  const q = current();
  if (board) {
    const all = board.questions;
    for (let r = 1; r <= board.round; r++) {
      const shown = all.filter((x) => x.round === r && (x.answer || itemsFor(x.id).answer || itemsFor(x.id).note || x.replies.length || x.id === q?.id));
      if (!shown.length) continue;
      const head = col.appendChild(el('div', 'gr-roundhead'));
      head.appendChild(el('span', 'gr-roundn', `Round ${r}`));
      if (r === 1) head.appendChild(el('span', '', board.title));
      for (const x of shown) col.appendChild(turn(x, all.indexOf(x) + 1, all.length, x.id === q?.id));
    }
    if (board.finished) {
      const fin = col.appendChild(bubble('gr-fin'));
      fin.appendChild(el('span', 'gr-done', '✓'));
      const decided = all.filter((x) => x.answer).length;
      fin.appendChild(el('span', '', `Grill finished, ${decided} decision${decided === 1 ? '' : 's'}.`));
      if (board.finished.plan) {
        fin.append(' Plan in ');
        fin.appendChild(el('span', 'gr-path', board.finished.plan));
      }
    } else if (!q && !staged().length && !s.grill?.starting) {
      col.appendChild(typing('Reading your answers'));
    }
  }
  if (s.grill?.starting) {
    col.appendChild(mine(s.grill.starting || 'a new grill', true, null)).querySelector('.gr-stat')?.remove();
    col.appendChild(typing('Preparing round 1'));
  }
  return scroll;
}

/* ---------- the bar ---------- */

function optionButton(/** @type {GrillQuestion} */ q, /** @type {number} */ i) {
  const c = q.options[i];
  const b = el('button', 'oqopt gr-opt' + (i === state.opt ? ' marked' : ''));
  b.type = 'button';
  b.appendChild(el('span', 'gr-k', String(i + 1)));
  b.appendChild(el('span', 'ol', c?.label ?? ''));
  b.appendChild(el('span', 'gr-rectag', q.recommended === i ? 'recommended' : ''));
  if (c?.detail) b.appendChild(el('span', 'od', c.detail));
  b.onclick = () => { void pick(q, i); };
  return b;
}

function noteBox(/** @type {GrillQuestion} */ q) {
  const { note } = itemsFor(q.id);
  const area = /** @type {HTMLTextAreaElement} */ (el('textarea', 'gr-note'));
  area.rows = 1;
  area.placeholder = 'a note for the agent: a question back, a condition, a reason';
  area.value = note?.text ?? '';
  area.disabled = note?.state === 'sent';
  area.setAttribute('aria-label', `Note on ${q.id}`);
  area.onchange = () => { void saveNote(q, area.value); };
  // Enter keeps the note and Shift-Enter writes a second line, as in a chat box.
  area.onkeydown = (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      area.blur();
    }
  };
  return area;
}

function bar(/** @type {SessionView} */ s, /** @type {GrillBoard | null} */ board) {
  const q = current();
  const n = staged().length;
  if (!q && !n) {
    if (!board?.finished || s.grill?.starting) return null;
    // A finished grill keeps its thread; the bar starts the next one.
    const foot = el('div', 'gr-bar');
    const row = foot.appendChild(el('div', 'gr-barrow'));
    const input = /** @type {HTMLInputElement} */ (row.appendChild(el('input', 'gr-topic')));
    input.placeholder = 'what should the agent grill you on next?';
    input.setAttribute('aria-label', 'topic for a new grill');
    const go = row.appendChild(el('button', 'oqsend', 'New grill'));
    const begin = () => { void start(s, 'grill', input.value.trim()); };
    go.onclick = begin;
    input.onkeydown = (e) => {
      if (e.key === 'Enter' && !e.isComposing) {
        e.preventDefault();
        begin();
      }
    };
    return foot;
  }
  const foot = el('div', 'gr-bar');
  if (q) {
    const opts = foot.appendChild(el('div', 'oqopts'));
    opts.setAttribute('role', 'listbox');
    opts.setAttribute('aria-label', 'answers');
    q.options.forEach((_, i) => opts.appendChild(optionButton(q, i)));
    foot.appendChild(noteBox(q));
  } else {
    foot.appendChild(el('div', 'gr-ready', 'All answered. Send them to the agent.'));
  }
  const row = foot.appendChild(el('div', 'gr-barrow'));
  const round = (board?.questions ?? []).filter((x) => x.round === board?.round);
  const segs = row.appendChild(el('div', 'gr-segs'));
  for (const x of round) {
    const it = itemsFor(x.id).answer;
    segs.appendChild(el('span', x.id === q?.id ? 'now' : x.answer || it?.state === 'sent' ? 'sent' : it ? 'staged' : ''));
  }
  const done = round.filter((x) => x.answer || itemsFor(x.id).answer).length;
  row.appendChild(el('span', 'gr-count', `${done} of ${round.length} · ↑↓ ↩ 1–6 · n note`));
  row.appendChild(el('span', 'gr-sp'));
  const toDecide = openQuestions().filter((x) => !itemsFor(x.id).answer).length;
  if (toDecide) {
    const rest = row.appendChild(el('button', 'head-btn', `Use recommended (${toDecide})`));
    rest.title = 'Pick the recommended answer for every question you have not answered yet';
    rest.disabled = state.busy;
    rest.onclick = () => { void useRecommended(); };
  }
  const go = /** @type {HTMLButtonElement} */ (row.appendChild(el('button', 'oqsend', n ? `Send ${n}` : 'Send')));
  go.dataset.submit = '';
  go.disabled = !n || state.busy;
  go.onclick = () => { void send(); };
  return foot;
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
  // Something being typed keeps its box: a snapshot lands every few seconds, and a
  // rebuild would throw the half-written words away.
  const typed = document.activeElement;
  if (pane.contains(typed) && (typed?.tagName === 'TEXTAREA' || typed?.tagName === 'INPUT')) return;
  const sig = JSON.stringify([s.id, s.grill?.starting, state.board, state.items, state.sel, state.opt, state.busy]);
  if (sig === state.drawn) return;
  state.drawn = sig;

  const board = state.board;
  if (!board && !s.grill?.starting) {
    pane.replaceChildren(el('div', 'gr-empty', 'Reading the grill…'));
    return;
  }
  // The form is the whole pane, not the bar: `MOD Enter` looks up from the focus
  // for `data-form`, and the focus is on the pane or a note inside it.
  pane.dataset.form = '';
  const scroll = thread(s, board);
  const foot = bar(s, board);
  pane.replaceChildren(scroll, ...(foot ? [foot] : []));
  // Read from the bottom, like the terminal it covers.
  scroll.scrollTop = scroll.scrollHeight;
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
  const q = current();
  if (!q) return false;
  const n = q.options.length;
  if (e.key === 'ArrowDown' || e.key === 'j') { state.opt = (state.opt + 1) % n; paint(); return true; }
  if (e.key === 'ArrowUp' || e.key === 'k') { state.opt = (state.opt + n - 1) % n; paint(); return true; }
  if (/^[1-6]$/.test(e.key) && Number(e.key) <= n) {
    void pick(q, Number(e.key) - 1);
    return true;
  }
  if (e.key === 'Enter' && !/** @type {HTMLElement} */ (e.target).closest?.('button')) {
    void pick(q, state.opt);
    return true;
  }
  if (e.key === 'n') {
    /** @type {HTMLTextAreaElement | null} */ ($('grillpane').querySelector('.gr-note'))?.focus();
    return true;
  }
  return false;
}
