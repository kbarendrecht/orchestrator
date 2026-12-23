// The Refine tab: the agent's questions in rounds, answered as a batch.
//
// **The agent writes the board; you answer through the session's queue.** The
// board (`crate::refine`) says what was asked and what was decided; the queue
// (`crate::queue`) says what you staged and what is on its way. Picking an option
// stages a queue item, Send hands everything staged to the agent's `orch wait`,
// and the daemon settles each question as its answer is delivered. Nothing here
// keeps an answer of its own, so a reload or the phone sees the same staged set.
//
// **A thread, read from the bottom.** The agent's questions on the left, your
// answers on the right, and the answers to pick in a bar under it, where the
// agent pane has its prompt: you read and type at the bottom of the pane already.
// Before the first refinement the thread is one question, what to refine, and the
// bar takes the answer. A finished refinement stays readable, and the bar then starts
// the next one.
//
// **A pane over the terminal, inside `#termwrap`.** Hiding the terminal instead
// would give xterm no size, and a refit at zero columns resizes the agent's pty.
// The pane covers it and the terminal keeps its size underneath.
//
// **Bare keys are the pane's while it is open**, the keyboard contract's first
// line: ←→ move between the questions not sent yet, ↑↓ between the answers, Enter
// takes the one marked (the recommendation, until you move), a digit picks, Esc goes
// back to the agent. The last answer is always your own words, and typing on it
// types: they settle the question, unless they end in a question mark. Then they ask
// the agent something back and leave it open. Send is the app's `MOD Enter` form
// binding, through `data-form` and `data-submit`, so it is no new chord.
//
// Behind `refine_preview` (`docs/refine-preview.md`): with it off the snapshot says
// so and none of this draws.

import * as Annotate from './annotate.js';
import * as PrTab from './prtab.js';
import { chartEl } from './chart.js';
import { $, activeCheckout, callOn, checkoutOf, currentSession, el, getOn, refineWaiting, reason, snap, toast } from './core.js';
import { detailEl, langFor, lineTokens, paintRanges } from './source.js';
import { parse } from './markdown.js';
import { paintMarkdown } from './viewer.js';
import { keepIn, pictureFor, showAnswer } from './picture.js';
import { startBar, startQuestion, topicIn } from './startbox.js';

/** @typedef {import('../snapshot').RefineBoard} RefineBoard */
/** @typedef {import('../snapshot').RefineQuestion} RefineQuestion */
/** @typedef {import('../snapshot').QueueItem} QueueItem */
/** @typedef {import('../snapshot').QueueCounts} QueueCounts */
/** @typedef {import('../snapshot').SessionView} SessionView */
/** @typedef {'agent' | 'refine' | 'preview' | 'prs'} Tab */

/** The queue sources the daemon reads (`refine::ANSWER`, `refine::NOTE`). */
const ANSWER = 'refine';
const NOTE = 'refine-note';

const state = {
  /** The session whose Refine pane is up, or null for the terminal. */
  open: /** @type {string | null} */ (null),
  board: /** @type {RefineBoard | null} */ (null),
  items: /** @type {QueueItem[]} */ ([]),
  counts: /** @type {QueueCounts | null} */ (null),
  /** The question in the bar, or null when none is left to answer. */
  sel: /** @type {string | null} */ (null),
  /** The answer marked in the bar: what Enter takes. */
  opt: 0,
  /** The option whose picture or code is up: the marked one, or the last one looked
   *  at while your own words are marked, which have none. */
  look: 0,
  /** What the snapshot said when the board was last fetched; a change refetches. */
  fetched: '',
  /** What the pane last drew; the same again draws nothing. */
  drawn: '',
  /** Changes on their way to the daemon. */
  pending: 0,
  /** A mouse button is down in the pane: see `paint`. */
  pressed: false,
  /** The session the last render was for, so a switch is seen once. */
  seen: /** @type {string | null} */ (null),
};

/** The tab each session was left on. Page memory only: a reload starts on the
 *  agent, which is where a session starts anyway. */
const left = /** @type {Map<string, Tab>} */ (new Map());

const endpoint = (/** @type {string} */ id) => checkoutOf(id) ?? activeCheckout();

/** Whether the pane is up for the session on screen. */
export const isOpen = () => state.open !== null && state.open === currentSession()?.id;

/** A refinement started from the page whose round 1 is not there yet. Its topic is empty
 *  when you typed none, so this asks for null and not for a truthy string. */
const isStarting = (/** @type {SessionView} */ s) => s.refine?.starting != null;

/** Whether this checkout has the feature turned on at all. */
const enabled = () => snap.refine_preview === true;

/** What you said to a question, staged or sent: an answer, or a question back. */
function saidTo(/** @type {string} */ qid) {
  return state.items.find((i) => (i.source === ANSWER || i.source === NOTE) && i.ref === qid) ?? null;
}

/** Questions still to decide: no answer settled and none sent. */
function openQuestions() {
  return (state.board?.questions ?? []).filter((q) => !q.answer && saidTo(q.id)?.state !== 'sent');
}

/** The question the bar asks next: the first one after `after` with nothing staged
 *  either, else the first one you skipped before it. */
function nextUnanswered(/** @type {string | null} */ after = null) {
  const open = openQuestions();
  const at = open.findIndex((x) => x.id === after);
  return [...open.slice(at + 1), ...open.slice(0, Math.max(at, 0))].find((x) => !saidTo(x.id)) ?? null;
}

/** Put a question in the bar, marking the answer staged for it, else the
 *  recommendation. */
function select(/** @type {RefineQuestion | null} */ q) {
  state.sel = q?.id ?? null;
  if (!q) return;
  const staged = saidTo(q.id)?.text;
  const at = q.options.findIndex((o) => o.label === staged);
  state.look = at >= 0 ? at : q.recommended ?? 0;
  // Words staged that no option has are your own, the row after the options.
  state.opt = staged && at < 0 ? q.options.length : state.look;
}

/** To the question before or after, among the ones not sent yet. */
function browse(/** @type {number} */ by) {
  const open = openQuestions();
  const at = open.findIndex((q) => q.id === state.sel);
  const to = at < 0 ? open.at(-1) : open[at + by];
  if (to) select(to);
  paint();
}

const current = () => openQuestions().find((q) => q.id === state.sel) ?? null;

async function fetchBoard(/** @type {string} */ id) {
  try {
    const r = await getOn(endpoint(id), `/api/session/${id}/refine`);
    // With a change on its way this answer is already old, and the last change reads
    // the board again.
    if (state.open !== id || state.pending) return;
    state.board = r.board ?? null;
    state.items = r.items ?? [];
    state.counts = r.counts ?? null;
    // The bar keeps its question while it is still open, so a snapshot landing
    // mid-thought does not move it; a settled or sent one gives way to the next.
    if (!current()) select(nextUnanswered());
    paint();
  } catch (e) {
    toast(`refine: ${reason(e)}`, true);
  }
}

let line = Promise.resolve();

/** Ask the daemon, then read the board again: the queue is the truth, and a second
 *  copy of it here is what would drift.
 *
 *  **One after the other, and none dropped.** Answers come faster than a round trip:
 *  a change made while another was on its way used to be ignored, so the second of
 *  two quick answers was lost. */
function inLine(/** @type {(id: string) => Promise<unknown>} */ work) {
  const id = state.open;
  if (!id) return Promise.resolve();
  state.pending++;
  line = line.then(async () => {
    try {
      await work(id);
    } catch (e) {
      toast(`refine: ${reason(e)}`, true);
    } finally {
      state.pending--;
    }
    if (!state.pending) await fetchBoard(id);
  });
  return line;
}

const change = (/** @type {string} */ path, /** @type {any} */ body) =>
  inLine((id) => callOn(endpoint(id), `/api/session/${id}${path}`, body));

/** Stage `text` as what you say to a question, in place of what you said before;
 *  empty takes it back. Shown at once, so the next key acts on it.
 *
 *  What it replaces is asked of the daemon and not read here, because that may
 *  itself still be on its way. */
function stage(/** @type {string} */ source, /** @type {string} */ ref, /** @type {string} */ text) {
  const is = (/** @type {QueueItem} */ i) => (i.source === ANSWER || i.source === NOTE) && i.ref === ref;
  const before = state.items.find(is);
  if (before?.state === 'sent' || (before?.text ?? '') === text) return;
  state.items = state.items.filter((i) => !is(i));
  if (text) state.items.push({ id: '', source, ref, text, state: 'staged', at_ms: Date.now() });
  void inLine(async (id) => {
    const at = endpoint(id);
    if (before) {
      const { items } = await getOn(at, `/api/session/${id}/queue`);
      for (const old of items.filter((/** @type {QueueItem} */ i) => is(i) && i.state === 'staged')) {
        await callOn(at, `/api/session/${id}/queue/item/${old.id}/remove`, {});
      }
    }
    if (text) await callOn(at, `/api/session/${id}/queue/item`, { source, ref, text });
  });
}

/** Stage an option as the answer, replacing an earlier pick, then move on. */
function pick(/** @type {RefineQuestion} */ q, /** @type {number} */ i) {
  const choice = q.options[i];
  if (!choice) return;
  stage(ANSWER, q.id, choice.label);
  select(nextUnanswered(q.id));
  paint();
}

/** Stage your own words as the answer. Emptied, they go, and an option you picked
 *  instead stays. */
function saveOwn(/** @type {RefineQuestion} */ q, /** @type {string} */ words) {
  const before = saidTo(q.id)?.text;
  const text = words.trim();
  if (text || !q.options.some((o) => o.label === before)) stage(text.endsWith('?') ? NOTE : ANSWER, q.id, text);
}

/** Stage the recommendation for every open question that has none staged. */
function useRecommended() {
  for (const q of openQuestions()) {
    const choice = q.recommended == null ? null : q.options[q.recommended];
    if (choice && !saidTo(q.id)) stage(ANSWER, q.id, choice.label);
  }
  select(nextUnanswered());
  paint();
}

const staged = () => state.items.filter((i) => i.state === 'staged' && (i.source === ANSWER || i.source === NOTE));

async function send() {
  // Words still being typed have not fired their `change`, which waits for a blur;
  // `MOD Enter` from inside them would otherwise send without them.
  const writing = document.activeElement;
  const q = current();
  if (q && writing instanceof HTMLTextAreaElement && $('refinepane').contains(writing)) {
    writing.blur();
    saveOwn(q, writing.value);
  }
  if (!staged().length) return;
  const s = currentSession();
  await change('/queue/send', {});
  toast('sent to the agent');
  // What happens next happens in the agent's terminal, so that is where you go.
  if (s) choose(s, 'agent');
}

/** A tab's click: its pane, which asks what to start with while its skill has not
 *  run. The panes are never up together; the tab pressed is the one on screen. */
function choose(/** @type {SessionView} */ s, /** @type {Tab} */ tab) {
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
  if (tab === 'refine') {
    Annotate.close();
    open(s.id);
  } else {
    close();
    Annotate.open(s.id);
    renderTabs();
  }
}

/** Back on a session, the tab it was left on. */
function restore(/** @type {SessionView} */ s) {
  const tab = left.get(s.id);
  if (tab === 'refine' && enabled()) open(s.id);
  else if (tab === 'preview' && enabled()) Annotate.open(s.id);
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
  const pane = $('refinepane');
  (topicIn(pane) ?? pane).focus({ preventScroll: true });
}

export function close() {
  if (state.open === null) return;
  state.open = null;
  paint();
  renderTabs();
}

/** The tabs in the context bar. Agent and PRs for every session; Refine and Preview
 *  only while the checkout has `refine_preview` on. */
export function renderTabs() {
  const strip = $('ctxtabs');
  const s = currentSession();
  const show = !!s && s.state.state !== 'archived';
  strip.hidden = !show;
  if (!show || !s) return;
  /** @type {Tab} */
  const on = PrTab.isOpen() ? 'prs' : isOpen() ? 'refine' : Annotate.isOpen() ? 'preview' : 'agent';
  left.set(s.id, on);
  const open = s.refine && !s.refine.finished ? s.refine.open : 0;
  const starting = isStarting(s);
  const prs = PrTab.count(s);
  const sig = JSON.stringify([s.id, on, enabled(), !!s.refine, open, starting, refineWaiting(s), !!s.preview, prs]);
  if (strip.dataset.sig === sig) return;
  strip.dataset.sig = sig;
  strip.replaceChildren();
  const label = { agent: 'Agent', refine: 'Refine', preview: 'Preview', prs: 'PRs' };
  /** @type {Tab[]} */
  const tabs = enabled() ? ['agent', 'refine', 'preview', 'prs'] : ['agent', 'prs'];
  for (const tab of tabs) {
    const started = tab === 'agent' || tab === 'prs' || (tab === 'refine' ? !!s.refine : !!s.preview);
    const b = el('button', started ? 'ctxtab' : 'ctxtab off', label[tab]);
    b.type = 'button';
    b.setAttribute('role', 'tab');
    b.setAttribute('aria-pressed', String(on === tab));
    b.title = !started ? `Start a ${tab} in this session`
      : tab === 'agent' ? 'The agent\'s terminal'
      : tab === 'prs' ? 'The pull requests linked to this session · Esc goes back'
      : tab === 'refine' && starting ? 'The agent prepares round 1 · Esc goes back'
      : `The ${tab} · Esc goes back`;
    if (tab === 'refine' && starting) {
      const spin = b.appendChild(el('span', 'rvspin'));
      spin.setAttribute('aria-label', 'starting');
    } else if (tab === 'refine' && open) b.appendChild(el('span', refineWaiting(s) ? 'ctxn attn' : 'ctxn', String(open)));
    if (tab === 'prs' && prs) b.appendChild(el('span', 'ctxn', String(prs)));
    b.onclick = () => { choose(s, tab); };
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
    const sig = JSON.stringify([s.refine, s.queue]);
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
  return el('div', cls ? `rf-msg rf-agent ${cls}` : 'rf-msg rf-agent');
}

/** Yours, with whether it went, and a click back into the bar while it has not. */
function mine(/** @type {string} */ text, /** @type {boolean} */ sent, /** @type {(() => void) | null} */ edit) {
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
function typing(/** @type {string} */ what) {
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
function prose(/** @type {string} */ text) {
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
function evidence(/** @type {string} */ text) {
  const lines = text.split('\n').filter((l) => l.trim());
  return text.includes('```') || lines.every((l) => /[.?!:]$/.test(l.trim())) ? prose(text) : detailEl(text);
}

/** The code of every answer in one spot, the marked one's shown. All of them take
 *  the room of the tallest, so moving between answers does not move the card. */
function answerCode(/** @type {RefineQuestion} */ q) {
  if (!q.code && !q.options.some((o) => o.code)) return null;
  const box = el('div', 'rf-codes');
  q.options.forEach((o, i) => {
    const one = box.appendChild(evidence(o.code ?? q.code ?? ''));
    one.dataset.answer = String(i);
  });
  return box;
}

/** Show what belongs to an answer: its picture, its code, its bar. */
function showFor(/** @type {number} */ i) {
  const q = current();
  if (!q) return;
  if (i < q.options.length) state.look = i;
  showAnswer(state.look);
  for (const one of $('refinepane').querySelectorAll('[data-answer]')) {
    one.classList.toggle('on', /** @type {HTMLElement} */ (one).dataset.answer === String(one.closest('.rf-codes') ? state.look : i));
  }
}

/** One question's turn: the agent asks, your note and its replies, your answer. */
function turn(/** @type {SessionView} */ s, /** @type {RefineQuestion} */ q, /** @type {number} */ n, /** @type {number} */ total, /** @type {boolean} */ asking) {
  const out = el('div', 'rf-turn');
  const answer = saidTo(q.id);
  const ask = out.appendChild(bubble(asking ? 'full' : ''));
  const qn = ask.appendChild(el('span', 'rf-qn', asking ? `Q${n} of ${total}` : `Q${n}`));
  if (q.from) qn.append(` · from ${q.from}`);
  if (asking) {
    ask.appendChild(el('div', 'rf-title', q.title));
    if (q.body) ask.appendChild(el('div', 'rf-body')).appendChild(prose(q.body));
    const picture = pictureFor(s, q);
    // One already on screen stays there, and a stand-in marks its place.
    if (picture) ask.appendChild(picture.isConnected ? el('div', 'rf-picslot') : picture);
    const code = answerCode(q);
    if (code) ask.appendChild(code);
    if (q.chart) ask.appendChild(chartEl(q, q.chart));
    if (q.evidence) ask.appendChild(evidence(q.evidence));
  } else {
    ask.appendChild(el('span', 'rf-qt', q.title));
  }
  for (const r of q.replies) out.appendChild(bubble()).appendChild(prose(r));
  if (!asking) {
    const said = q.answer ?? answer?.text;
    const sent = !!q.answer || answer?.state === 'sent';
    if (said) out.appendChild(mine(said, sent, sent ? null : () => { select(q); paint(); }));
  }
  return out;
}

function thread(/** @type {SessionView} */ s, /** @type {RefineBoard | null} */ board) {
  const scroll = el('div', 'rf-thread');
  const col = scroll.appendChild(el('div', 'rf-col'));
  const q = current();
  if (board) {
    const all = board.questions;
    for (let r = 1; r <= board.round; r++) {
      const shown = all.filter((x) => x.round === r && (x.answer || saidTo(x.id) || x.replies.length || x.id === q?.id));
      if (!shown.length) continue;
      const head = col.appendChild(el('div', 'rf-roundhead'));
      head.appendChild(el('span', 'rf-roundn', `Round ${r}`));
      if (r === 1) head.appendChild(el('span', '', board.title));
      for (const x of shown) col.appendChild(turn(s, x, all.indexOf(x) + 1, all.length, x.id === q?.id));
    }
    if (board.finished) {
      const fin = col.appendChild(bubble('rf-fin'));
      fin.appendChild(el('span', 'rf-done', '✓'));
      const decided = all.filter((x) => x.answer).length;
      fin.appendChild(el('span', '', `Refine finished, ${decided} decision${decided === 1 ? '' : 's'}.`));
      if (board.finished.plan) {
        fin.append(' Plan in ');
        fin.appendChild(el('span', 'rf-path', board.finished.plan));
      }
    } else if (!q && !staged().length && !isStarting(s)) {
      col.appendChild(typing('Reading your answers'));
    }
  }
  if (!board) col.appendChild(startQuestion('refine'));
  if (isStarting(s)) {
    col.appendChild(mine(s.refine?.starting || 'the work in front of you', true, null)).querySelector('.rf-stat')?.remove();
    col.appendChild(typing('Preparing round 1'));
  }
  return scroll;
}

/* ---------- the bar ---------- */

function optionButton(/** @type {RefineQuestion} */ q, /** @type {number} */ i) {
  const c = q.options[i];
  const b = el('button', 'oqopt rf-opt' + (i === state.opt ? ' marked' : ''));
  b.type = 'button';
  b.appendChild(el('span', 'rf-k', String(i + 1)));
  b.appendChild(el('span', 'ol', c?.label ?? ''));
  b.appendChild(el('span', 'rf-rectag', q.recommended === i ? 'recommended' : ''));
  if (c?.detail) b.appendChild(el('span', 'od', c.detail));
  b.onclick = () => pick(q, i);
  // A click takes the answer, so the mouse needs another way to see what it looks like.
  b.onmouseenter = () => showFor(i);
  b.onmouseleave = () => showFor(state.opt);
  return b;
}

/** The last answer, in your own words. */
function ownAnswer(/** @type {RefineQuestion} */ q) {
  const i = q.options.length;
  const said = saidTo(q.id)?.text ?? '';
  const row = el('label', 'oqopt rf-opt rf-ownrow' + (i === state.opt ? ' marked' : ''));
  row.appendChild(el('span', 'rf-k', String(i + 1)));
  const area = /** @type {HTMLTextAreaElement} */ (row.appendChild(el('textarea', 'rf-own')));
  area.rows = 1;
  area.placeholder = 'something else, or a question back';
  area.setAttribute('aria-label', `Your own answer to ${q.id}`);
  area.value = q.options.some((o) => o.label === said) ? '' : said;
  // Marked by hand: a repaint waits while you type.
  area.onfocus = () => {
    state.opt = i;
    row.parentElement?.querySelector('.marked')?.classList.remove('marked');
    row.classList.add('marked');
    showFor(i);
  };
  area.onchange = () => saveOwn(q, area.value);
  area.onkeydown = (e) => {
    // The arrows still walk where they have nowhere to go in the words.
    const { value, selectionStart, selectionEnd } = area;
    const up = e.key === 'ArrowUp' && !value.slice(0, selectionStart).includes('\n');
    const down = e.key === 'ArrowDown' && !value.slice(selectionEnd).includes('\n');
    const side = !value && (e.key === 'ArrowLeft' || e.key === 'ArrowRight');
    if ((up || down || side) && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey && !e.isComposing) {
      e.preventDefault();
      area.blur();
      if (side) browse(e.key === 'ArrowLeft' ? -1 : 1);
      else mark(q, up ? i - 1 : 0);
      return;
    }
    if (!plainEnter(e)) return;
    e.preventDefault();
    const words = area.value.trim();
    area.blur();
    if (!words) return;
    saveOwn(q, words);
    select(nextUnanswered(q.id));
    paint();
  };
  return row;
}

/** Enter to finish, as in a chat box; Shift-Enter writes a second line. */
const plainEnter = (/** @type {KeyboardEvent} */ e) =>
  e.key === 'Enter' && !e.shiftKey && !e.isComposing && !e.ctrlKey && !e.metaKey;

/** Into the box for your own words, after what is there. */
function writeOwn() {
  const area = /** @type {HTMLTextAreaElement | null} */ ($('refinepane').querySelector('.rf-own'));
  area?.focus();
  area?.setSelectionRange(area.value.length, area.value.length);
}

/** Mark an answer; your own is marked by standing in its box. */
function mark(/** @type {RefineQuestion} */ q, /** @type {number} */ i) {
  state.opt = i;
  paint();
  if (i === q.options.length) writeOwn();
}

function bar(/** @type {SessionView} */ s, /** @type {RefineBoard | null} */ board) {
  const q = current();
  const n = staged().length;
  if (!q && !n) {
    if (isStarting(s) || (board && !board.finished)) return null;
    // No refine yet, or a finished one that keeps its thread: the bar starts one.
    return startBar(s, 'refine', board ? { placeholder: 'what do you want to refine next?', ok: 'New refinement' } : {});
  }
  const foot = el('div', 'rf-bar');
  if (q) {
    const opts = foot.appendChild(el('div', 'oqopts'));
    opts.setAttribute('role', 'listbox');
    opts.setAttribute('aria-label', 'answers');
    q.options.forEach((_, i) => opts.appendChild(optionButton(q, i)));
    opts.appendChild(ownAnswer(q));
  } else {
    foot.appendChild(el('div', 'rf-ready', 'All answered. Send them to the agent.'));
  }
  const row = foot.appendChild(el('div', 'rf-barrow'));
  const round = (board?.questions ?? []).filter((x) => x.round === board?.round);
  const segs = row.appendChild(el('div', 'rf-segs'));
  for (const x of round) {
    const it = saidTo(x.id);
    segs.appendChild(el('span', x.id === q?.id ? 'now' : x.answer || it?.state === 'sent' ? 'sent' : it ? 'staged' : ''));
  }
  const done = round.filter((x) => x.answer || saidTo(x.id)).length;
  row.appendChild(el('span', 'rf-count', `${done} of ${round.length} · ←→ question · ↑↓ ↩ answer`));
  row.appendChild(el('span', 'rf-sp'));
  const toDecide = openQuestions().filter((x) => !saidTo(x.id)).length;
  if (toDecide) {
    const rest = row.appendChild(el('button', 'head-btn', `Use recommended (${toDecide})`));
    rest.title = 'Pick the recommended answer for every question you have not answered yet';
    rest.onclick = () => useRecommended();
  }
  const go = /** @type {HTMLButtonElement} */ (row.appendChild(el('button', 'oqsend', n ? `Send ${n}` : 'Send')));
  go.dataset.submit = '';
  go.disabled = !n;
  go.onclick = () => { void send(); };
  return foot;
}

function paint() {
  const pane = $('refinepane');
  const s = currentSession();
  const up = isOpen() && !!s;
  pane.hidden = !up;
  if (!up || !s) {
    state.drawn = '';
    return;
  }
  // Something being typed keeps its box: a snapshot lands every few seconds, and a
  // rebuild would throw the half-written words away.
  // Nor while a button is held: the press that takes the focus from a box saves its
  // words, and a repaint between the press and the click would eat the click.
  if (state.pressed) return;
  // The topic box does not need it: `startbox.js` keeps its words, and holding still
  // for it would hide the refinement that its own Enter started.
  const typed = document.activeElement;
  if (pane.contains(typed) && typed?.tagName === 'TEXTAREA') return;
  const sig = JSON.stringify([s.id, s.refine?.starting, !!s.refine, state.board, state.items, state.sel, state.opt]);
  if (sig === state.drawn) return;
  state.drawn = sig;

  const board = state.board;
  const inTopic = !!typed && typed === topicIn(pane);
  if (!board && s.refine && !isStarting(s)) {
    pane.replaceChildren(el('div', 'rf-empty', 'Reading the refinement…'));
    return;
  }
  // The form is the whole pane, not the bar: `MOD Enter` looks up from the focus
  // for `data-form`, and the focus is on the pane or a box inside it.
  pane.dataset.form = '';
  const scroll = thread(s, board);
  const foot = bar(s, board);
  const slot = /** @type {HTMLElement | null} */ (scroll.querySelector('.rf-picslot'));
  const was = /** @type {HTMLElement | null} */ (pane.querySelector('.rf-thread'));
  if (slot && was) {
    keepIn(was, slot);
    pane.querySelector('.rf-bar')?.remove();
    if (foot) pane.appendChild(foot);
  } else {
    pane.replaceChildren(scroll, ...(foot ? [foot] : []));
  }
  showFor(state.opt);
  if (inTopic) (topicIn(pane) ?? pane).focus({ preventScroll: true });
  // Read from the bottom, like the terminal it covers.
  const shown = slot && was ? was : scroll;
  shown.scrollTop = shown.scrollHeight;
}

/** The pane's own keys, asked by `keymap` while it is open. Answers whether it
 *  took the key. */
export function key(/** @type {KeyboardEvent} */ e) {
  if (!isOpen()) return false;
  const typing = !!/** @type {HTMLElement} */ (e.target).closest?.('textarea, input');
  if (e.key === 'Escape') {
    // An empty box has nothing to keep, so one Esc is enough to leave.
    if (typing && /** @type {HTMLTextAreaElement} */ (e.target).value) /** @type {HTMLElement} */ (e.target).blur();
    else close();
    return true;
  }
  if (typing || e.ctrlKey || e.altKey || e.metaKey) return false;
  if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') { browse(e.key === 'ArrowLeft' ? -1 : 1); return true; }
  const q = current();
  if (!q) return false;
  // The options, and your own words after them.
  const n = q.options.length + 1;
  const take = (/** @type {number} */ i) => {
    if (i < q.options.length) pick(q, i);
    else writeOwn();
  };
  const own = state.opt === q.options.length;
  if (e.key === 'ArrowDown' || (e.key === 'j' && !own)) { mark(q, (state.opt + 1) % n); return true; }
  if (e.key === 'ArrowUp' || (e.key === 'k' && !own)) { mark(q, (state.opt + n - 1) % n); return true; }
  if (/^[1-7]$/.test(e.key) && Number(e.key) <= n) {
    take(Number(e.key) - 1);
    return true;
  }
  // Marked without standing in it, on a question whose own words you came back to:
  // any other key goes into the box, which has the focus by the time it is typed.
  if (own && e.key.length === 1) { writeOwn(); return false; }
  if (e.key === 'Enter' && !/** @type {HTMLElement} */ (e.target).closest?.('button')) {
    take(state.opt);
    return true;
  }
  return false;
}

// A PR or story the agent names, which `paintMarkdown` draws as a link.
$('refinepane').addEventListener('click', (e) => {
  const ref = /** @type {HTMLElement | null} */ (/** @type {HTMLElement} */ (e.target).closest('a.md-ref'))?.dataset.ref;
  if (ref && state.open) callOn(endpoint(state.open), '/api/open/ref', { ref }).catch((err) => toast(reason(err), true));
});
$('refinepane').addEventListener('pointerdown', () => { state.pressed = true; });
for (const up of ['pointerup', 'pointercancel']) {
  // After the click this ends in, which comes before any timer.
  window.addEventListener(up, () => setTimeout(() => {
    if (!state.pressed) return;
    state.pressed = false;
    paint();
  }));
}
