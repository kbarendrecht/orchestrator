// The Review tab: a pull request in chapters, one at a time.
//
// The board is the daemon's (`crate::review_tab`): the agent writes the chapters, the
// findings and the draft, and the code beside them is cut from the PR's own diff. Only
// the page you are on is kept here.
//
// **Answering and asking are two places.** A question has its own card, and only the
// button in it answers. The box under it talks to the agent and leaves the question
// open, which it says before you type and beside what you sent.
//
// **Nothing goes to GitHub before Post**, on the last page, under the exact comments.
//
// Bare keys while it is up: ←→ turn the page, ↑↓ and a digit mark an answer and Enter
// gives it, Esc goes to the agent. Without a question ↑↓ scroll.

import { $, activeCheckout, callOn, checkoutOf, currentSession, el, getOn, reason, safeHref, snapshotFor, toast } from './core.js';
import { langFor, lineTokens, paintRanges } from './source.js';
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
  verdict: /** @type {Verdict} */ ('COMMENT'),
  /** You want another verdict than the one the draft is for. */
  again: false,
};

/** Where you are in each review: the page, the ones you have seen, and how many lines
 *  of the talk. Page memory only; a reload starts at the first chapter. */
const places = /** @type {Map<string, { at: number, seen: Set<number>, heard: number }>} */ (new Map());

/** Each chapter's code. The commits are in the key, because they are what it is cut from. */
const codes = /** @type {Map<string, FileDiff[] | 'loading' | { error: string }>} */ (new Map());

let onClose = () => {};
/** The tabs live in refine.js, which imports this module. */
export function closed(/** @type {() => void} */ fn) { onClose = fn; }

export const isOpen = () => state.open !== null && state.open === currentSession()?.id;

const endpoint = (/** @type {string} */ id) => checkoutOf(id) ?? activeCheckout();

function place(/** @type {string} */ id) {
  let p = places.get(id);
  if (!p) places.set(id, p = { at: 0, seen: new Set(), heard: 0 });
  return p;
}

export function open(/** @type {string} */ id) {
  state.open = id;
  state.board = null;
  state.fetched = '';
  state.asked = null;
  state.again = false;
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

/** The findings on a page. One that names no chapter is under Rest. */
const findingsOn = (/** @type {Board} */ b, /** @type {number} */ at) =>
  (b.findings ?? []).filter((f) => (f.chapter ?? restAt(b)) === at);

function pages(/** @type {Board} */ b) {
  const out = b.chapters.map((_, i) => i);
  if (b.complete && (b.rest_files || b.rest || findingsOn(b, restAt(b)).length)) out.push(restAt(b));
  if (b.findings) out.push(finishAt(b));
  return out;
}

const pageName = (/** @type {Board} */ b, /** @type {number} */ at) =>
  at === finishAt(b) ? 'Finish' : at === restAt(b) ? 'Rest' : at === 0 ? 'Intent' : b.chapters[at]?.title ?? '';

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
    pane.appendChild(askStrip(s.id));
  }
  const b = state.board;
  const me = place(s.id);
  if (b?.chapters.length) {
    // Rest and Finish can go away again, when the agent writes the chapters anew.
    if (!pages(b).includes(me.at)) me.at = 0;
    me.seen.add(me.at);
  }
  part('rv-head', [b?.chapters.map((c) => c.title), b?.complete, b?.rest_files, b?.findings, b?.chat.length, me.at, [...me.seen], me.heard],
    () => (b?.chapters.length ? head(b, me) : []));

  const scroll = /** @type {HTMLElement} */ (pane.querySelector('.rv-body'));
  const code = b?.chapters.length ? codeFor(s.id, b, me.at) : null;
  const talk = b?.chat.filter((l) => l.page === me.at) ?? [];
  const page = String(me.at);
  const was = { page: scroll.dataset.page, talk: Number(scroll.dataset.talk ?? 0), top: scroll.scrollTop };
  const live = [s.alive, s.state.state, s.queue.waiting, s.queue.sent, snapshotFor(s.id)?.walk?.running];
  if (part('rv-body', [b && { ...b, chat: talk, version: 0, questions: 0 }, me.at, code, live, state.verdict, state.again],
    () => [column(s, b, me.at, code, talk)])) {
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
  const elsewhere = asksInTerminal(s);
  part('rv-card', [q, elsewhere], () => (q ? [card(q)] : elsewhere ? [terminalCard()] : []));
  markAnswer();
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
  const nav = el('div', 'rv-nav');
  const i = all.indexOf(me.at);
  const next = all[i + 1];
  const to = (/** @type {string} */ label, /** @type {number} */ by, /** @type {boolean} */ on) => {
    const go = nav.appendChild(el('button', 'opbtn ghost', label));
    go.type = 'button';
    go.disabled = !on;
    go.onclick = () => turn(by);
  };
  to('Back', -1, i > 0);
  if (next !== undefined) to(next < restAt(b) ? 'Next chapter' : pageName(b, next), 1, true);
  else if (!b.complete) to('Next chapter', 1, false);
  return [steps, el('span', 'rv-where', words.filter(Boolean).join(' · ')), nav];
}

function column(
  /** @type {SessionView} */ s,
  /** @type {Board | null} */ b,
  /** @type {number} */ at,
  /** @type {ReturnType<typeof codeFor>} */ code,
  /** @type {import('../snapshot').ReviewLine[]} */ talk,
) {
  const col = el('div', 'rv-col');
  if (!b?.chapters.length) {
    col.appendChild(b ? waitingForOne(s) : el('div', 'rf-empty', 'Reading the review…'));
  } else if (at === finishAt(b)) {
    finish(col, s, b);
  } else {
    chapter(col, b, at, code);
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
  return col;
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

function chapter(/** @type {HTMLElement} */ col, /** @type {Board} */ b, /** @type {number} */ at, /** @type {ReturnType<typeof codeFor>} */ code) {
  const c = b.chapters[at];
  const title = col.appendChild(el('h2', 'rv-title'));
  if (at < restAt(b)) title.appendChild(el('span', 'rv-n', String(at)));
  title.append(c?.title ?? 'What no chapter covers');
  const text = c?.text ?? b.rest;
  if (text) col.appendChild(prose(text));
  if (code === 'loading') col.appendChild(el('div', 'rv-quiet', 'Reading the code…'));
  else if (code && 'error' in code) col.appendChild(el('div', 'rv-quiet', `Could not read the code: ${code.error}`));
  else for (const f of code ?? []) col.appendChild(fileEl(f));
  for (const f of findingsOn(b, at)) col.appendChild(findingEl(b, f));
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

function findingEl(/** @type {Board} */ b, /** @type {Finding} */ f) {
  const box = el('div', f.dropped ? 'rv-find dropped' : 'rv-find');
  const top = box.appendChild(el('div', 'rv-findhead'));
  top.appendChild(el('span', f.critical ? 'rv-sev bad' : 'rv-sev', f.critical ? 'Critical' : 'Advisory'));
  top.appendChild(el('span', 'rv-findname', `${f.n}. ${f.title}`));
  if (f.at) box.appendChild(el('div', 'rv-at', f.at));
  if (f.text) box.appendChild(prose(f.text));
  const row = box.appendChild(el('div', 'rv-acts'));
  const settled = b.approved;
  const act = (/** @type {string} */ label, /** @type {boolean | null} */ dropped, /** @type {() => void} */ press) => {
    const go = row.appendChild(el('button', 'opbtn ghost', label));
    go.type = 'button';
    if (dropped !== null) {
      go.setAttribute('aria-pressed', String(f.dropped === dropped));
      go.disabled = settled;
    }
    go.onclick = press;
  };
  act('Keep', false, () => { void say({ do: 'drop', n: f.n, dropped: false }); });
  act('Drop', true, () => { void say({ do: 'drop', n: f.n, dropped: true }); });
  act('Ask about it', null, () => {
    const input = /** @type {HTMLInputElement} */ ($('reviewpane').querySelector('.rv-ask input'));
    const lead = `About finding ${f.n}: `;
    if (!input.value.startsWith(lead)) input.value = lead + input.value;
    input.focus();
  });
  return box;
}

/* ---------- the last page ---------- */

const VERDICTS = /** @type {[Verdict, string, string][]} */ ([
  ['COMMENT', 'Comment', 'The comments, with no verdict.'],
  ['REQUEST_CHANGES', 'Request changes', 'It should not merge like this.'],
  ['APPROVE', 'Approve', 'It can merge, with the comments you kept.'],
]);

function finish(/** @type {HTMLElement} */ col, /** @type {SessionView} */ s, /** @type {Board} */ b) {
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
  else verdicts(col);

  // Only a walk has a next one to prepare.
  if (snapshotFor(s.id)?.walk?.running && (b.posted || !b.approved)) {
    const done = col.appendChild(el('button', 'opbtn ghost rv-done', b.posted ? 'Done, prepare the next one' : 'Done without posting'));
    done.type = 'button';
    done.onclick = () => {
      callOn(endpoint(s.id), `/api/session/${s.id}/review/done`, {})
        .then(() => toast('done; the next one is being prepared'), (e) => toast(`review: ${reason(e)}`, true));
    };
  }
}

function verdicts(/** @type {HTMLElement} */ col) {
  const box = col.appendChild(el('div', 'oqopts'));
  box.setAttribute('role', 'radiogroup');
  for (const [value, label, detail] of VERDICTS) {
    const opt = box.appendChild(el('button', state.verdict === value ? 'oqopt rf-opt marked' : 'oqopt rf-opt'));
    opt.type = 'button';
    opt.setAttribute('role', 'radio');
    opt.setAttribute('aria-checked', String(state.verdict === value));
    opt.appendChild(el('span', 'rf-k'));
    opt.appendChild(el('span', 'ol', label));
    opt.appendChild(el('span'));
    opt.appendChild(el('span', 'od', detail));
    opt.onclick = () => { state.verdict = value; paint(); };
  }
  const row = col.appendChild(el('div', 'rv-send'));
  row.appendChild(el('span', 'rv-quiet', 'You read the exact comments before anything is posted.'));
  const go = row.appendChild(el('button', 'oqsend', 'Write the comments'));
  go.type = 'button';
  go.onclick = async () => {
    go.disabled = true;
    if (await say({ do: 'finish', verdict: state.verdict })) state.again = false;
    go.disabled = false;
    paint();
  };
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
  const row = col.appendChild(el('div', 'rv-send'));
  const other = row.appendChild(el('button', 'opbtn ghost', 'Change the verdict'));
  other.type = 'button';
  other.onclick = () => { state.again = true; paint(); };
  const go = row.appendChild(el('button', 'oqsend', `Post to #${b.pr}`));
  go.type = 'button';
  go.onclick = async () => {
    go.disabled = true;
    if (!await say({ do: 'post', rev: d.rev })) go.disabled = false;
  };
}

/* ---------- the question, and the box that is not its answer ---------- */

/** The agent asks in its own terminal, which this pane covers. */
const asksInTerminal = (/** @type {SessionView} */ s) =>
  s.state.state === 'your_turn' && !s.interaction && (s.state.reason === 'asked_a_question' || s.state.reason === 'needs_permission');

function terminalCard() {
  const box = el('div', 'rv-q');
  const top = box.appendChild(el('div', 'rv-qhead'));
  top.appendChild(el('span', 'rv-qname', 'The agent asks something in its terminal'));
  top.appendChild(toAgent());
  return box;
}

function card(/** @type {Question} */ q) {
  const box = el('div', 'rv-q');
  const top = box.appendChild(el('div', 'rv-qhead'));
  top.appendChild(el('span', 'rv-qname', q.title));
  top.appendChild(el('span', 'rv-needs', 'needs your answer'));
  if (q.body) box.appendChild(prose(q.body));
  const opts = box.appendChild(el('div', 'oqopts'));
  opts.setAttribute('role', 'listbox');
  opts.setAttribute('aria-label', 'answers');
  q.options.forEach((o, i) => {
    const b = opts.appendChild(el('button', 'oqopt rf-opt'));
    b.type = 'button';
    b.appendChild(el('span', 'rf-k', String(i + 1)));
    b.appendChild(el('span', 'ol', o.label));
    b.appendChild(el('span', 'rf-rectag', q.recommended === i ? 'recommended' : ''));
    if (o.detail) b.appendChild(el('span', 'od', o.detail));
    b.onclick = () => mark(i);
  });
  const row = opts.appendChild(el('label', 'oqopt rf-opt rf-ownrow'));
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
  const go = box.appendChild(el('div', 'rv-send')).appendChild(el('button', 'oqsend'));
  go.type = 'button';
  go.onclick = () => { void answer(); };
  return box;
}

const ownBox = () => /** @type {HTMLTextAreaElement | null} */ ($('reviewpane').querySelector('.rv-q .rf-own'));

/** What the button gives: the marked option, or your own words. */
function marked() {
  const q = openQuestion();
  return q ? q.options[state.opt]?.label ?? ownBox()?.value.trim() ?? '' : '';
}

function mark(/** @type {number} */ i) {
  state.opt = i;
  markAnswer();
}

/** The mark and the button's words, set on the card that is there: a rebuild would take
 *  your own words with it. */
function markAnswer() {
  const box = $('reviewpane').querySelector('.rv-q');
  const go = /** @type {HTMLButtonElement | null | undefined} */ (box?.querySelector('.oqsend'));
  if (!box || !go) return;
  box.querySelectorAll('.rf-opt').forEach((o, i) => o.classList.toggle('marked', i === state.opt));
  const words = marked();
  const own = state.opt >= (openQuestion()?.options.length ?? 0);
  go.textContent = own ? 'Answer in your own words' : `Answer: ${words}`;
  go.disabled = !words;
}

async function answer() {
  const q = openQuestion();
  const text = marked();
  if (!q || !text) return;
  await say({ do: 'answer', id: q.id, text });
  $('reviewpane').focus({ preventScroll: true });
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
  const by = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
  const q = openQuestion();
  if (!q) {
    if (by) $('reviewpane').querySelector('.rv-body')?.scrollBy(0, by * 60);
    return !!by;
  }
  const n = q.options.length + 1;
  const to = by ? (state.opt + by + n) % n : /^[1-7]$/.test(e.key) && Number(e.key) <= n ? Number(e.key) - 1 : -1;
  if (to >= 0) {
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
