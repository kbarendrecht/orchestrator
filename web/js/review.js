// The Review tab: a pull request in chapters, one at a time.
//
// The board is the daemon's (`crate::review_tab`): the agent writes the chapters, the
// findings and the draft, and the code beside them is cut from the PR's own diff. Only
// where you are is kept here.
//
// **A chapter is walked in steps, and a step is one visual and one question** (`steps`):
// the diagram or the first block of code, more blocks when it does not fit in one, and
// then each finding beside its own lines. Next to a diagram the code waits until you ask.
//
// **Every step ends in the same box, above the footer**, and one press on a row in it goes
// on. The page above it is only read, and the footer holds no second way on.
//
// **Answering and asking are two places.** Pressing an answer in the box gives it. The
// line under it talks to the agent and leaves the question open, which it says before you
// type and beside what you sent.
//
// **Nothing goes to GitHub before Post**, on the last page, under the exact comments.
//
// Bare keys while it is up: ←→ a step back or on, a digit or Enter for a row of the box,
// ↑↓ to mark another row, PageUp and PageDown to scroll. Esc goes to the agent.

import { turnIn, foldPane, $, activeCheckout, callOn, checkoutOf, currentSession, EASE_OUT, stillMotion, el, getOn, icon, isArchived, isStopped, reason, safeHref, setSelected, snapshotFor, toast } from './core.js';
import { langFor, lineTokens, paintRanges } from './source.js';
import { chartEl } from './chart.js';
import { figureIn, fitAll, pictureFor, showAnswer } from './picture.js';
import * as Diff from './diff.js';
import * as FileView from './fileview.js';
import { bubble, mine, prose, typing } from './said.js';

/** @typedef {import('../snapshot').SessionView} SessionView */
/** @typedef {import('../snapshot').ReviewBoard} Board */
/** @typedef {import('../snapshot').ReviewFinding} Finding */
/** @typedef {import('../snapshot').ReviewQuestion} Question */
/** @typedef {import('../snapshot').ReviewVerdict} Verdict */
/** @typedef {import('../repo').FileDiff} FileDiff */

const state = {
  /** The session whose pane is up, or null for the terminal. */
  open: /** @type {string | null} */ (null),
  board: /** @type {Board | null} */ (null),
  /** What the snapshot said when the board was last read. */
  fetched: '',
  /** The answer marked in the card. */
  opt: 0,
  /** Which question the card was built for, so a new one starts on its own mark. */
  asked: /** @type {string | null} */ (null),
  /** The changes in no chapter are folded open, on the last page. */
  rest: false,
  /** You want another verdict than the one the draft is for. */
  again: false,
  /** The row you went to with the arrows, and what the box asked then. */
  row: { asks: '', label: '' },
};

/** @typedef {{ at: number, step: string, code: Set<number>, seen: Set<number>, more: Set<number>, heard: number, struck: Map<number, { dropped: boolean, at: number }>, on: number | null, fresh: boolean }} Place */

/** Where you are in each review: the page and the step on it, the pages whose code you
 *  asked for, the ones you have seen, the ones you unfolded the text of, and how many
 *  lines of the talk. `struck` is what you dropped or kept again and did not see happen
 *  yet, `on` the page you are done with while the next is not written. Page memory only:
 *  a reload starts at the first chapter, or at the end when you gave your verdict, and
 *  `fresh` is until the board says which. */
const places = /** @type {Map<string, Place>} */ (new Map());

/** The fewest lines of code a step shows, however small the window. */
const FEWEST = 4;
/** Text past this is folded to its first paragraph. */
const LONG = 320;

/** Each chapter's code. The commits are in the key, because they are what it is cut from. */
const codes = /** @type {Map<string, FileDiff[] | 'loading' | { error: string }>} */ (new Map());

let onClose = () => {};
/** The tabs live in refine.js, which imports this module. */
export function closed(/** @type {() => void} */ fn) { onClose = fn; }

export const isOpen = () => state.open !== null && state.open === currentSession()?.id;

const endpoint = (/** @type {string} */ id) => checkoutOf(id) ?? activeCheckout();

function place(/** @type {string} */ id) {
  let p = places.get(id);
  if (!p) places.set(id, p = { at: 0, step: '', code: new Set(), seen: new Set(), more: new Set(), heard: 0, struck: new Map(), on: null, fresh: true });
  return p;
}

export function open(/** @type {string} */ id) {
  state.open = id;
  state.board = null;
  state.fetched = '';
  state.asked = null;
  state.again = false;
  state.rest = false;
  $('reviewpane').replaceChildren();
  render();
  // Off the terminal, so a bare key reaches the pane and not the pty under it.
  $('reviewpane').focus({ preventScroll: true });
}

export function close() {
  if (state.open === null) return;
  state.open = null;
  $('reviewpane').hidden = true;
  onClose();
}

/** Whether a rule in the project of session `id` starts the next review when you finish one. */
const keepsReady = (/** @type {string} */ id) => !!snapshotFor(id)?.automations.rules.rules
  .some((r) => r.on && r.when.some((t) => !t.off && t.type === 'review.waiting'));

/** The reviews you pressed Post on here, until they are posted. */
const sent = /** @type {Set<string>} */ (new Set());

/** A posted review closes its own session, so what became of it is said outside the pane,
 *  and you go on with the next one when a rule keeps them ready. */
function tellPosted() {
  for (const id of sent) {
    const s = snapshotFor(id)?.sessions.find((x) => x.id === id);
    const url = s?.review?.posted;
    if (!s || url == null) continue;
    sent.delete(id);
    const at = endpoint(id);
    const see = () => { callOn(at, '/api/open', { url }).catch((e) => toast(reason(e), true)); };
    toast('review posted, its session closes', false, url ? { label: 'See it', run: see } : undefined);
    const next = keepsReady(id) && currentSession()?.id === id ? nextWalkthrough(id) : null;
    if (next) setSelected(next.id);
  }
}

/** Called with every snapshot. */
export function render() {
  tellPosted();
  const s = currentSession();
  if (state.open !== null && s?.id !== state.open) state.open = null;
  $('reviewpane').hidden = !isOpen();
  if (!isOpen() || !s) return;
  const sig = String(s.review?.version);
  if (sig !== state.fetched) {
    state.fetched = sig;
    void read(s.id);
  }
  paint();
}

async function read(/** @type {string} */ id) {
  try {
    const { board } = await getOn(endpoint(id), `/api/session/${id}/review`);
    if (state.open !== id || (state.board && board && board.version < state.board.version)) return;
    state.board = board;
    paint();
  } catch (e) {
    toast(`review: ${reason(e)}`, true);
  }
}

/** Say something to the daemon, and read the board it leaves. Answers whether it went. */
async function say(/** @type {Record<string, unknown>} */ body) {
  const id = state.open;
  if (!id) return false;
  try {
    await callOn(endpoint(id), `/api/session/${id}/review/say`, body);
  } catch (e) {
    toast(`review: ${reason(e)}`, true);
    return false;
  } finally {
    await read(id);
  }
  return true;
}

/* ---------- the pages ---------- */

const restAt = (/** @type {Board} */ b) => b.chapters.length;
const finishAt = (/** @type {Board} */ b) => b.chapters.length + 1;

/** The findings on a page. Those that name no chapter have one of their own. */
const findingsOn = (/** @type {Board} */ b, /** @type {number} */ at) =>
  (b.findings ?? []).filter((f) => (f.chapter ?? restAt(b)) === at);

function pages(/** @type {Board} */ b) {
  const out = b.chapters.map((_, i) => i);
  if (findingsOn(b, restAt(b)).length) out.push(restAt(b));
  // Also while the review runs: the last chapter has to lead somewhere.
  if (b.findings || b.complete) out.push(finishAt(b));
  return out;
}

const pageName = (/** @type {Board} */ b, /** @type {number} */ at) =>
  at === finishAt(b) ? 'Finish' : at === restAt(b) ? 'Other findings' : at === 0 && !b.again ? 'Intent' : b.chapters[at]?.title ?? '';

const openQuestion = () => state.board?.questions.find((q) => !q.answer) ?? null;

/** The steps of the page you are on, by name, and which one is up. */
function steps(/** @type {Board} */ b, /** @type {Place} */ me, /** @type {ReturnType<typeof codeFor>} */ code) {
  const c = b.chapters[me.at];
  const all = [];
  const drawnOne = !!(c?.show || c?.chart);
  if (drawnOne) all.push('look');
  if (c && (!drawnOne || me.code.has(me.at))) blocks(code, c, me).forEach((_, i) => all.push(`block:${i}`));
  // A chapter's words are a step of their own when nothing is drawn or read beside them.
  if (c && !all.length) all.push('look');
  for (const f of findingsOn(b, me.at)) all.push(`finding:${f.n}`);
  if (!all.length) all.push('page');
  // A window that grew has fewer blocks: the last one is where you were.
  if (me.step.startsWith('block:') && !all.includes(me.step)) me.step = all.filter((x) => x.startsWith('block:')).at(-1) ?? '';
  const i = me.step === 'last' ? all.length - 1 : Math.max(0, all.indexOf(me.step));
  return { all, i, up: all[i] ?? 'page' };
}

/* ---------- what fits ---------- */

/** Build something where it is not seen, as wide as it would be, and measure it. */
function measure(/** @type {Node[]} */ nodes) {
  const probe = /** @type {HTMLElement} */ ($('reviewpane').querySelector('.rv-probe'));
  probe.replaceChildren(...nodes);
  const { width, height } = probe.getBoundingClientRect();
  return { width, height, probe };
}

/** The height left for code under `above`. With the tallest box a chapter has, so a step
 *  does not get other lines when its box changes. */
function room(/** @type {Node[]} */ above, title = '') {
  const pane = $('reviewpane');
  const tall = (/** @type {string} */ name) => /** @type {HTMLElement | null} */ (pane.querySelector(name))?.offsetHeight ?? 0;
  const row = { label: 'x', press: () => {} };
  const box = measure([askBox(title || 'x', '', [row, row, row], true)]).height;
  // The body's own padding, the card's, and the gap over the code.
  return pane.clientHeight - tall('.rv-head') - tall('.rv-foot') - box - measure(above).height - 78;
}

/** What a file takes on screen: its frame, the gap between two hunks, one line, and each
 *  row as it is wrapped. Drawn and measured, because where a line breaks is the engine's. */
function sizes(/** @type {FileDiff} */ f) {
  const { height, probe } = measure([fileEl(f)]);
  const lines = [...probe.querySelectorAll('.rf-ln')].map((l) => l.getBoundingClientRect().height);
  const between = probe.querySelector('.rv-gap');
  const gap = between ? between.getBoundingClientRect().height + 2 * parseFloat(getComputedStyle(between).marginTop) : 0;
  const frame = height - lines.reduce((n, h) => n + h, 0) - gap * Math.max(0, f.hunks.length - 1);
  const rows = new Map(f.hunks.flatMap((h) => h.rows).map((r, i) => [r, lines[i] ?? 0]));
  probe.replaceChildren();
  return { frame, gap, one: Math.min(...lines), of: (/** @type {FileDiff['hunks'][0]['rows'][0]} */ r) => rows.get(r) ?? 0 };
}

const cutUp = /** @type {WeakMap<FileDiff[], { key: string, out: FileDiff[][] }>} */ (new WeakMap());

/** Beside this much of the room for code, a screenshot is worth its place. */
const SHOT = { part: 0.45, least: 90, most: 340 };
let shotRoom = { key: '', h: 0 };

/** How tall the chapter's screenshot is, and 0 when it has none or the window is too low,
 *  where only its caption stands and a press opens it.
 *  From the window and not from the image, so the code is cut before that has loaded, and
 *  it stays the same from one block to the next. */
function shotFor(/** @type {import('../snapshot').ReviewChapter} */ c, /** @type {Place} */ me) {
  if (!c.shot) return 0;
  const pane = $('reviewpane');
  const key = JSON.stringify([pane.clientWidth, pane.clientHeight, c.title, c.check, c.text, me.more.has(me.at)]);
  if (shotRoom.key !== key) {
    const free = room(words(c, me.at, false), c.check);
    const line = () => { const l = el('div', 'rf-ln'); l.append(el('span', 'rf-no', '1'), el('span', 'rf-src', 'x')); return l; };
    const code = measure([shotSay(c.shot.caption), codeBox('x', Array.from({ length: FEWEST }, line))]).height;
    const h = Math.round(Math.min(SHOT.most, free * SHOT.part, free - code - 24));
    shotRoom = { key, h: h < SHOT.least ? 0 : h };
  }
  return shotRoom.h;
}

/** A chapter's code in blocks that fit the window: one when it all does, and long hunks
 *  cut at an empty line where there is one. The first has the chapter's text over it. */
function blocks(/** @type {ReturnType<typeof codeFor>} */ code, /** @type {import('../snapshot').ReviewChapter} */ c, /** @type {Place} */ me) {
  if (!Array.isArray(code) || !code.length) return [];
  const pane = $('reviewpane');
  const under = !(c.show || c.chart);
  const key = JSON.stringify([pane.clientWidth, pane.clientHeight, c.title, c.check, under && c.text, me.more.has(me.at), c.shot]);
  const known = cutUp.get(code);
  if (known?.key === key) return known.out;
  const shot = shotFor(c, me);
  // Its caption, and the gaps around the two.
  const taken = c.shot ? shot + measure([shotSay(c.shot.caption)]).height + (shot ? 24 : 14) : 0;
  const later = room(words(c, me.at, true), c.check) - taken;
  const first = under ? room(words(c, me.at, false), c.check) - taken : later;
  const out = /** @type {FileDiff[][]} */ ([]);
  let left = 0;
  for (const f of code) {
    const { frame, gap, one, of } = sizes(f);
    const put = (/** @type {FileDiff['hunks']} */ hunks, /** @type {number} */ tall) => {
      const last = out.at(-1)?.at(-1);
      // Another file has its own frame, and another hunk a gap.
      const extra = last?.path === f.path ? gap : frame + 14;
      if (!out.length || tall + extra > left) {
        out.push([{ ...f, hunks }]);
        left = (out.length > 1 ? later : first) - frame - tall;
        return;
      }
      const block = /** @type {FileDiff[]} */ (out.at(-1));
      if (last?.path === f.path) block[block.length - 1] = { ...last, hunks: [...last.hunks, ...hunks] };
      else block.push({ ...f, hunks });
      left -= tall + extra;
    };
    if (!f.hunks.length) put([], 0);
    for (const h of f.hunks) {
      for (let from = 0; from < h.rows.length;) {
        const most = Math.max((out.length ? later : first) - frame, (c.shot ? 2 : FEWEST) * one);
        let [to, tall, empty] = [from, 0, 0];
        for (let r = h.rows[to]; r && (to === from || tall + of(r) <= most); r = h.rows[to]) {
          tall += of(r);
          to++;
          if (!r.text.trim() && tall > most / 2) empty = to;
        }
        if (to < h.rows.length && empty) to = empty;
        const rows = h.rows.slice(from, to);
        put([{ ...h, rows }], rows.reduce((n, r) => n + of(r), 0));
        from = to;
      }
    }
  }
  cutUp.set(code, { key, out });
  return out;
}

/** The lines around a finding, as many as fit under it. */
function around(/** @type {ReturnType<typeof codeFor>} */ code, /** @type {Finding} */ f, /** @type {Node[]} */ above) {
  if (!Array.isArray(code)) return code;
  const at = Number(/:(\d+)[^:]*$/.exec(f.at)?.[1] ?? 0);
  const most = room(above);
  for (const file of code) {
    for (const h of file.hunks) {
      const mid = h.rows.findIndex((r) => (r.new ?? r.old) === at);
      if (mid < 0) continue;
      let [from, to] = [mid, mid + 1];
      const { frame, one, of } = sizes({ ...file, hunks: [h] });
      let left = Math.max(most - frame, FEWEST * one) - (h.rows[mid] ? of(h.rows[mid]) : 0);
      for (let grew = true; grew;) {
        grew = false;
        for (const next of [from - 1, to]) {
          const r = h.rows[next];
          if (!r || of(r) > left) continue;
          left -= of(r);
          if (next < from) from = next; else to = next + 1;
          grew = true;
        }
      }
      return [{ ...file, hunks: [{ ...h, rows: h.rows.slice(from, to) }] }];
    }
  }
  return code;
}

/** Which way the page being drawn was turned: on, back, or not at all. */
let turning = 0;

/** `by` is the way you went; a jump works it out from the two pages. */
function turnTo(/** @type {number} */ at, step = '', by = 0) {
  if (!state.open) return;
  const me = place(state.open);
  const order = state.board ? pages(state.board) : [];
  turning = by || Math.sign(order.indexOf(at) - order.indexOf(me.at)) || (step ? 1 : -1);
  Object.assign(me, { at, step, on: null });
  // Entered anew, a chapter shows its diagram and not the code you once asked for.
  if (!step) me.code.delete(at);
  try { paint(); } finally { turning = 0; }
  $('reviewpane').focus({ preventScroll: true });
}

/** One step on or back, and past the last one the next page. `past` skips the code that
 *  is left. */
function go(/** @type {1 | -1} */ by, past = false) {
  const { open: id, board: b } = state;
  if (!id || !b?.chapters.length) return;
  const me = place(id);
  const { all, i } = steps(b, me, codeFor(id, b, me.at));
  let to = i + by;
  while (past && all[to]?.startsWith('block:')) to++;
  const step = all[to];
  if (step) { turnTo(me.at, step, by); return; }
  const page = pages(b)[pages(b).indexOf(me.at) + by];
  if (page !== undefined) turnTo(page, by < 0 ? 'last' : '', by);
}

/* ---------- drawing ---------- */

/** One part of the pane, rebuilt only when what it shows changed. The box you type in
 *  is a part of its own, so nothing that lands rebuilds it. */
function part(/** @type {string} */ name, /** @type {unknown} */ shows, /** @type {() => Node[]} */ build) {
  const box = /** @type {HTMLElement} */ ($('reviewpane').querySelector(`.${name}`));
  const sig = JSON.stringify(shows);
  if (box.dataset.sig === sig) return false;
  box.dataset.sig = sig;
  const nodes = build();
  box.hidden = !nodes.length;
  box.replaceChildren(...nodes);
  if (turning && nodes.length && ['rv-say', 'rv-look', 'rv-more'].includes(name)) turnPart(box);
  return true;
}

/** Paint, with one part going to its new height instead of jumping there: you asked for
 *  more of it, and what is under it has to be seen to move down. */
function opens(/** @type {string} */ name) {
  const box = /** @type {HTMLElement | null} */ ($('reviewpane').querySelector(`.${name}`));
  if (box && isOpen()) foldPane(box, paint);
  else paint();
}

/** A page that was turned comes in from the side it lies on. Only the parts that
 *  changed: the title stays put from one step of a chapter to the next. Code and
 *  pictures fade in where they stand, because a wall of code that moves is hard to
 *  start reading. */
function turnPart(/** @type {HTMLElement} */ box) {
  const stands = box.classList.contains('rv-look') || box.querySelector('.ln, iframe');
  turnIn(box, stands ? 0 : turning * 24);
}

function paint() {
  const s = currentSession();
  const pane = $('reviewpane');
  if (!isOpen() || !s) return;
  if (!pane.firstChild) {
    for (const name of ['rv-head', 'rv-body', 'rv-card']) pane.appendChild(el('div', name));
    // The picture is a part of its own: a frame that is moved or rebuilt loads again.
    const col = el('div', 'rv-col');
    for (const name of ['rv-say', 'rv-look', 'rv-more', 'rv-talk', 'rv-wait', 'rv-probe']) col.appendChild(el('div', name));
    pane.querySelector('.rv-body')?.appendChild(col);
    const foot = pane.appendChild(el('div', 'rv-foot'));
    foot.append(el('div', 'rv-back'), askStrip(s.id));
  }
  const b = state.board;
  const me = place(s.id);
  if (b?.chapters.length) {
    if (me.fresh && (b.verdict || b.posted)) me.at = finishAt(b);
    me.fresh = false;
    // The last two pages can go away again, when the agent writes the chapters anew.
    if (!pages(b).includes(me.at)) Object.assign(me, { at: 0, step: '' });
    // The page you waited for is there. Not under a message you are typing about this one.
    const next = pages(b)[pages(b).indexOf(me.at) + 1];
    if (me.on === me.at && next !== undefined && !(/** @type {HTMLInputElement} */ (pane.querySelector('.rv-ask input')).value)) {
      Object.assign(me, { at: next, step: '', on: null });
    }
    me.seen.add(me.at);
  }
  // What no chapter names is read once you ask for it, on the last page.
  const from = !b ? 0 : me.at === finishAt(b) && state.rest ? restAt(b) : me.at;
  const code = b?.chapters.length && me.at !== restAt(b) ? codeFor(s.id, b, from) : null;
  const size = [pane.clientWidth, pane.clientHeight];
  const walk = b?.chapters.length ? steps(b, me, code) : { all: ['page'], i: 0, up: 'page' };
  // A read that lands moves you nowhere: the step has its name from here on. Nor does
  // coming back to the session, before its board is read again.
  if (b && code !== 'loading') me.step = walk.up;
  const f = b ? findingAt(b, me.at, walk.up) : null;
  const block = walk.up.startsWith('block:') ? Number(walk.up.slice(6)) : null;

  part('rv-head', [b?.chapters.map((c) => c.title), b?.complete, b?.rest_files, b?.findings, b?.chat.length, me.at, [...me.seen], me.heard, walk],
    () => (b?.chapters.length ? head(b, me, walk) : []));

  const scroll = /** @type {HTMLElement} */ (pane.querySelector('.rv-body'));
  // On the step it was asked on; one that is gone leaves its talk to the first.
  const talk = b?.chat.filter((l) => l.page === me.at && stepOf(l, walk) === walk.up) ?? [];
  const page = `${me.at} ${walk.up}`;
  const was = { page: scroll.dataset.page, top: scroll.scrollTop };
  const c = b?.chapters[me.at] ?? null;
  // The words stand on the first step; after it the title is enough to know where you are.
  const brief = walk.i > 0 && !!c;
  part('rv-say', [me.at, c, b?.again, brief, !!f, me.more.has(me.at)], () => (c || f ? words(c, me.at, brief) : []));
  const drawnOne = walk.up === 'look' && (c?.show || c?.chart) ? c : null;
  const shot = c?.shot && (block !== null || walk.up === 'look') ? c.shot : null;
  const high = c && shot ? shotFor(c, me) : 0;
  part('rv-look', drawnOne ? [s.id, b?.head, me.at, drawnOne] : shot && [s.id, b?.head, me.at, shot, high, size[0]],
    () => (drawnOne ? look(s, me.at, drawnOne) : shot ? [high ? shotEl(s.id, me.at, shot, high) : shotFold(s.id, me.at, shot)] : []));
  const beside = b && f ? codeFor(s.id, b, me.at, f) : null;
  const live = [s.alive, s.state.state, s.queue.waiting, s.queue.sent, keepsReady(s.id)];
  part('rv-more', [b && { ...b, chat: 0, version: 0, questions: 0 }, page, code, beside, size, b?.chapters.length ? 0 : live, me.more.has(me.at), state.again, state.rest], () => {
    if (!b?.chapters.length) return [b ? waitingForOne(s) : el('div', 'rf-empty', 'Reading the review…')];
    const col = el('div');
    if (me.at === finishAt(b)) finish(col, b, code);
    else if (f) { col.appendChild(findingEl(f)); codeEls(col, around(beside, f, [...words(c, me.at, brief), findingEl(f, true)])); }
    else if (block !== null) codeEls(col, c ? blocks(code, c, me)[block] ?? null : null);
    else if (!c?.show && !c?.chart) codeEls(col, code);
    return [...col.childNodes];
  });
  const more = said(s, page, talk);
  part('rv-wait', [talk.at(-1)?.mine, live], () => {
    if (!talk.at(-1)?.mine || !s.alive) return [];
    if (s.queue.sent) return [el('div', 'rv-quiet', 'The agent is busy, and reads this when it is done.')];
    return s.queue.waiting ? [] : [typing('Answering')];
  });
  scroll.dataset.page = page;
  if (was.page !== page) scroll.scrollTop = 0;
  else {
    scroll.scrollTop = was.top;
    // An answer is read from its start, and yours only has to be seen.
    if (more) pane.querySelector('.rv-talk')?.lastElementChild?.scrollIntoView({ block: talk.at(-1)?.mine ? 'nearest' : 'start' });
  }
  if (b) me.heard = Math.max(me.heard, b.chat.reduce((n, l, i) => (l.page === me.at && stepOf(l, walk) === walk.up ? i + 1 : n), 0));

  const q = openQuestion();
  if (q && q.id !== state.asked) {
    state.asked = q.id;
    state.opt = q.recommended ?? 0;
  }
  // Of the board only what the box shows: a chat line must not take your own words with it.
  part('rv-card', q ? [q] : [asksInTerminal(s), page, walk, f, rows(code), me.on, state.again, live.at(-1), b?.chapters.map((c) => [c.title, c.check]), b?.complete,
    b?.findings?.length ?? null, b?.verdict, b?.draft?.rev, b?.approved, b?.posted], () => asked(s, b, me, walk, code));
  // The row you went to with the arrows, while the box still asks the same.
  const asks = q ? '' : `${page} ${b?.draft?.rev ?? ''}`;
  if (state.row.asks !== asks) state.row = { asks, label: '' };
  if (state.row.label) markRow(boxRows().find((o) => rowName(o) === state.row.label));
  markAnswer();
  const back = me.at > 0 || walk.i > 0;
  fitAll();
  part('rv-back', b?.chapters.length ? [back] : null, () => [backButton(back)]);
  const input = /** @type {HTMLInputElement} */ (pane.querySelector('.rv-ask input'));
  input.placeholder = q ? 'Ask the agent something, the question above stays open' : 'Ask the agent something about this page';
}

/** The step a line of the talk is on. */
const stepOf = (/** @type {import('../snapshot').ReviewLine} */ l, /** @type {ReturnType<typeof steps>} */ walk) =>
  (walk.all.includes(l.step) ? l.step : walk.all[0]);

/** The finding a step is about. */
const findingAt = (/** @type {Board} */ b, /** @type {number} */ at, /** @type {string} */ up) =>
  findingsOn(b, at).find((f) => up === `finding:${f.n}`) ?? null;

const rows = (/** @type {ReturnType<typeof codeFor>} */ code) =>
  (Array.isArray(code) ? code : []).reduce((n, f) => n + f.hunks.reduce((m, h) => m + h.rows.length, 0), 0);

function head(/** @type {Board} */ b, /** @type {Place} */ me, /** @type {ReturnType<typeof steps>} */ walk) {
  const all = pages(b);
  const bar = el('div', 'rv-steps');
  for (const at of all) {
    const step = bar.appendChild(el('button', 'rv-step'));
    step.type = 'button';
    step.classList.toggle('now', at === me.at);
    step.classList.toggle('seen', me.seen.has(at));
    // Something to look at on a page you are not on: an answer, or a finding.
    const answered = b.chat.find((l, i) => l.page === at && !l.mine && i >= me.heard && (at !== me.at || stepOf(l, walk) !== walk.up));
    step.classList.toggle('news', !!answered || (at !== me.at && (!me.seen.has(at) && findingsOn(b, at).length > 0)));
    step.title = pageName(b, at);
    step.setAttribute('aria-label', pageName(b, at));
    step.onclick = () => turnTo(at, answered?.step);
  }
  const n = b.chapters.length - 1;
  const soFar = b.complete ? '' : ' so far';
  const cut = walk.all.filter((x) => x.startsWith('block:'));
  const found = findingsOn(b, me.at);
  const f = findingAt(b, me.at, walk.up);
  const words = [
    me.at > n || (me.at === 0 && !b.again) ? pageName(b, me.at)
      : b.again ? `Since your last review, ${me.at + 1} of ${n + 1}${soFar}` : `Chapter ${me.at} of ${n}${soFar}`,
    f ? `finding ${found.indexOf(f) + 1} of ${found.length}` : cut.length > 1 && walk.up !== 'look' ? `code ${cut.indexOf(walk.up) + 1} of ${cut.length}` : '',
    b.complete && !b.findings ? 'the review is still running' : '',
  ];
  return [bar, el('span', 'rv-where', words.filter(Boolean).join(' · '))];
}

/** Back is the one step without a row in the box. */
function backButton(/** @type {boolean} */ on) {
  const back = el('button', 'opbtn ghost', 'Back');
  back.type = 'button';
  back.disabled = !on;
  back.onclick = () => go(-1);
  return back;
}

/** The talk of a step. Lines are only ever added to what is there, because a diagram in one
 *  loads again when it is moved. Answers whether one was. */
function said(/** @type {SessionView} */ s, /** @type {string} */ page, /** @type {import('../snapshot').ReviewLine[]} */ talk) {
  const box = /** @type {HTMLElement} */ ($('reviewpane').querySelector('.rv-talk'));
  if (box.dataset.page !== page || box.childElementCount > talk.length) box.replaceChildren();
  const same = box.dataset.page === page;
  box.dataset.page = page;
  const fresh = talk.slice(box.childElementCount);
  for (const l of fresh) box.appendChild(lineEl(s, l));
  box.hidden = !talk.length;
  return same && fresh.length > 0;
}

function lineEl(/** @type {SessionView} */ s, /** @type {import('../snapshot').ReviewLine} */ l) {
  if (l.mine) {
    const box = mine(l.text, true, null);
    const stat = box.querySelector('.rf-stat');
    if (stat) stat.textContent = l.aside ? 'asked, not an answer' : 'asked';
    return box;
  }
  const box = bubble(l.show || l.chart ? 'full' : '');
  box.appendChild(prose(l.text));
  if (l.chart) box.appendChild(chartEl({ options: [] }, l.chart));
  else if (l.show) box.appendChild(figureIn(s, l.show));
  return box;
}

/** Before the first chapter. An agent that stopped will not write one, so that is said
 *  rather than left spinning. */
function waitingForOne(/** @type {SessionView} */ s) {
  if (s.alive && s.state.state !== 'your_turn') return typing('Reading the pull request');
  const box = el('div', 'rv-quiet');
  box.append(s.alive ? 'The agent stopped before the first chapter. ' : 'This session is not running. ', toAgent());
  return box;
}

function toAgent() {
  const go = el('button', 'opbtn ghost', 'Go to the agent');
  go.type = 'button';
  go.onclick = close;
  return go;
}

/** A page's own words: its title and text, and on the intent the change and its choices.
 *  `brief` is the title alone. */
function words(/** @type {import('../snapshot').ReviewChapter | null} */ c, /** @type {number} */ at, /** @type {boolean} */ brief) {
  const col = el('div');
  const title = col.appendChild(el('h2', 'rv-title'));
  const again = !!state.board?.again;
  if (c && (at || again)) title.appendChild(el('span', 'rv-n', String(again ? at + 1 : at)));
  title.append(c?.title ?? 'Findings outside the chapters');
  if (brief) return [...col.childNodes];
  if (c?.text) {
    const me = place(state.open ?? '');
    const [first = '', ...others] = c.text.split(/\n\s*\n/);
    const folded = c.text.length > LONG && others.length > 0 && !first.includes('```') && !me.more.has(at);
    const said = col.appendChild(prose(folded ? first : c.text));
    if (!at && !again) said.classList.add('rv-lead');
    if (folded) {
      const more = col.appendChild(el('button', 'rv-fold', 'Read more'));
      more.type = 'button';
      more.onclick = () => { me.more.add(at); opens('rv-say'); };
    }
  }
  if (c?.before && c.now) {
    const box = col.appendChild(el('div', 'rv-shift'));
    for (const [name, words] of /** @type {const} */ ([['Before', c.before], ['Now', c.now]])) {
      const side = box.appendChild(el('div', 'rv-side'));
      side.appendChild(el('div', name === 'Now' ? 'rv-sidename now' : 'rv-sidename', name));
      side.appendChild(prose(words));
    }
  }
  if (c?.choices.length) {
    const list = col.appendChild(el('div', 'rv-choices'));
    list.appendChild(el('div', 'rv-quiet', 'Choices you could disagree with'));
    for (const o of c.choices) {
      const one = list.appendChild(el('div', 'rv-choice'));
      one.appendChild(el('div', 'rv-findname', o.label));
      if (o.detail) one.appendChild(el('div', 'rv-reason', o.detail));
    }
  }
  return [...col.childNodes];
}

/** The height a diagram may take: what the page's words leave of it. */
function pictureRoom() {
  const pane = $('reviewpane');
  const tall = (/** @type {string} */ name) => /** @type {HTMLElement | null} */ (pane.querySelector(name))?.scrollHeight ?? 0;
  // The words by their full height, which they are still opening to after "Read more".
  // The body's padding, the gap over the card and its border.
  return Math.max(140, (pane.querySelector('.rv-body')?.clientHeight ?? 0) - tall('.rv-say') - 56);
}

/** The chapter's one visual: the agent's diagram, or a chart from its numbers. */
function look(/** @type {SessionView} */ s, /** @type {number} */ at, /** @type {import('../snapshot').ReviewChapter} */ c) {
  if (c.chart) return [chartEl({ options: [] }, c.chart)];
  const picture = pictureFor(s, { id: `chapter ${at}`, round: 0, show: null, focus: null, options: [{ show: c.show }] }, pictureRoom);
  showAnswer(0);
  return picture ? [picture] : [];
}

const shotSay = (/** @type {string} */ caption) => el('div', 'rv-quiet', caption);

/** How far a screenshot may be blown up, and the room around the part it is about. */
const ZOOM = 1.25;
const AROUND = 48;

/** Where the code is seen: the part of the screenshot it is about, with a line around it.
 *  A press shows the whole image, and another the part again. */
function shotEl(/** @type {string} */ id, /** @type {number} */ at, /** @type {import('../snapshot').ReviewShot} */ shot, /** @type {number} */ high) {
  const col = el('div', 'rv-shotcol');
  const box = col.appendChild(el('button', 'rv-shot'));
  box.type = 'button';
  box.setAttribute('aria-pressed', 'false');
  box.setAttribute('aria-label', `Show the whole screenshot: ${shot.caption}`);
  box.style.height = `${high}px`;
  const img = /** @type {HTMLImageElement} */ (box.appendChild(el('img')));
  const spot = box.appendChild(el('span', 'rv-spot'));
  img.alt = shot.caption;
  img.draggable = false;
  const fit = () => {
    const [W, H] = [img.naturalWidth, img.naturalHeight];
    const width = box.clientWidth;
    if (!W || !H || !width) return;
    const whole = box.getAttribute('aria-pressed') === 'true';
    const [x, y, w, h] = (shot.area ?? [0, 0, 100, 100]).map((n, i) => (n / 100) * (i % 2 ? H : W));
    // Never narrower than the box, so the part has the screen around it and no empty edge.
    const zoom = whole || !shot.area ? width / W
      : Math.max(width / W, Math.min(ZOOM, (width - 2 * AROUND) / (w ?? W), (high - 2 * AROUND) / (h ?? H)));
    const tall = whole ? H * zoom : Math.min(high, H * zoom);
    const keep = (/** @type {number} */ want, /** @type {number} */ most) => Math.max(0, Math.min(want, most));
    const left = whole ? 0 : keep(((x ?? 0) + (w ?? W) / 2) * zoom - width / 2, W * zoom - width);
    const top = whole || !shot.area ? 0 : keep(((y ?? 0) + (h ?? H) / 2) * zoom - tall / 2, H * zoom - tall);
    box.style.height = `${tall}px`;
    img.style.width = `${W * zoom}px`;
    img.style.transform = `translate(${-left}px, ${-top}px)`;
    spot.hidden = !shot.area;
    Object.assign(spot.style, {
      left: `${(x ?? 0) * zoom - left}px`, top: `${(y ?? 0) * zoom - top}px`,
      width: `${(w ?? 0) * zoom}px`, height: `${(h ?? 0) * zoom}px`,
    });
    box.dataset.loaded = '1';
  };
  img.onload = fit;
  img.onerror = () => { box.replaceWith(shotSay('The screenshot could not be read.')); };
  box.onclick = () => {
    box.setAttribute('aria-pressed', String(box.getAttribute('aria-pressed') !== 'true'));
    fit();
    $('reviewpane').focus({ preventScroll: true });
  };
  // The name is in it, so another image is not the one the webview still has.
  img.src = `${endpoint(id).base}/api/session/${id}/review/shot?chapter=${at}&of=${encodeURIComponent(shot.show)}`;
  col.appendChild(shotSay(shot.caption));
  return col;
}

/** The screenshot in a window too low for it and the code: asked for, it takes its room. */
function shotFold(/** @type {string} */ id, /** @type {number} */ at, /** @type {import('../snapshot').ReviewShot} */ shot) {
  const b = el('button', 'rv-fold', shot.caption);
  b.type = 'button';
  b.title = 'Show the screenshot';
  b.onclick = () => { b.replaceWith(shotEl(id, at, shot, SHOT.least * 2)); $('reviewpane').focus({ preventScroll: true }); };
  return b;
}

function codeEls(/** @type {HTMLElement} */ col, /** @type {ReturnType<typeof codeFor>} */ code) {
  if (code === 'loading') col.appendChild(el('div', 'rv-quiet', 'Reading the code…'));
  else if (code && 'error' in code) col.appendChild(el('div', 'rv-quiet', `Could not read the code: ${code.error}`));
  else for (const f of code ?? []) col.appendChild(fileEl(f));
}

/** The code of a chapter, or the lines around a finding: what is known of it now, and a
 *  read when nothing is. */
function codeFor(/** @type {string} */ id, /** @type {Board} */ b, /** @type {number} */ at, /** @type {Finding | null} */ f = null) {
  const rest = at === restAt(b);
  if (f ? !f.at : at > restAt(b) || (rest ? !b.rest_files : !b.chapters[at]?.places.length)) return null;
  const key = JSON.stringify([id, b.base, b.head, f ? [f.n, f.at] : rest ? b.chapters.map((c) => c.places) : b.chapters[at]?.places, rest]);
  const known = codes.get(key);
  if (known) return known;
  codes.set(key, 'loading');
  getOn(endpoint(id), `/api/session/${id}/review/code?chapter=${at}${f ? `&finding=${f.n}` : ''}`).then(
    (files) => { codes.set(key, files); },
    (e) => { codes.set(key, { error: reason(e) }); },
  ).finally(() => (rest && state.rest ? opens('rv-more') : paint()));
  return /** @type {const} */ ('loading');
}

/** A file's lines in their frame. */
function codeBox(/** @type {string} */ path, /** @type {Node[]} */ lines) {
  const box = el('div', 'rf-code numbered');
  box.appendChild(el('div', 'rf-codehead')).appendChild(el('span', 'rf-codepath', path));
  box.appendChild(el('div', 'rf-codebody')).append(...lines);
  return box;
}

/** The indent every line shares, which says nothing once the lines stand on their own. */
function shared(/** @type {FileDiff} */ f) {
  const indents = f.hunks.flatMap((h) => h.rows).filter((r) => r.text.trim()).map((r) => /^\s*/.exec(r.text)?.[0] ?? '');
  let by = indents[0] ?? '';
  for (const i of indents) while (!i.startsWith(by)) by = by.slice(0, -1);
  return by.length;
}

function fileEl(/** @type {FileDiff} */ f) {
  const lines = el('div', 'rv-lines');
  if (!f.hunks.length) {
    const why = f.binary ? 'A binary file.' : f.truncated ? 'Generated or very long; it is on the PR.' : 'Moved or renamed, with no other change.';
    lines.appendChild(el('div', 'rv-quiet', why));
  }
  const lang = langFor(f.path);
  const cut = shared(f);
  f.hunks.forEach((h, i) => {
    if (i) lines.appendChild(el('div', 'rv-gap'));
    const toks = lineTokens(h.rows.map((r) => r.text.slice(cut)).join('\n'), lang);
    h.rows.forEach((r, j) => {
      const row = lines.appendChild(el('div', `rf-ln ${r.kind}`));
      row.appendChild(el('span', 'rf-no', String(r.new ?? r.old ?? '')));
      const text = r.text.slice(cut);
      const src = row.appendChild(paintRanges(el('span', 'rf-src'), text, toks[j] ?? []));
      // What a long line wraps to starts a step further in than the line itself. In whole
      // tabs, so the line's own tabs keep their stops.
      const indent = (/^\s*/.exec(text)?.[0] ?? '').replaceAll('\t', '    ').length;
      src.style.setProperty('--hang', `${Math.ceil(indent / 4) * 4 + 4}ch`);
    });
  });
  return codeBox(f.path, [lines]);
}

/** How long the line through a dropped finding takes, in ms. */
const STRIKE_MS = 260;

/** A finding's name, with the line through it when it is dropped.
 *
 *  **The line is drawn the first time you see it, not when you press Drop**: the
 *  press goes on to the next step at once, so the finding has left the screen by
 *  then. `at` is when it was first drawn, so a board that lands meanwhile and
 *  builds the page again goes on from there. `measured` is the copy `around` builds
 *  to see how tall it is, and nobody sees that one. */
function nameOf(/** @type {Finding} */ f, measured = false) {
  const box = el('span', 'rv-findname');
  const name = box.appendChild(el('span', null, `${f.n}. ${f.title}`));
  const struck = place(state.open ?? '').struck;
  const due = struck.get(f.n);
  // The board has not heard of the press yet, so this is still the old state.
  if (measured || !due || due.dropped !== f.dropped) return box;
  if (!due.at) due.at = performance.now();
  // After the page has turned: a line drawn while its own row slides in is not seen.
  const past = performance.now() - due.at - 160;
  if (past >= STRIKE_MS || stillMotion()) { struck.delete(f.n); return box; }
  const line = (/** @type {boolean} */ on) => ({ backgroundSize: `${on ? 100 : 0}% 1px` });
  name.classList.add('striking');
  const run = name.animate([line(!f.dropped), line(f.dropped)], { duration: STRIKE_MS, delay: 160, easing: EASE_OUT, fill: 'both' });
  run.currentTime = past + 160;
  run.finished.catch(() => {}).finally(() => {
    name.classList.remove('striking');
    run.cancel();
    if (struck.get(f.n) === due) struck.delete(f.n);
  });
  return box;
}

/** A finding as you read it. What you do with it is asked in the box at the bottom. */
function findingEl(/** @type {Finding} */ f, measured = false) {
  const box = el('div', 'rv-find');
  box.classList.toggle('dropped', f.dropped);
  const top = box.appendChild(el('div', 'rv-findhead'));
  top.appendChild(el('span', f.critical ? 'rv-sev bad' : 'rv-sev', f.critical ? 'Critical' : 'Advisory'));
  top.appendChild(nameOf(f, measured));
  if (f.at) box.appendChild(el('div', 'rv-at', f.at));
  if (f.text) box.appendChild(prose(f.text));
  if (f.decided) top.appendChild(el('span', 'rv-quiet', f.dropped ? 'you dropped it' : 'you kept it'));
  return box;
}

/* ---------- the last page ---------- */

const VERDICTS = /** @type {[Verdict, string, string][]} */ ([
  ['COMMENT', 'Comment', 'The comments, with no verdict.'],
  ['REQUEST_CHANGES', 'Request changes', 'It should not merge like this.'],
  ['APPROVE', 'Approve', 'It can merge, with the comments you kept.'],
]);

function finish(/** @type {HTMLElement} */ col, /** @type {Board} */ b, /** @type {ReturnType<typeof codeFor>} */ code) {
  const all = b.findings ?? [];
  const kept = all.filter((f) => !f.dropped).length;
  col.appendChild(el('h2', 'rv-title', b.posted ? 'Posted' : b.findings ? 'Finish the review' : 'The review is still running'));
  col.appendChild(el('div', 'rv-quiet', !b.findings ? 'What it finds is listed here, and shown in the chapter it is about.' : !all.length ? 'The review found nothing.'
    : `${kept} of ${all.length} finding${all.length === 1 ? '' : 's'} go${kept === 1 ? 'es' : ''} in.`));
  const list = el('div', 'rv-list');
  for (const f of all) {
    const row = list.appendChild(el('button', f.dropped ? 'rv-listrow dropped' : 'rv-listrow'));
    row.type = 'button';
    row.appendChild(el('span', f.critical ? 'rv-sev bad' : 'rv-sev', f.critical ? 'Critical' : 'Advisory'));
    row.appendChild(nameOf(f));
    row.appendChild(el('span', 'rv-quiet', f.dropped ? 'dropped' : ''));
    row.onclick = () => turnTo(f.chapter ?? restAt(b), `finding:${f.n}`);
  }
  if (all.length) col.appendChild(list);
  if (b.rest_files) col.appendChild(leftOver(b, code));

  if (b.posted) {
    if (b.posted.url) {
      const a = col.appendChild(el('a', 'rv-link', 'See it on the pull request'));
      a.href = safeHref(b.posted.url);
      a.target = '_blank';
      a.rel = 'noreferrer';
    }
  } else if (b.draft && !state.again) draft(col, b, b.draft);
}

/** Finished with this PR: close it, and on to the next. */
function done(/** @type {SessionView} */ s) {
  void once(async () => {
    // On to the next one first: once this one is gone, the app picks a session itself.
    const next = nextWalkthrough(s.id);
    const closing = callOn(endpoint(s.id), `/api/session/${s.id}/review/done`, {});
    if (next) setSelected(next.id);
    try {
      await closing;
      toast('closed; the next one is being prepared');
    } catch (e) {
      toast(`review: ${reason(e)}`, true);
    }
  });
}

/** The walkthrough to go on with: the one that has been ready the longest. Without one,
 *  closing lands you where closing any session does. */
function nextWalkthrough(/** @type {string} */ id) {
  const ready = (snapshotFor(id)?.sessions ?? []).filter((x) => x.review && x.review.posted == null && x.id !== id && !isArchived(x) && !isStopped(x));
  // `created_ms` is an age.
  return ready.sort((x, y) => y.created_ms - x.created_ms)[0];
}

/** The changes no chapter names, folded: mostly imports and renames, and the one place
 *  that shows it when the agent left out something that matters. */
function leftOver(/** @type {Board} */ b, /** @type {ReturnType<typeof codeFor>} */ code) {
  const box = el('div', 'rv-over');
  const n = b.rest_files;
  const fold = box.appendChild(el('button', 'rv-fold', `${n} file${n === 1 ? ' has' : 's have'} changes no chapter mentions`));
  fold.type = 'button';
  fold.setAttribute('aria-expanded', String(state.rest));
  fold.prepend(icon('', 1.5, state.rest ? 'M4 6l4 4 4-4' : 'M6 4l4 4-4 4'));
  fold.onclick = () => { state.rest = !state.rest; opens('rv-more'); };
  if (state.rest) {
    if (b.rest) box.appendChild(prose(b.rest));
    codeEls(box, code);
  }
  return box;
}

function draft(/** @type {HTMLElement} */ col, /** @type {Board} */ b, /** @type {import('../snapshot').ReviewDraft} */ d) {
  const says = VERDICTS.find(([v]) => v === b.verdict)?.[1] ?? '';
  const box = col.appendChild(el('div', 'rv-draft'));
  const said = (/** @type {string} */ name, /** @type {string} */ body) => {
    const one = box.appendChild(el('div', 'rv-comment'));
    one.appendChild(el('div', 'rv-at', name));
    if (body) one.appendChild(prose(body));
  };
  said(`${says} · the review itself`, d.body || '*No text.*');
  for (const c of d.comments) said(`${c.path}:${c.line}${c.old ? ' (removed line)' : ''}`, c.body);
  for (const r of d.replies) said(`Reply to ${r.to}${r.resolve ? ', and resolve it' : ''}`, r.body);
}

/* ---------- the box at the bottom, and the line under it that answers nothing ---------- */

/** The agent asks in its own terminal, which this pane covers. */
const asksInTerminal = (/** @type {SessionView} */ s) =>
  s.state.state === 'your_turn' && !s.interaction && (s.state.reason === 'asked_a_question' || s.state.reason === 'needs_permission');

/** The one box every page ends in: what it wants from you, and a numbered row for each way
 *  on. One press on a row does it. `calm` when nothing waits on an answer. */
function askBox(/** @type {string} */ title, /** @type {string} */ tag, /** @type {{ label: string, detail?: string, tag?: string, marked?: boolean, press: () => void }[]} */ answers, calm = false) {
  const box = el('div', calm ? 'rv-q calm' : 'rv-q');
  const top = box.appendChild(el('div', 'rv-qhead'));
  top.appendChild(el('span', 'rv-qname', title));
  if (tag) top.appendChild(el('span', 'rv-needs', tag));
  const opts = el('div', 'oqopts');
  answers.forEach((a, i) => {
    const b = opts.appendChild(el('button', a.marked ? 'oqopt rf-opt marked' : 'oqopt rf-opt'));
    b.type = 'button';
    b.appendChild(el('span', 'rf-k', String(i + 1)));
    b.appendChild(el('span', 'ol', a.label));
    b.appendChild(el('span', 'rf-rectag', a.tag ?? ''));
    if (a.detail) b.appendChild(el('span', 'od', a.detail));
    b.onclick = a.press;
  });
  if (answers.length) box.appendChild(opts);
  return box;
}

/** What waits on you on this step, one thing at a time, and the agent's question first. */
function asked(/** @type {SessionView} */ s, /** @type {Board | null} */ b, /** @type {Place} */ me, /** @type {ReturnType<typeof steps>} */ walk, /** @type {ReturnType<typeof codeFor>} */ code) {
  const q = openQuestion();
  if (q) return [questionBox(q)];
  if (asksInTerminal(s)) {
    return [askBox('The agent asks something in its terminal', 'needs your answer', [{ label: 'Go to the agent', marked: true, press: close }])];
  }
  if (!b?.chapters.length) return [];
  if (me.at === finishAt(b)) return finishBox(s, b);
  const f = findingAt(b, me.at, walk.up);
  return [f && !b.approved && !b.posted ? findingBox(b, me, f) : readBox(b, me, walk, code)];
}

/** Start a message to the agent, and leave the rest of it to you. */
function startAsking(/** @type {string} */ lead) {
  const input = /** @type {HTMLInputElement} */ ($('reviewpane').querySelector('.rv-ask input'));
  if (!input.value.startsWith(lead)) input.value = lead + input.value;
  input.focus();
}

/** What the chapter wants judged, under the visual to judge it by. */
function readBox(/** @type {Board} */ b, /** @type {Place} */ me, /** @type {ReturnType<typeof steps>} */ walk, /** @type {ReturnType<typeof codeFor>} */ code) {
  const c = b.chapters[me.at];
  const all = pages(b);
  const to = all[all.indexOf(me.at) + 1];
  const found = findingsOn(b, me.at).length;
  const left = walk.all.slice(walk.i + 1).filter((x) => x.startsWith('block:')).length;
  const answers = [];
  if (left) answers.push({ label: 'Next block', tag: `${left} more`, marked: true, press: () => go(1) });
  if (found && walk.up.startsWith('finding:')) answers.push({ label: 'Next', marked: true, press: () => go(1) });
  else {
    const wait = !found && to === undefined;
    answers.push({
      label: 'Looks good',
      tag: wait ? (me.on === me.at ? 'goes on once it is written' : 'on to the next chapter, once it is written') : found ? `on to ${found === 1 ? 'the finding' : `the ${found} findings`} here` : `on to: ${to === finishAt(b) ? (b.findings ? 'your verdict' : 'the findings, once they are in') : pageName(b, to ?? 0)}`,
      marked: !left,
      press: () => { if (wait) { me.on = me.at; paint(); } else go(1, true); },
    });
  }
  if (c && !b.approved && !b.posted) {
    answers.push(b.again
      ? { label: 'Not good', tag: 'say why, and what goes out changes', press: () => startAsking('This is not good: ') }
      : { label: 'Not good', tag: 'say why, and it becomes a comment', press: () => startAsking(me.at ? `Chapter ${me.at} is not good: ` : 'The approach is not good: ') });
  }
  const n = rows(code);
  if (walk.up === 'look' && n && !me.code.has(me.at) && (c?.show || c?.chart)) {
    answers.push({ label: 'Show the code', tag: `${n} lines`, press: () => { me.code.add(me.at); turnTo(me.at, 'block:0'); } });
  }
  const waits = found || to !== undefined ? '' : 'the next chapter is being written';
  return askBox(c?.check || (me.at || b.again ? 'Is this step right?' : 'Is this the right approach?'), waits, answers, true);
}

function findingBox(/** @type {Board} */ b, /** @type {Place} */ me, /** @type {Finding} */ f) {
  const here = findingsOn(b, me.at);
  // Settled is on to the next: the finding after it, or the page.
  const settle = (/** @type {boolean} */ dropped) => {
    // Pressed back before you saw the first one: then nothing changed.
    if (f.dropped === dropped) me.struck.delete(f.n);
    else me.struck.set(f.n, { dropped, at: 0 });
    void say({ do: 'drop', n: f.n, dropped });
    go(1);
  };
  const count = here.length > 1 ? `${here.indexOf(f) + 1} of ${here.length}` : '';
  return askBox(f.decided ? 'You decided this one' : 'Does this go in the review?', count, [
    // Keep is what happens anyway, so it is marked only once you pressed it.
    { label: 'Keep', marked: f.decided && !f.dropped, press: () => settle(false) },
    { label: 'Drop', marked: f.dropped, press: () => settle(true) },
    { label: 'Ask about it', press: () => startAsking(`About finding ${f.n}: `) },
  ], f.decided);
}

function finishBox(/** @type {SessionView} */ s, /** @type {Board} */ b) {
  if (!b.findings) return [askBox('Your verdict', 'once the review is done', [], true)];
  // Its place is what the next one waits for.
  const walking = keepsReady(s.id);
  // The daemon closes the session by itself (`close_soon`).
  if (b.posted) return [askBox('Posted', '', [], true)];
  if (b.approved) return [askBox('Posting…', '', [], true)];
  const leave = walking ? [{ label: 'Done without posting', detail: 'Closes this session, and nothing goes to GitHub.', press: () => done(s) }] : [];
  if (b.verdict && !state.again) {
    const d = b.draft;
    if (!d) return [askBox('The agent is writing the comments', '', [], true)];
    // What a digit may post has been on screen first: the same key brought you here.
    const shown = performance.now();
    return [askBox('Post these comments?', 'nothing is posted yet', [
      { label: `Post to #${b.pr}`, detail: 'Exactly what is on this page.', press: () => {
        if (performance.now() - shown > SEEN) void once(async () => { if (await say({ do: 'post', rev: d.rev })) sent.add(s.id); });
      } },
      { label: 'Change the verdict', press: () => { state.again = true; paint(); } },
      ...leave,
    ])];
  }
  return [askBox('Your verdict', 'nothing is posted yet', [
    ...VERDICTS.map(([verdict, label, detail]) => ({
      label,
      detail,
      press: () => once(async () => {
        if (await say({ do: 'finish', verdict })) state.again = false;
        paint();
      }),
    })),
    ...leave,
  ])];
}

/** How long a draft is on screen before a press can post it, in ms. */
const SEEN = 800;

/** Do what a row says once: a second press waits for the first. */
async function once(/** @type {() => Promise<void>} */ act) {
  const box = $('reviewpane').querySelector('.rv-q');
  if (!box || box.hasAttribute('inert')) return;
  box.setAttribute('inert', '');
  await act();
  box.removeAttribute('inert');
}

function questionBox(/** @type {Question} */ q) {
  const box = askBox(q.title, 'needs your answer', q.options.map((o, i) => ({
    label: o.label,
    detail: o.detail,
    tag: q.recommended === i ? 'recommended' : '',
    press: () => { mark(i); void answer(); },
  })));
  if (q.body) box.querySelector('.rv-qhead')?.after(prose(q.body));
  const row = /** @type {HTMLElement} */ (box.querySelector('.oqopts')).appendChild(el('label', 'oqopt rf-opt rf-ownrow'));
  row.appendChild(el('span', 'rf-k', String(q.options.length + 1)));
  const own = row.appendChild(el('textarea', 'rf-own'));
  own.rows = 1;
  own.placeholder = 'another answer, in your own words';
  own.setAttribute('aria-label', 'Your own answer');
  own.onfocus = () => mark(q.options.length);
  own.oninput = markAnswer;
  own.onkeydown = (e) => {
    if (e.key !== 'Enter' || e.shiftKey || e.isComposing || e.ctrlKey || e.metaKey) return;
    e.preventDefault();
    void answer();
  };
  // In the row it sends, and only once there are words in it.
  const go = row.appendChild(el('button', 'opbtn ghost rv-own', 'Answer'));
  go.type = 'button';
  go.onclick = () => { void answer(); };
  return box;
}

const ownBox = () => /** @type {HTMLTextAreaElement | null} */ ($('reviewpane').querySelector('.rv-q .rf-own'));

/** The marked option, or your own words. */
function marked() {
  const q = openQuestion();
  return q ? q.options[state.opt]?.label ?? ownBox()?.value.trim() ?? '' : '';
}

/** The rows of a box that is not the agent's question, and the one Enter presses. */
const boxRows = () => /** @type {HTMLElement[]} */ ([...$('reviewpane').querySelectorAll('.rv-card .rf-opt')]);
const rowName = (/** @type {HTMLElement} */ o) => o.querySelector('.ol')?.textContent ?? '';

function markRow(/** @type {HTMLElement | undefined} */ row) {
  if (!row) return;
  state.row.label = rowName(row);
  for (const o of boxRows()) o.classList.toggle('marked', o === row);
}

function mark(/** @type {number} */ i) {
  state.opt = i;
  markAnswer();
}

/** The mark and the button for your own words, set on the card that is there: a rebuild would take
 *  your own words with it. */
function markAnswer() {
  if (!openQuestion()) return;
  const box = $('reviewpane').querySelector('.rv-q');
  const go = /** @type {HTMLButtonElement | null | undefined} */ (box?.querySelector('.rv-own'));
  if (!box || !go) return;
  box.querySelectorAll('.rf-opt').forEach((o, i) => o.classList.toggle('marked', i === state.opt));
  go.hidden = !ownBox()?.value.trim();
}

async function answer() {
  const q = openQuestion();
  const text = marked();
  const card = $('reviewpane').querySelector('.rv-q');
  if (!q || !text || !card || card.hasAttribute('inert')) return;
  // One answer: a second press would answer a question that is no longer open.
  card.setAttribute('inert', '');
  const id = state.open;
  const where = () => JSON.stringify(id && [place(id).at, place(id).step]);
  const at = where();
  const went = await say({ do: 'answer', id: q.id, text });
  card.removeAttribute('inert');
  $('reviewpane').focus({ preventScroll: true });
  // On to the next step, unless you went there yourself or the agent asks on.
  if (went && id && state.open === id && where() === at && !openQuestion()) go(1);
}

/** The box that talks. Built once per session, so what you are typing stays. */
function askStrip(/** @type {string} */ id) {
  const row = el('div', 'rv-ask');
  const input = /** @type {HTMLInputElement} */ (row.appendChild(el('input', 'rf-topic')));
  input.setAttribute('aria-label', 'Ask the agent something');
  const go = row.appendChild(el('button', 'opbtn ghost', 'Ask'));
  go.type = 'button';
  const send = async () => {
    const text = input.value.trim();
    if (!text || go.disabled) return;
    go.disabled = true;
    if (await say({ do: 'chat', text, page: place(id).at, step: place(id).step })) input.value = '';
    go.disabled = false;
  };
  go.onclick = () => { void send(); };
  input.onkeydown = (e) => {
    if (e.key !== 'Enter' || e.isComposing) return;
    e.preventDefault();
    void send();
  };
  return row;
}

/** The pane's own keys, asked by `keymap` while it is open. */
export function key(/** @type {KeyboardEvent} */ e) {
  if (!isOpen()) return false;
  const at = /** @type {HTMLElement} */ (e.target);
  const box = /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (at.closest?.('textarea, input'));
  if (e.key === 'Escape') {
    if (box?.value) $('reviewpane').focus({ preventScroll: true });
    else close();
    return true;
  }
  // Ctrl on a Mac too, as in a terminal. A shell in the drawer keeps it as its EOF.
  if (e.key.toLowerCase() === 'd' && e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey
      && (!at.closest?.('.xterm') || at.closest('#termwrap'))) {
    close();
    return true;
  }
  const by = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
  if (e.ctrlKey || e.altKey || e.metaKey) return false;
  // An empty box has no lines to move through, so there they are still the rows'.
  if (box && (!by || box.value)) return false;
  if (e.key === 'PageDown' || e.key === 'PageUp') {
    const body = /** @type {HTMLElement} */ ($('reviewpane').querySelector('.rv-body'));
    body.scrollBy(0, (e.key === 'PageDown' ? 1 : -1) * body.clientHeight * 0.8);
    return true;
  }
  if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') { go(e.key === 'ArrowLeft' ? -1 : 1); return true; }
  // Held down, one press would answer the next question too.
  if (/^[1-9]$/.test(e.key) && !e.repeat) {
    const opt = /** @type {HTMLElement | undefined} */ ($('reviewpane').querySelectorAll('.rv-card .rf-opt')[Number(e.key) - 1]);
    opt?.click();
    return !!opt;
  }
  const q = openQuestion();
  if (!q) {
    // The marked row is the one way on. A verdict or a post has none until you go to it.
    if (e.key === 'Enter' && !e.repeat && !at.closest?.('button')) {
      const go = /** @type {HTMLElement | null} */ ($('reviewpane').querySelector('.rv-card .rf-opt.marked'));
      go?.click();
      return !!go;
    }
    if (!by) return false;
    const all = boxRows();
    if (box) $('reviewpane').focus({ preventScroll: true });
    const from = all.findIndex((o) => o.classList.contains('marked'));
    if (all.length) markRow(all[from < 0 ? (by > 0 ? 0 : all.length - 1) : (from + by + all.length) % all.length]);
    else $('reviewpane').querySelector('.rv-body')?.scrollBy(0, by * 60);
    return true;
  }
  const n = q.options.length + 1;
  if (by) {
    const to = (state.opt + by + n) % n;
    mark(to);
    if (to === n - 1) ownBox()?.focus();
    else if (box) $('reviewpane').focus({ preventScroll: true });
    return true;
  }
  if (e.key === 'Enter' && !at.closest?.('button')) { void answer(); return true; }
  return false;
}

/** The file you pressed the name of, at the lines you were reading: the branch's diff of
 *  it, or the file when the branch leaves it alone. */
async function openNamed(/** @type {HTMLElement} */ name, /** @type {MouseEvent} */ ev) {
  const [, path = '', at] = /^(.*?)(?::(\d+).*)?$/.exec(name.textContent?.trim() ?? '') ?? [];
  const ws = currentSession()?.workspace;
  if (!path || !ws) return;
  const code = name.closest('.rf-code');
  // The first line that changed, or the first there is. A line that went has no number there.
  const row = code?.querySelector('.rf-ln.add .rf-no') ?? code?.querySelector('.rf-ln:not(.del) .rf-no');
  const line = Number(at ?? row?.textContent ?? 0);
  // Where the keyboard comes back to, so Enter is the step's own again and not this name's.
  $('reviewpane').focus({ preventScroll: true });
  if (await Diff.openAt(path, line)) return;
  const found = await FileView.candidates(ws, path);
  if (found.length) await FileView.open(ws, found, line, undefined, ev);
  else toast(`${path} is not in this worktree`, true);
}

$('reviewpane').addEventListener('click', (e) => {
  const name = /** @type {HTMLElement | null} */ (/** @type {HTMLElement} */ (e.target).closest('.rf-codepath, .rv-at'));
  if (name) void openNamed(name, e);
});

// A PR or story the agent names, which `paintMarkdown` draws as a link.
$('reviewpane').addEventListener('click', (e) => {
  const ref = /** @type {HTMLElement | null} */ (/** @type {HTMLElement} */ (e.target).closest('a.md-ref'))?.dataset.ref;
  if (ref && state.open) callOn(endpoint(state.open), '/api/open/ref', { ref }).catch((err) => toast(reason(err), true));
});

// What fits depends on the window, so another size is another cut.
new ResizeObserver(() => { if (isOpen()) paint(); }).observe($('reviewpane'));
