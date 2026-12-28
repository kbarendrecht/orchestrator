// The Review tab: a pull request in chapters, one at a time.
//
// The board is the daemon's (`crate::review_tab`): the agent writes the chapters, the
// findings and the draft, and the code beside them is cut from the PR's own diff. Only
// the page you are on is kept here.
//
// **Everything you decide is asked in one box, above the footer**: the agent's question,
// what to do with a finding, the verdict, the post. The page above it is only read. It is
// the page's one main action and settling it goes on to the next page; Next is the main
// one only when nothing is asked.
//
// **Answering and asking are two places.** Pressing an answer in the box gives it. The
// line under it talks to the agent and leaves the question open, which it says before you
// type and beside what you sent.
//
// **Nothing goes to GitHub before Post**, on the last page, under the exact comments.
//
// Bare keys while it is up: ←→ turn the page, a digit gives that answer, ↑↓ mark one and
// Enter gives it, Esc goes to the agent. Without a question ↑↓ scroll, and a digit
// is for the marked finding (j and k move that) or, on the last page, the verdict.

import { $, activeCheckout, callOn, checkoutOf, currentSession, el, getOn, icon, isArchived, isStopped, reason, safeHref, setSelected, snapshotFor, toast } from './core.js';
import { langFor, lineTokens, paintRanges } from './source.js';
import { chartEl } from './chart.js';
import { pictureFor, showAnswer } from './picture.js';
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
  /** The finding the digits are for, by its number. */
  on: /** @type {number | null} */ (null),
  /** The changes in no chapter are folded open, on the last page. */
  rest: false,
  /** You want another verdict than the one the draft is for. */
  again: false,
};

/** Where you are in each review: the page, the ones you have seen, the findings you
 *  chose to keep, and how many lines of the talk. Page memory only; a reload starts at the first chapter. */
const places = /** @type {Map<string, { at: number, seen: Set<number>, kept: Set<number>, heard: number }>} */ (new Map());

/** Each chapter's code. The commits are in the key, because they are what it is cut from. */
const codes = /** @type {Map<string, FileDiff[] | 'loading' | { error: string }>} */ (new Map());

let onClose = () => {};
/** The tabs live in refine.js, which imports this module. */
export function closed(/** @type {() => void} */ fn) { onClose = fn; }

export const isOpen = () => state.open !== null && state.open === currentSession()?.id;

const endpoint = (/** @type {string} */ id) => checkoutOf(id) ?? activeCheckout();

function place(/** @type {string} */ id) {
  let p = places.get(id);
  if (!p) places.set(id, p = { at: 0, seen: new Set(), kept: new Set(), heard: 0 });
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

/** Called with every snapshot. */
export function render() {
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
  if (b.findings) out.push(finishAt(b));
  return out;
}

const pageName = (/** @type {Board} */ b, /** @type {number} */ at) =>
  at === finishAt(b) ? 'Finish' : at === restAt(b) ? 'Other findings' : at === 0 ? 'Intent' : b.chapters[at]?.title ?? '';

const openQuestion = () => state.board?.questions.find((q) => !q.answer) ?? null;

function turnTo(/** @type {number} */ at) {
  if (!state.open) return;
  place(state.open).at = at;
  paint();
  $('reviewpane').focus({ preventScroll: true });
}

function turn(/** @type {number} */ by) {
  if (!state.open || !state.board) return;
  const all = pages(state.board);
  const to = all[all.indexOf(place(state.open).at) + by];
  if (to !== undefined) turnTo(to);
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
  return true;
}

function paint() {
  const s = currentSession();
  const pane = $('reviewpane');
  if (!isOpen() || !s) return;
  if (!pane.firstChild) {
    for (const name of ['rv-head', 'rv-body', 'rv-card']) pane.appendChild(el('div', name));
    // The picture is a part of its own: a frame that is moved or rebuilt loads again.
    const col = el('div', 'rv-col');
    for (const name of ['rv-say', 'rv-look', 'rv-more']) col.appendChild(el('div', name));
    pane.querySelector('.rv-body')?.appendChild(col);
    const foot = pane.appendChild(el('div', 'rv-foot'));
    foot.append(el('div', 'rv-back'), askStrip(s.id), el('div', 'rv-fwd'));
  }
  const b = state.board;
  const me = place(s.id);
  if (b?.chapters.length) {
    // The last two pages can go away again, when the agent writes the chapters anew.
    if (!pages(b).includes(me.at)) me.at = 0;
    me.seen.add(me.at);
  }
  part('rv-head', [b?.chapters.map((c) => c.title), b?.complete, b?.rest_files, b?.findings, b?.chat.length, me.at, [...me.seen], me.heard],
    () => (b?.chapters.length ? head(b, me) : []));

  const scroll = /** @type {HTMLElement} */ (pane.querySelector('.rv-body'));
  // What no chapter names is read once you ask for it, on the last page.
  const from = !b ? 0 : me.at === finishAt(b) && state.rest ? restAt(b) : me.at;
  const code = b?.chapters.length && (me.at !== restAt(b)) ? codeFor(s.id, b, from) : null;
  const talk = b?.chat.filter((l) => l.page === me.at) ?? [];
  const page = String(me.at);
  const was = { page: scroll.dataset.page, talk: Number(scroll.dataset.talk ?? 0), top: scroll.scrollTop };
  const here = b ? findingsOn(b, me.at) : [];
  if (!here.some((f) => f.n === state.on)) state.on = here[0]?.n ?? null;
  const live = [s.alive, s.state.state, s.queue.waiting, s.queue.sent, snapshotFor(s.id)?.walk?.running];
  const c = b?.chapters[me.at] ?? null;
  const rest = !!b?.chapters.length && me.at === restAt(b);
  const said = part('rv-say', [me.at, c, rest], () => (c || rest ? words(c, me.at) : []));
  part('rv-look', c && (c.show || c.chart) ? [s.id, b?.head, me.at, c] : null, () => (c ? look(s, me.at, c) : []));
  const more = part('rv-more', [b && { ...b, chat: talk, version: 0, questions: 0 }, me.at, code, live, [...me.kept], state.again, state.rest, state.on, !!openQuestion()],
    () => column(s, b, me.at, code, talk));
  if (said || more) {
    scroll.dataset.page = page;
    scroll.dataset.talk = String(talk.length);
    if (was.page !== page) scroll.scrollTop = 0;
    else if (talk.length > was.talk) scroll.scrollTop = scroll.scrollHeight;
    else scroll.scrollTop = was.top;
  }
  if (b) me.heard = Math.max(me.heard, b.chat.reduce((n, l, i) => (l.page === me.at ? i + 1 : n), 0));

  const q = openQuestion();
  if (q && q.id !== state.asked) {
    state.asked = q.id;
    state.opt = q.recommended ?? 0;
  }
  // Of the board only what the box shows: a chat line must not take your own words with it.
  part('rv-card', q ? [q] : [asksInTerminal(s), me.at, here, state.on, [...me.kept], state.again, live.at(-1), b?.chapters.length,
    b?.verdict, b?.draft?.rev, b?.approved, b?.posted], () => asked(s, b, me.at));
  markAnswer();
  const around = b?.chapters.length ? nav(b, me.at) : { back: null, fwd: null };
  // One main action a page: what is asked, and Next once nothing is.
  const toSettle = here.find((f) => f.n === state.on);
  const asks = !!q || asksInTerminal(s) || (!!toSettle && !toSettle.dropped && !me.kept.has(toSettle.n) && !b?.approved && !b?.posted);
  part('rv-back', around.back, () => navButton('opbtn ghost', around.back, -1));
  part('rv-fwd', around.fwd && [around.fwd, asks], () => navButton(asks ? 'opbtn ghost' : 'rv-next', around.fwd, 1));
  const input = /** @type {HTMLInputElement} */ (pane.querySelector('.rv-ask input'));
  input.placeholder = q ? 'Ask the agent something, the question above stays open' : 'Ask the agent something about this page';
}

function head(/** @type {Board} */ b, /** @type {{ at: number, seen: Set<number>, heard: number }} */ me) {
  const all = pages(b);
  const steps = el('div', 'rv-steps');
  for (const at of all) {
    const step = steps.appendChild(el('button', 'rv-step'));
    step.type = 'button';
    step.classList.toggle('now', at === me.at);
    step.classList.toggle('seen', me.seen.has(at));
    // Something to look at on a page you are not on: an answer, or a finding.
    const answered = b.chat.some((l, i) => l.page === at && !l.mine && i >= me.heard);
    step.classList.toggle('news', at !== me.at && (answered || (!me.seen.has(at) && findingsOn(b, at).length > 0)));
    step.title = pageName(b, at);
    step.setAttribute('aria-label', pageName(b, at));
    step.onclick = () => turnTo(at);
  }
  const n = b.chapters.length - 1;
  const found = findingsOn(b, me.at).length;
  const words = [
    me.at === 0 || me.at > n ? pageName(b, me.at) : `Chapter ${me.at} of ${n}${b.complete ? '' : ' so far'}`,
    found ? `${found} finding${found === 1 ? '' : 's'}` : '',
    b.complete && !b.findings ? 'the review is still running' : '',
  ];
  return [steps, el('span', 'rv-where', words.filter(Boolean).join(' · '))];
}

/** What Back and Next say, and whether they go anywhere. They stand in the footer, in the
 *  same place on every page. */
function nav(/** @type {Board} */ b, /** @type {number} */ at) {
  const all = pages(b);
  const i = all.indexOf(at);
  const next = all[i + 1];
  return {
    back: { label: 'Back', on: i > 0 },
    fwd: next !== undefined ? { label: next < restAt(b) ? 'Next chapter' : pageName(b, next), on: true }
      : b.complete ? null : { label: 'Next chapter', on: false },
  };
}

function navButton(/** @type {string} */ cls, /** @type {{ label: string, on: boolean } | null} */ says, /** @type {number} */ by) {
  if (!says) return [];
  const go = el('button', cls, says.label);
  go.type = 'button';
  go.disabled = !says.on;
  go.onclick = () => turn(by);
  return [go];
}

function column(
  /** @type {SessionView} */ s,
  /** @type {Board | null} */ b,
  /** @type {number} */ at,
  /** @type {ReturnType<typeof codeFor>} */ code,
  /** @type {import('../snapshot').ReviewLine[]} */ talk,
) {
  const col = el('div');
  if (!b?.chapters.length) {
    col.appendChild(b ? waitingForOne(s) : el('div', 'rf-empty', 'Reading the review…'));
  } else if (at === finishAt(b)) {
    finish(col, s, b, code);
  } else {
    codeAndFindings(col, b, at, code);
  }
  for (const l of talk) {
    if (l.mine) {
      const box = col.appendChild(mine(l.text, true, null));
      const stat = box.querySelector('.rf-stat');
      if (stat) stat.textContent = l.aside ? 'asked, not an answer' : 'asked';
    } else col.appendChild(bubble()).appendChild(prose(l.text));
  }
  if (talk.at(-1)?.mine && s.alive) {
    if (s.queue.sent) col.appendChild(el('div', 'rv-quiet', 'The agent is busy, and reads this when it is done.'));
    else if (!s.queue.waiting) col.appendChild(typing('Answering'));
  }
  return [...col.childNodes];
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

/** A page's own words: its title and text, and on the intent the change and its choices. */
function words(/** @type {import('../snapshot').ReviewChapter | null} */ c, /** @type {number} */ at) {
  const col = el('div');
  const title = col.appendChild(el('h2', 'rv-title'));
  if (at && c) title.appendChild(el('span', 'rv-n', String(at)));
  title.append(c?.title ?? 'Findings outside the chapters');
  if (c?.text) {
    const said = col.appendChild(prose(c.text));
    if (!at) said.classList.add('rv-lead');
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

/** The chapter's one visual: the agent's diagram, or a chart from its numbers. */
function look(/** @type {SessionView} */ s, /** @type {number} */ at, /** @type {import('../snapshot').ReviewChapter} */ c) {
  if (c.chart) return [chartEl({ options: [] }, c.chart)];
  const picture = pictureFor(s, { id: `chapter ${at}`, round: 0, show: null, focus: null, options: [{ show: c.show }] });
  showAnswer(0);
  return picture ? [picture] : [];
}

function codeEls(/** @type {HTMLElement} */ col, /** @type {ReturnType<typeof codeFor>} */ code) {
  if (code === 'loading') col.appendChild(el('div', 'rv-quiet', 'Reading the code…'));
  else if (code && 'error' in code) col.appendChild(el('div', 'rv-quiet', `Could not read the code: ${code.error}`));
  else for (const f of code ?? []) col.appendChild(fileEl(f));
}

function codeAndFindings(/** @type {HTMLElement} */ col, /** @type {Board} */ b, /** @type {number} */ at, /** @type {ReturnType<typeof codeFor>} */ code) {
  codeEls(col, code);
  for (const f of findingsOn(b, at)) col.appendChild(findingEl(f));
}

/** The chapter's code: what is known of it now, and a read when nothing is. */
function codeFor(/** @type {string} */ id, /** @type {Board} */ b, /** @type {number} */ at) {
  const rest = at === restAt(b);
  if (at > restAt(b) || (rest ? !b.rest_files : !b.chapters[at]?.places.length)) return null;
  const key = JSON.stringify([id, b.base, b.head, rest ? b.chapters.map((c) => c.places) : b.chapters[at]?.places, rest]);
  const known = codes.get(key);
  if (known) return known;
  codes.set(key, 'loading');
  getOn(endpoint(id), `/api/session/${id}/review/code?chapter=${at}`).then(
    (files) => { codes.set(key, files); },
    (e) => { codes.set(key, { error: reason(e) }); },
  ).finally(paint);
  return /** @type {const} */ ('loading');
}

function fileEl(/** @type {FileDiff} */ f) {
  const box = el('div', 'rf-code numbered');
  box.appendChild(el('div', 'rf-codehead')).appendChild(el('span', 'rf-codepath', f.path));
  const body = box.appendChild(el('div', 'rf-codebody'));
  // As wide as its longest line, so a row's colour runs on when you scroll sideways.
  const lines = body.appendChild(el('div', 'rv-lines'));
  if (!f.hunks.length) {
    const why = f.binary ? 'A binary file.' : f.truncated ? 'Generated or very long; it is on the PR.' : 'Moved or renamed, with no other change.';
    lines.appendChild(el('div', 'rv-quiet', why));
  }
  const lang = langFor(f.path);
  f.hunks.forEach((h, i) => {
    if (i) lines.appendChild(el('div', 'rv-gap'));
    const toks = lineTokens(h.rows.map((r) => r.text).join('\n'), lang);
    h.rows.forEach((r, j) => {
      const row = lines.appendChild(el('div', `rf-ln ${r.kind}`));
      row.appendChild(el('span', 'rf-no', String(r.new ?? r.old ?? '')));
      row.appendChild(paintRanges(el('span', 'rf-src'), r.text, toks[j] ?? []));
    });
  });
  return box;
}

/** A finding as you read it. What you do with it is asked in the box at the bottom. */
function findingEl(/** @type {Finding} */ f) {
  const box = el('div', 'rv-find');
  box.classList.toggle('dropped', f.dropped);
  box.classList.toggle('on', f.n === state.on);
  const top = box.appendChild(el('div', 'rv-findhead'));
  top.appendChild(el('span', f.critical ? 'rv-sev bad' : 'rv-sev', f.critical ? 'Critical' : 'Advisory'));
  top.appendChild(el('span', 'rv-findname', `${f.n}. ${f.title}`));
  if (f.at) box.appendChild(el('div', 'rv-at', f.at));
  if (f.text) box.appendChild(prose(f.text));
  const kept = place(state.open ?? '').kept.has(f.n);
  if (f.dropped || kept) top.appendChild(el('span', 'rv-quiet', f.dropped ? 'dropped' : 'kept'));
  box.onclick = () => { state.on = f.n; paint(); };
  return box;
}

/** To the next finding of the page, or the one before. Answers whether there was one. */
function stepFinding(/** @type {number} */ by) {
  if (!state.open || !state.board) return false;
  const here = findingsOn(state.board, place(state.open).at);
  const to = here[here.findIndex((f) => f.n === state.on) + by];
  if (!to) return false;
  state.on = to.n;
  paint();
  $('reviewpane').querySelector('.rv-find.on')?.scrollIntoView({ block: 'nearest' });
  return true;
}

/* ---------- the last page ---------- */

const VERDICTS = /** @type {[Verdict, string, string][]} */ ([
  ['COMMENT', 'Comment', 'The comments, with no verdict.'],
  ['REQUEST_CHANGES', 'Request changes', 'It should not merge like this.'],
  ['APPROVE', 'Approve', 'It can merge, with the comments you kept.'],
]);

function finish(/** @type {HTMLElement} */ col, /** @type {SessionView} */ s, /** @type {Board} */ b, /** @type {ReturnType<typeof codeFor>} */ code) {
  const all = b.findings ?? [];
  const kept = all.filter((f) => !f.dropped).length;
  col.appendChild(el('h2', 'rv-title', b.posted ? 'Posted' : 'Finish the review'));
  col.appendChild(el('div', 'rv-quiet', !all.length ? 'The review found nothing.'
    : `${kept} of ${all.length} finding${all.length === 1 ? '' : 's'} go${kept === 1 ? 'es' : ''} in.`));
  const list = el('div', 'rv-list');
  for (const f of all) {
    const row = list.appendChild(el('button', f.dropped ? 'rv-listrow dropped' : 'rv-listrow'));
    row.type = 'button';
    row.appendChild(el('span', f.critical ? 'rv-sev bad' : 'rv-sev', f.critical ? 'Critical' : 'Advisory'));
    row.appendChild(el('span', 'rv-findname', `${f.n}. ${f.title}`));
    row.appendChild(el('span', 'rv-quiet', f.dropped ? 'dropped' : ''));
    row.onclick = () => turnTo(f.chapter ?? restAt(b));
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
  } else if (b.approved) col.appendChild(typing('Posting'));
  else if (b.draft && !state.again) draft(col, b, b.draft);
  else if (b.verdict && !state.again) col.appendChild(typing('Writing the comments'));
}

/** Finished with this PR: close it, and on to the next. */
function doneButton(/** @type {SessionView} */ s, /** @type {string} */ cls, /** @type {string} */ label) {
  const done = el('button', cls, label);
  done.type = 'button';
  done.onclick = () => {
    done.disabled = true;
    // On to the next one first: once this one is gone, the app picks a session itself.
    const next = nextWalkthrough(s.id);
    const closing = callOn(endpoint(s.id), `/api/session/${s.id}/review/done`, {});
    if (next) setSelected(next.id);
    closing.then(() => toast('closed; the next one is being prepared'), (e) => {
      done.disabled = false;
      toast(`review: ${reason(e)}`, true);
    });
  };
  return done;
}

/** The walkthrough to go on with: the one that has been ready the longest. Without one,
 *  closing lands you where closing any session does. */
function nextWalkthrough(/** @type {string} */ id) {
  const ready = (snapshotFor(id)?.sessions ?? []).filter((x) => x.review && x.id !== id && !isArchived(x) && !isStopped(x));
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
  fold.onclick = () => { state.rest = !state.rest; paint(); };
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

/** The one box you decide in, whatever is asked: what it is, and its answers. */
function askBox(/** @type {string} */ title, /** @type {string} */ tag, /** @type {{ label: string, detail?: string, tag?: string, marked?: boolean, press: () => void }[]} */ answers) {
  const box = el('div', 'rv-q');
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

/** What waits on you on this page, one thing at a time: the agent's question before a
 *  finding, and on the last page the verdict and the post. */
function asked(/** @type {SessionView} */ s, /** @type {Board | null} */ b, /** @type {number} */ at) {
  const q = openQuestion();
  if (q) return [questionBox(q)];
  if (asksInTerminal(s)) {
    const box = askBox('The agent asks something in its terminal', '', []);
    box.querySelector('.rv-qhead')?.appendChild(toAgent());
    return [box];
  }
  if (!b?.chapters.length) return [];
  if (at === finishAt(b)) return finishBox(s, b);
  const here = findingsOn(b, at);
  const f = here.find((x) => x.n === state.on);
  return f && !b.approved && !b.posted ? [findingBox(f, here)] : [];
}

function findingBox(/** @type {Finding} */ f, /** @type {Finding[]} */ here) {
  const { kept } = place(state.open ?? '');
  // Settled is on to the next: the finding after it, or the page.
  const settle = (/** @type {boolean} */ dropped) => {
    if (dropped) kept.delete(f.n);
    else kept.add(f.n);
    void say({ do: 'drop', n: f.n, dropped });
    if (!stepFinding(1)) turn(1);
  };
  return askBox(`${f.n}. ${f.title}`, here.length > 1 ? `${here.indexOf(f) + 1} of ${here.length}` : '', [
    // Keep is what happens anyway, so it is marked only once you pressed it.
    { label: 'Keep', marked: !f.dropped && kept.has(f.n), press: () => settle(false) },
    { label: 'Drop', marked: f.dropped, press: () => settle(true) },
    { label: 'Ask about it', press: () => {
      const input = /** @type {HTMLInputElement} */ ($('reviewpane').querySelector('.rv-ask input'));
      const lead = `About finding ${f.n}: `;
      if (!input.value.startsWith(lead)) input.value = lead + input.value;
      input.focus();
    } },
  ]);
}

function finishBox(/** @type {SessionView} */ s, /** @type {Board} */ b) {
  // Only a walk has a next one to prepare.
  const walking = !!snapshotFor(s.id)?.walk?.running;
  const row = el('div', 'rv-send');
  if (b.posted) {
    if (!walking) return [];
    const box = askBox('Posted', '', []);
    box.querySelector('.rv-qhead')?.appendChild(doneButton(s, 'oqsend rv-done', 'Done, prepare the next one'));
    return [box];
  }
  if (b.approved) return [];
  if (walking) row.appendChild(doneButton(s, 'opbtn ghost rv-done', 'Done without posting'));
  if (b.verdict && !state.again) {
    const d = b.draft;
    if (!d) return [];
    const box = askBox('Post these comments?', '', []);
    const other = row.appendChild(el('button', 'opbtn ghost', 'Change the verdict'));
    other.type = 'button';
    other.onclick = () => { state.again = true; paint(); };
    // No number: a digit too many must not post.
    const go = row.appendChild(el('button', 'oqsend', `Post to #${b.pr}`));
    go.type = 'button';
    go.onclick = async () => {
      go.disabled = true;
      if (!await say({ do: 'post', rev: d.rev })) go.disabled = false;
    };
    box.appendChild(row);
    return [box];
  }
  const box = askBox('Your verdict', 'you read the comments before they are posted', VERDICTS.map(([verdict, label, detail]) => ({
    label,
    detail,
    press: async () => {
      if (box.hasAttribute('inert')) return;
      box.setAttribute('inert', '');
      if (await say({ do: 'finish', verdict })) state.again = false;
      box.removeAttribute('inert');
      paint();
    },
  })));
  if (row.firstChild) box.appendChild(row);
  return [box];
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
  // Your own words are the one answer a press cannot give.
  const go = box.appendChild(el('div', 'rv-send')).appendChild(el('button', 'oqsend', 'Answer in your own words'));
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

function mark(/** @type {number} */ i) {
  state.opt = i;
  markAnswer();
}

/** The mark and the button for your own words, set on the card that is there: a rebuild would take
 *  your own words with it. */
function markAnswer() {
  if (!openQuestion()) return;
  const box = $('reviewpane').querySelector('.rv-q');
  const go = /** @type {HTMLButtonElement | null | undefined} */ (box?.querySelector('.oqsend'));
  if (!box || !go) return;
  box.querySelectorAll('.rf-opt').forEach((o, i) => o.classList.toggle('marked', i === state.opt));
  /** @type {HTMLElement} */ (go.parentElement).hidden = state.opt < (openQuestion()?.options.length ?? 0);
  go.disabled = !marked();
}

async function answer() {
  const q = openQuestion();
  const text = marked();
  const card = $('reviewpane').querySelector('.rv-q');
  if (!q || !text || !card || card.hasAttribute('inert')) return;
  // One answer: a second press would answer a question that is no longer open.
  card.setAttribute('inert', '');
  const id = state.open;
  const at = id && place(id).at;
  const went = await say({ do: 'answer', id: q.id, text });
  card.removeAttribute('inert');
  $('reviewpane').focus({ preventScroll: true });
  // On to the next page, unless you turned it yourself or this one still asks something.
  if (went && id && state.open === id && place(id).at === at && !openQuestion() && state.on === null) turn(1);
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
    if (await say({ do: 'chat', text, page: place(id).at })) input.value = '';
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
  if (box || e.ctrlKey || e.altKey || e.metaKey) return false;
  if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') { turn(e.key === 'ArrowLeft' ? -1 : 1); return true; }
  // Held down, one press would answer the next question too.
  if (/^[1-9]$/.test(e.key) && !e.repeat) {
    const pane = $('reviewpane');
    const finding = openQuestion() ? null : pane.querySelector('.rv-find.on');
    // One below the fold is shown first: a digit does not settle what you have not seen.
    const seen = pane.querySelector('.rv-body')?.getBoundingClientRect();
    if (finding && seen && finding.getBoundingClientRect().top >= seen.bottom) {
      finding.scrollIntoView({ block: 'nearest' });
      return true;
    }
    const opt = /** @type {HTMLElement | undefined} */ (pane.querySelectorAll('.rv-card .rf-opt')[Number(e.key) - 1]);
    opt?.click();
    return !!opt;
  }
  if ((e.key === 'j' || e.key === 'k') && state.on !== null) { stepFinding(e.key === 'j' ? 1 : -1); return true; }
  const by = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
  const q = openQuestion();
  if (!q) {
    if (by) $('reviewpane').querySelector('.rv-body')?.scrollBy(0, by * 60);
    return !!by;
  }
  const n = q.options.length + 1;
  if (by) {
    const to = (state.opt + by + n) % n;
    mark(to);
    if (to === n - 1) ownBox()?.focus();
    return true;
  }
  if (e.key === 'Enter' && !at.closest?.('button')) { void answer(); return true; }
  return false;
}

// A PR or story the agent names, which `paintMarkdown` draws as a link.
$('reviewpane').addEventListener('click', (e) => {
  const ref = /** @type {HTMLElement | null} */ (/** @type {HTMLElement} */ (e.target).closest('a.md-ref'))?.dataset.ref;
  if (ref && state.open) callOn(endpoint(state.open), '/api/open/ref', { ref }).catch((err) => toast(reason(err), true));
});
