// One session as a chat, and the field under it.
//
// The host is the only copy: what is drawn is its page, its queue and its question, and a
// line of this phone stays only until one of those has it (`lines.js`).

import { endedOf, prOf } from '../../web/js/row.js';
import * as host from './host.js';
import * as lines from './lines.js';
import * as store from './store.js';
import * as thread from './thread.js';
import { $, badge, button, diff, el, ICON, link, patch, prose, why } from './ui.js';
import { clock, dotOf, isOver, isWorking, keepFresh, fresh, mainHolder, nameOf, online, outage, waitsOnYou, wordOf } from './words.js';

/** @typedef {import('../types').Row} Row */
/** @typedef {import('../types').Project} Project */
/** @typedef {import('./ui.js').Part} Part */
/** @typedef {import('./thread.js').Item} Item */
/** @typedef {import('./thread.js').Tool} Tool */

/** How often an open chat asks for more while its agent works. The list's own revision
 *  says that a row moved, and not that a working agent said something. */
const AGAIN_MS = 2_000;
/** How long it goes on after a change: an agent writes its last words a moment after it
 *  says that the turn is over. */
const HOT_MS = 8_000;
/** A second tap on Send lands on Stop, which would stop the agent it just wrote to. */
const STOP_AFTER_MS = 800;
const DRAFT_MS = 900;
/** What is longer than this is a paste, and opens by a press. */
const LONG = 1_500;
const OUTPUT_MAX = 12_000;

/** The chat on the screen. `past` is a row out of the archive, which the list has not.
 *  @typedef {{ kind: 'session', id: string, past: { row: Row, project: Project } | null, chat: import('../types').Chat | null,
 *    read: boolean, empty: boolean, queue: import('../types').Waiting[], drafts: import('../types').Drafts | null,
 *    opened: Record<string, import('../types').Opened | string>, unfolded: Set<string>,
 *    answering: string, stopping: boolean, trouble: string, text: string, rev: number }} Session */
/** @typedef {{ kind: 'fresh', place: 'main' | 'worktree', path: string, starting: boolean, trouble: string, text: string }} Fresh */
/** @type {Session | Fresh | null} */
let now = null;
let facts = false;
let sentAt = 0;
let hot = 0;
/** The row as the last draw had it, to see it move. */
let moved = '';
/** @type {(hash: string) => void} */
let go = () => {};

const msg = () => /** @type {HTMLTextAreaElement} */ ($('msg'));
const reason = (/** @type {unknown} */ e) => (e instanceof Error ? e.message : String(e));

export function wire(/** @type {(hash: string) => void} */ to) {
  go = to;
  lines.onChange(draw);
  msg().oninput = () => typed();
  msg().onkeydown = (e) => {
    if (e.key !== 'Enter' || !(e.metaKey || e.ctrlKey)) return;
    e.preventDefault();
    submit();
  };
  $('go').onclick = submit;
}

/** The row and the project of what is open. */
function here() {
  if (now?.kind !== 'session') return null;
  return host.find(now.id) ?? now.past;
}
const target = (/** @type {Session} */ s) => ({ checkout: here()?.project.path ?? '', session: s.id });

// --- opening ----------------------------------------------------------------

/** @type {Record<string, { text: string, rev: number }>} */
const typedIn = store.get('typed', {});

export async function openSession(/** @type {string} */ id, /** @type {Session['past']} */ past = null) {
  if (now?.kind === 'session' && now.id === id) {
    now.past = past;
    return draw();
  }
  void pushDraft();
  const mine = typedIn[id];
  /** @type {Session} */
  const s = {
    kind: 'session', id, past, chat: null, read: false, empty: false, queue: [], drafts: null, opened: {},
    unfolded: new Set(), answering: '', stopping: false, trouble: '', text: mine?.text ?? '', rev: mine?.rev ?? 0,
  };
  show(s);
  s.chat = await store.chat(id) ?? null;
  s.read = true;
  if (now !== s) return;
  draw();
  toEnd();
  void sync(true);
}

export function openFresh(/** @type {'main' | 'worktree'} */ place, /** @type {string} */ path) {
  if (now?.kind === 'fresh' && now.place === place && now.path === path) return draw();
  void pushDraft();
  show({ kind: 'fresh', place, path, starting: false, trouble: '', text: fresh()[`${place}|${path}`]?.text ?? '' });
  msg().focus();
}

function show(/** @type {Session | Fresh | null} */ next) {
  now = next;
  facts = false;
  moved = '';
  msg().value = next?.text ?? '';
  draw();
}

/** Leave for the list. */
export function close() {
  void pushDraft();
  clearTimeout(timer);
  if (now) show(null);
}

// --- reading ----------------------------------------------------------------

let syncing = false;
/** @type {boolean | null} */
let again = null;
/** @type {ReturnType<typeof setTimeout> | undefined} */
let timer;

/** Ask for what is new. `all` also asks for what nothing announces: the line in the
 *  agent's own box at the desk. */
export async function sync(all = false) {
  const s = now;
  if (s?.kind !== 'session' || !s.read || !online() || document.hidden || !here()) return;
  if (syncing) {
    again = again || all;
    return;
  }
  syncing = true;
  clearTimeout(timer);
  try {
    await readThread(s);
    const row = here()?.row;
    if (now === s && (all || row?.inbox !== s.queue.length || lines.of(s.id).some((l) => l.st === 'queued'))) {
      s.queue = s.past ? [] : (await host.call('queued', target(s))).lines;
    }
    if (now === s && !s.past && (all || (row && row.draft !== s.drafts?.draft.rev))) await readDrafts(s);
    lines.settle(s.id, thread.unheard(lines.of(s.id), s.chat, s.queue));
    lines.giveUp(s.id);
    s.trouble = '';
  } catch (e) {
    // A connection that went is the bar's to say.
    if (e instanceof host.Refused) s.trouble = e.message;
  } finally {
    syncing = false;
    draw();
    if (again !== null) {
      const next = again;
      again = null;
      void sync(next);
    } else if (now?.kind === 'session' && online() && !document.hidden) {
      const row = here()?.row;
      if (Date.now() < hot || (row && isWorking(row)) || lines.of(now.id).some((l) => l.st === 'sent')) {
        timer = setTimeout(() => void sync(), AGAIN_MS);
      }
    }
  }
}

async function readThread(/** @type {Session} */ s) {
  const ask = (/** @type {object} */ where) => host.call('thread', { ...target(s), ...where });
  const had = s.chat;
  if (had) {
    try {
      const page = await ask({ of: had.of, after: had.end });
      // Far behind is the newest page again, and not every page in between.
      if (!page.more) {
        if (page.end === had.end) return;
        s.chat = thread.merge(had, s.id, page, 'after');
        return void store.keepChat(s.chat);
      }
    } catch (e) {
      // Another conversation by now (`/clear`), so its places mean nothing there.
      if (!(e instanceof host.Refused)) throw e;
    }
  }
  try {
    s.chat = thread.merge(null, s.id, await ask({}), 'newest');
    s.empty = false;
    void store.keepChat(s.chat);
  } catch (e) {
    if (!(e instanceof host.Refused) || !/nothing was said/.test(e.message)) throw e;
    s.chat = null;
    s.empty = true;
  }
}

async function earlier(/** @type {Session} */ s) {
  const { chat } = s;
  if (!chat || chat.start === null) return;
  const th = $('th');
  const fromEnd = th.scrollHeight - th.scrollTop;
  try {
    const page = await host.call('thread', { ...target(s), of: chat.of, before: chat.start });
    // The end may have moved on meanwhile, and this is about the beginning.
    if (s.chat?.start === chat.start) s.chat = thread.merge(s.chat, s.id, page, 'before');
  } catch (e) {
    s.trouble = reason(e);
  }
  draw();
  if (now === s) th.scrollTop = th.scrollHeight - fromEnd;
}

// --- the shared draft -------------------------------------------------------

async function readDrafts(/** @type {Session} */ s) {
  s.drafts = await host.call('draft', target(s));
  const { draft } = /** @type {import('../types').Drafts} */ (s.drafts);
  // An empty one is nobody's, so it is no older or newer than what is typed here.
  if (!draft.text) s.rev = draft.rev;
}

/** @type {ReturnType<typeof setTimeout> | undefined} */
let pushing;
function typed() {
  if (!now) return;
  now.text = msg().value;
  if (now.kind === 'fresh') keepFresh(`${now.place}|${now.path}`, now.text);
  else {
    keepTyped(now);
    clearTimeout(pushing);
    pushing = setTimeout(() => void pushDraft(), DRAFT_MS);
  }
  now.trouble = '';
  drawField();
}
function keepTyped(/** @type {Session} */ s) {
  if (s.text) typedIn[s.id] = { text: s.text, rev: s.rev };
  else delete typedIn[s.id];
  store.put('typed', typedIn);
}

/** Another device wrote this one, on top of or beside what is here. */
function otherDraft(/** @type {Session} */ s) {
  const draft = s.drafts?.draft;
  return draft?.text && draft.rev !== s.rev && draft.text !== s.text ? draft : null;
}

/** Give the host what is typed here. Never over another device's: that one is shown with
 *  "Continue here", and until the press each keeps its own. */
async function pushDraft() {
  clearTimeout(pushing);
  const s = now;
  if (s?.kind !== 'session' || !s.drafts || !online() || otherDraft(s) || s.text === s.drafts.draft.text) return;
  try {
    const to = target(s);
    const { saved, draft } = await host.call('draft_write', { ...to, rev: s.drafts.draft.rev, text: s.text, from: host.pairing?.from });
    s.drafts = { ...s.drafts, draft };
    if (saved) {
      s.rev = draft.rev;
      keepTyped(s);
    }
    if (now === s) draw();
  } catch (e) { /* it is kept here, and goes with the next letter */ }
}

function continueWith(/** @type {Session} */ s, /** @type {import('../types').Draft} */ draft) {
  s.text = s.text.trim() ? `${draft.text}\n\n${s.text}` : draft.text;
  s.rev = draft.rev;
  s.drafts = { draft, desk: s.drafts?.desk ?? null };
  msg().value = s.text;
  keepTyped(s);
  void pushDraft();
  draw();
  msg().focus();
}

async function takeFromDesk(/** @type {Session} */ s) {
  try {
    const { draft } = await host.call('draft_take', { ...target(s), rev: s.drafts?.draft.rev ?? 0 });
    s.drafts = { draft, desk: null };
    continueWith(s, draft);
  } catch (e) {
    s.trouble = reason(e);
    draw();
  }
}

// --- sending ----------------------------------------------------------------

/** What the field does now: `say` is its hint, and `to` what a press on Send is. Without
 *  `to` nothing can be sent, and the hint says where to look.
 *  @returns {{ say: string, to?: 'line' | 'answer' | 'start' }} */
function field() {
  const off = outage();
  if (!now || off) return { say: off ?? '' };
  if (now.kind === 'fresh') {
    const project = host.list.checkouts.find((c) => now?.kind === 'fresh' && c.path === now.path);
    if (!project) return { say: 'This project is not open on the desktop' };
    if (now.place === 'main' && mainHolder(project)) return { say: 'Main is in use' };
    return now.starting ? { say: '' } : { say: 'What must the agent do?', to: 'start' };
  }
  const row = here()?.row;
  if (!row) return { say: online() && !awaited(now) ? 'This session is not on the desktop any more' : 'Connecting' };
  if (!online()) return { say: 'Connecting' };
  if (isOver(row)) return { say: 'Continue this chat to write' };
  if (row.interaction) {
    return row.interaction.options.some((o) => o.free) ? { say: 'Or type your own answer', to: 'answer' } : { say: 'Choose an answer above' };
  }
  if (row.state.state === 'your_turn') {
    if (row.state.reason === 'asked_a_question') return { say: canChoose(row) ? 'Choose an answer above' : 'Answer this at the desktop' };
    if (row.state.reason === 'needs_permission') return { say: 'Answer this at the desktop' };
    if (row.state.reason === 'needs_sign_in') return { say: 'Sign in at the desktop' };
  }
  return { say: isWorking(row) ? 'Queue a message' : 'Message', to: 'line' };
}
/** Just started here, and the list does not have it yet. */
const awaited = (/** @type {Session} */ s) => lines.of(s.id).some((l) => l.st !== 'failed');
const canChoose = (/** @type {Row} */ row) => row.asking?.questions.length === 1 && !row.asking.questions[0]?.multi_select;

const canStop = () => {
  const row = here()?.row;
  return !!row && row.state.state === 'working' && online() && !now?.text.trim();
};

function submit() {
  const s = now;
  if (!s) return;
  const text = s.text.trim();
  const { to } = field();
  if (!text) {
    if (s.kind === 'session' && canStop() && !s.stopping && Date.now() - sentAt > STOP_AFTER_MS) void stop(s);
    return;
  }
  if (!to) return;
  sentAt = Date.now();
  if (s.kind === 'fresh') void start(s);
  else if (to === 'answer') void answerInWords(s, text);
  else void say(s, text);
}

async function say(/** @type {Session} */ s, /** @type {string} */ text) {
  empty(s);
  const line = lines.add({ ...target(s), text, after: s.chat?.end ?? 0, of: s.chat?.of ?? null });
  toEnd();
  hot = Date.now() + HOT_MS;
  await lines.send(line);
  if (line.st !== 'failed') await emptyDraft(s);
  void sync();
}

function empty(/** @type {Session} */ s) {
  clearTimeout(pushing);
  s.text = '';
  keepTyped(s);
  if (now === s) msg().value = '';
  draw();
}
/** The host clears the draft that a line was. What it has is a few letters older when the
 *  line went out before they did. */
async function emptyDraft(/** @type {Session} */ s) {
  try {
    await readDrafts(s);
    const draft = s.drafts?.draft;
    if (draft?.text && draft.rev === s.rev && !s.text) {
      s.drafts = { desk: s.drafts?.desk ?? null, ...(await host.call('draft_write', { ...target(s), rev: draft.rev, text: '' })) };
      s.rev = s.drafts?.draft.rev ?? 0;
    }
  } catch (e) { /* shown again as a draft, which it is */ }
}

async function stop(/** @type {Session} */ s) {
  s.stopping = true;
  draw();
  try {
    await host.call('interrupt', target(s));
    hot = Date.now() + HOT_MS;
  } catch (e) {
    s.stopping = false;
    s.trouble = reason(e);
  }
  draw();
}

async function start(/** @type {Fresh} */ s) {
  const place = `${s.place}|${s.path}`;
  s.starting = true;
  s.trouble = '';
  draw();
  const text = s.text.trim();
  try {
    const { session } = await host.call('start', { checkout: s.path, in: s.place, text, from: host.pairing?.from }, { id: fresh()[place]?.id });
    keepFresh(place, '');
    // Watched until the agent has written it down: a start that answered is not yet an
    // agent that read it.
    lines.add({ checkout: s.path, session, text, after: 0, of: null }, 'sent');
    hot = Date.now() + HOT_MS;
    if (now === s) go(`#s/${session}`);
  } catch (e) {
    s.trouble = reason(e);
    // A refusal is an answer, so the next try is another request.
    if (e instanceof host.Refused) keepFresh(place, s.text);
  }
  s.starting = false;
  draw();
}

/** Answer the question on the card. The card goes when the host has no question any more. */
async function answer(/** @type {Session} */ s, /** @type {string} */ which, /** @type {string} */ method, /** @type {object} */ params) {
  if (s.answering) return;
  s.answering = which;
  s.trouble = '';
  draw();
  try {
    await host.call(method, { ...target(s), ...params });
    hot = Date.now() + HOT_MS;
    void sync();
    return true;
  } catch (e) {
    s.answering = '';
    s.trouble = reason(e);
    draw();
  }
  return false;
}
async function answerInWords(/** @type {Session} */ s, /** @type {string} */ text) {
  const ask = here()?.row.interaction;
  const free = ask?.options.find((o) => o.free);
  if (ask && free && await answer(s, free.value, 'answer', { ask: ask.id, answer: free.value, text })) empty(s);
}

async function resume(/** @type {Session} */ s) {
  if (s.answering) return;
  s.answering = 'resume';
  draw();
  try {
    const { session } = await host.call('resume', target(s));
    hot = Date.now() + HOT_MS;
    if (now === s) go(`#s/${session}`);
  } catch (e) {
    s.trouble = reason(e);
  }
  s.answering = '';
  draw();
}

// --- drawing ----------------------------------------------------------------

const atEnd = () => {
  const th = $('th');
  return th.scrollHeight - th.scrollTop - th.clientHeight < 60;
};
const toEnd = () => { $('th').scrollTop = $('th').scrollHeight; };

/** Draw what is open. The list changed, or something here did. */
export function draw() {
  $('none').hidden = !!now;
  $('open').hidden = !now;
  if (!now) return;
  const end = atEnd();
  if (now.kind === 'session') {
    const row = here()?.row;
    const state = JSON.stringify([row?.state, row?.interaction?.id, row?.asking?.id]);
    if (state !== moved) {
      // What was pressed is done, or is about something that is gone.
      if (moved) {
        hot = Date.now() + HOT_MS;
        now.answering = '';
        if (row?.state.state !== 'working') now.stopping = false;
      }
      moved = state;
    }
  }
  drawHead();
  patch($('col'), now.kind === 'session' ? sessionParts(now) : freshParts(now));
  drawField();
  if (end) toEnd();
}

/** Called when the list moved: draws, and asks for what the move was about. */
export function update() {
  const before = moved;
  draw();
  if (now?.kind !== 'session') return;
  const row = here()?.row;
  if (moved !== before || row?.inbox !== now.queue.length || row?.draft !== now.drafts?.draft.rev) void sync();
}

function drawHead() {
  const s = now;
  if (!s) return;
  const { checkouts } = host.list;
  const waiting = checkouts.flatMap((c) => c.sessions).filter((r) => waitsOnYou(r) && !(s.kind === 'session' && r.id === s.id)).length;
  const at = here();
  const project = at?.project ?? (s.kind === 'fresh' ? checkouts.find((c) => c.path === s.path) : undefined);
  const row = at?.row;
  const pr = at ? prOf(at.row, at.project) ?? endedOf(at.row, at.project) : null;
  const name = at ? nameOf(at.row, at.project) : s.kind === 'fresh' || awaited(s) ? 'New session' : 'A session that is gone';
  const where = row?.workspace ?? (s.kind === 'fresh' ? (s.place === 'main' ? 'main' : 'a new worktree') : '');
  const dot = at ? dotOf(at.row, at.project) : 'dot sdot';
  const back = waiting ? `All sessions, ${waiting} waiting on you` : 'All sessions';
  patch($('head'), [
    {
      key: 'back', sig: waiting,
      make: () => button('back', [ICON.back(), ...(waiting ? [el('b', '', String(waiting))] : [])], () => go('back'), back),
    },
    {
      key: 'title', sig: [name, where, dot, pr?.number, facts, project?.path, project?.colour, project?.band, checkouts.length],
      make: () => {
        const b = button('tt', [
          ...(project ? [badge(project, checkouts)] : []),
          el('span', '', el('strong', '', name), el('small', '', el('i', dot), el('span', '', where), ...(pr ? [el('span', '', `#${pr.number}`)] : []))),
        ], () => { facts = !facts; draw(); });
        b.setAttribute('aria-expanded', String(facts));
        return b;
      },
    },
  ]);
  const list = $('facts');
  list.hidden = !facts || !at;
  if (facts && at) {
    /** @type {[string, string | Node][]} */
    const said = [
      ['State', wordOf(at.row, at.project, true)], ['Project', at.project.name], ['Folder', at.row.workspace],
      ...(at.row.branch ? [/** @type {[string, string]} */ (['Branch', at.row.branch])] : []),
      ...(pr ? [/** @type {[string, Node]} */ (['PR', link(pr.url, `#${pr.number}`)])] : []),
      ['Agent', String(at.row.agent)],
    ];
    list.replaceChildren(...said.map(([k, v]) => el('div', '', el('dt', '', k), el('dd', '', v))));
  }
  const off = outage();
  $('sessbar').hidden = !off;
  if (off) $('sessbar').replaceChildren(el('b', '', off), ` Last contact ${host.seen ? clock(host.seen) : 'never'}.`);
}

/** @returns {Part[]} */
function freshParts(/** @type {Fresh} */ s) {
  const project = host.list.checkouts.find((c) => c.path === s.path);
  const holder = s.place === 'main' && project ? mainHolder(project) : null;
  const words = s.starting ? 'Starting the session.'
    : holder ? `${holder} works in main, and main takes one session. Use a worktree, or wait until it is done.`
    : s.place === 'main' ? 'The session starts in main with your message.' : 'The session starts in a new worktree with your message.';
  return [
    { key: 'say', sig: words, make: () => el('div', 'more', words) },
    ...(s.trouble ? [{ key: 'trouble', sig: s.trouble, make: () => why(s.trouble) }] : []),
  ];
}

/** @returns {Part[]} */
function sessionParts(/** @type {Session} */ s) {
  const at = here();
  const row = at?.row;
  const { chat } = s;
  const mine = lines.of(s.id);
  /** @type {Part[]} */
  const parts = [];
  if (chat && chat.start !== null) {
    parts.push(online()
      ? { key: 'more', sig: '', make: () => {
        const b = button('more', ['Load earlier messages'], () => { b.disabled = true; void earlier(s).finally(() => { b.disabled = false; }); });
        return b;
      } }
      : { key: 'more', sig: 'off', make: () => el('div', 'more', 'Earlier messages are on the desktop') });
  }
  if (!chat && s.read && !mine.length) {
    const words = s.empty ? 'Nothing was said here yet.'
      : outage() ? 'This chat is not on this phone. Open orchestrator on the desktop to read it.' : 'Loading the chat.';
    parts.push({ key: 'none', sig: words, make: () => el('div', 'more', words) });
  }
  const going = !!row && (isWorking(row) || waitsOnYou(row));
  for (const item of chat ? thread.items(chat.blocks, going) : []) parts.push(itemPart(s, item));
  for (const l of mine.filter((l) => l.st !== 'queued')) parts.push(linePart(l));
  if (row) parts.push(...footParts(s, row));
  if (s.trouble) parts.push({ key: 'trouble', sig: s.trouble, make: () => why(s.trouble) });
  for (const q of s.queue) parts.push(queuedPart(s, q));
  for (const l of mine.filter((l) => l.st === 'queued')) parts.push(linePart(l));
  return parts;
}

/** @returns {Part} */
function itemPart(/** @type {Session} */ s, /** @type {Item} */ item) {
  const open = s.unfolded.has(item.key);
  if ('block' in item) {
    const { block: b } = item;
    return { key: item.key, sig: [b.kind === 'you' && b.from], make: () => said(s, item) };
  }
  const ids = item.kind === 'tools' ? item.blocks.map((t) => [t.id, s.chat?.ended[t.id]]) : item.inside.map((i) => i.key);
  return { key: item.key, sig: [ids, item.kind === 'work' && item.label, open], make: () => said(s, item) };
}

/** @returns {HTMLElement} */
function said(/** @type {Session} */ s, /** @type {Item} */ item) {
  if (item.kind === 'tools') return toolsNode(s, item);
  if (item.kind === 'work') {
    return folding(s, item.key, 'tool work', [item.label], () => el('div', '', ...item.inside.map((i) => said(s, i))));
  }
  const b = item.block;
  if (b.kind === 'agent') return prose(b.text);
  if (b.kind === 'note') return el('div', 'end', b.text);
  const text = b.kind === 'you' ? b.text : '';
  const me = el('div', 'me', text.length > LONG ? `${text.slice(0, LONG)}…` : text);
  const from = b.kind === 'you' && b.from !== host.pairing?.from ? `from ${b.from ?? 'desktop'}` : '';
  const all = text.length > LONG ? button('', ['Show all of it'], () => { me.textContent = text; all?.remove(); }) : null;
  return el('div', 'mw', me, ...(from || all ? [el('div', 'stat', ...(all ? [all] : []), from)] : []));
}

/** A line that opens. What is inside is made the first time, and stays open over a redraw. */
function folding(/** @type {Session} */ s, /** @type {string} */ key, /** @type {string} */ cls, /** @type {(string | Node)[]} */ line, /** @type {() => HTMLElement} */ inside) {
  const d = el('details', cls, el('summary', '', ICON.caret(), ...line));
  const fill = () => { if (d.open && d.childElementCount === 1) d.append(inside()); };
  d.open = s.unfolded.has(key);
  fill();
  d.ontoggle = () => {
    if (d.open) s.unfolded.add(key);
    else s.unfolded.delete(key);
    fill();
  };
  return d;
}

function toolsNode(/** @type {Session} */ s, /** @type {Extract<Item, { kind: 'tools' }>} */ item) {
  const [only] = item.blocks;
  if (only && item.blocks.length === 1) return toolNode(s, only);
  const failed = item.blocks.filter((t) => s.chat?.ended[t.id]).length;
  return folding(s, item.key, 'tool', [el('span', '', thread.summary(item.blocks)), ...(failed ? [el('b', '', `${failed} failed`)] : [])],
    () => el('div', 'steps', ...item.blocks.map((t) => toolNode(s, t))));
}
function toolNode(/** @type {Session} */ s, /** @type {Tool} */ t) {
  const line = [el('span', '', t.line ? `${t.name} ${t.line}` : t.name), ...(s.chat?.ended[t.id] ? [el('b', '', 'failed')] : [])];
  return folding(s, `tool ${t.id}`, 'tool', line, () => {
    const box = el('div', 'steps');
    void openTool(s, t, box);
    return box;
  });
}
async function openTool(/** @type {Session} */ s, /** @type {Tool} */ t, /** @type {HTMLElement} */ box) {
  const had = s.opened[t.id];
  if (!had) {
    box.textContent = online() ? 'Loading' : 'This is on the desktop.';
    if (!online()) return;
  }
  try {
    /** @type {import('../types').Opened} */
    const o = had && typeof had !== 'string' ? had : await host.call('thread_tool', { ...target(s), of: s.chat?.of, at: t.at, tool: t.id });
    // One that still runs has no output yet, so the next press asks again.
    if (o.output !== null) s.opened[t.id] = o;
    const changed = thread.change(o.input);
    const input = /** @type {any} */ (o.input);
    const command = typeof input?.command === 'string' ? `$ ${input.command}` : '';
    const words = o.output ?? '';
    box.replaceChildren(
      changed ? diff(changed.file, changed.lines) : el('pre', 'out', command || JSON.stringify(input, null, 1)),
      // An edit that worked says only that it did.
      ...(words && !(changed && !o.failed) ? [el('pre', 'out', words.length > OUTPUT_MAX ? `${words.slice(0, OUTPUT_MAX)}\n… the rest is on the desktop` : words)] : []),
    );
  } catch (e) {
    box.textContent = reason(e);
  }
}

/** @returns {Part} */
function linePart(/** @type {import('../types').Line} */ l) {
  return {
    key: `line ${l.at} ${l.session}`, sig: [l.st, l.why],
    make: () => {
      const note = l.st === 'sending' ? [el('span', '', 'Sending')]
        : l.st === 'queued' ? [el('span', '', 'Queued, goes in after this turn')]
        : l.st === 'failed' ? [
          button('er', [l.why ? `${l.why} Send it again.` : 'Not sent. Send it again.'], () => void lines.send(l).then(() => sync())),
          button('', ['Remove'], () => lines.drop(l)),
        ] : [];
      const stat = el('div', 'stat', ...note);
      stat.setAttribute('role', 'status');
      return el('div', 'mw', el('div', `me ${l.st === 'sent' ? '' : 'st'}`, l.text), ...(note.length ? [stat] : []));
    },
  };
}

/** @returns {Part} */
function queuedPart(/** @type {Session} */ s, /** @type {import('../types').Waiting} */ q) {
  const from = q.from && q.from !== host.pairing?.from ? ` from ${q.from}` : '';
  return {
    key: `queue ${q.id}`, sig: [q.text, from, online()],
    make: () => {
      const back = button('', ['Take it back'], () => void takeBack(s, q, back));
      back.disabled = !online();
      return el('div', 'mw', el('div', 'me st', q.text), el('div', 'stat', el('span', '', `Queued${from}, goes in after this turn`), back));
    },
  };
}
async function takeBack(/** @type {Session} */ s, /** @type {import('../types').Waiting} */ q, /** @type {HTMLButtonElement} */ b) {
  b.disabled = true;
  try {
    const { text } = await host.call('take_back', { ...target(s), line: q.id });
    s.queue = s.queue.filter((l) => l !== q);
    // To write on, over nothing that is there.
    s.text = s.text.trim() ? `${s.text}\n\n${text}` : text;
    keepTyped(s);
    if (now === s) msg().value = s.text;
  } catch (e) {
    s.trouble = reason(e);
    b.disabled = false;
  }
  draw();
}

/** Under the conversation: the question, or what goes on.
 *  @returns {Part[]} */
function footParts(/** @type {Session} */ s, /** @type {Row} */ row) {
  const can = online() && !s.answering;
  const ask = row.interaction;
  if (ask && ask.answer === null) {
    return [{
      key: `ask ${ask.id}`, sig: [can, s.answering],
      make: () => card(ask.question, ask.detail, ask.options.map((o) => ({
        label: o.label, sub: o.sub, can, chosen: s.answering === o.value,
        press: () => {
          if (!o.free) void answer(s, o.value, 'answer', { ask: ask.id, answer: o.value });
          else if (s.text.trim()) void answerInWords(s, s.text.trim());
          else msg().focus();
        },
      }))),
    }];
  }
  const asking = row.asking;
  if (asking) {
    const choose = canChoose(row);
    return [
      ...asking.questions.map((q, n) => /** @type {Part} */ ({
        key: `asking ${asking.id} ${n}`, sig: [can, choose, s.answering],
        make: () => card(q.question, null, q.options.map((o, i) => ({
          label: o.label, sub: o.description, can: can && choose, chosen: s.answering === `${i}`,
          press: () => void answer(s, `${i}`, 'choose', { question: asking.id, option: i }),
        }))),
      })),
      ...(choose ? [] : [desk('This takes more than one answer. Answer it at the desktop.')]),
    ];
  }
  if (row.state.state === 'your_turn' && row.state.reason === 'needs_permission') {
    return [{
      key: 'permission', sig: row.wants,
      make: () => card('The agent asks for a permission. Answer it at the desktop.', row.wants, []),
    }];
  }
  if (row.state.state === 'your_turn' && row.state.reason === 'needs_sign_in') return [desk('The agent needs you to sign in, at the desktop.')];
  if (row.state.state === 'your_turn' && row.state.reason === 'asked_a_question') return [desk('The agent asked a question. Answer it at the desktop.')];
  if (waitsOnYou(row)) return [desk('The agent waits for your answers on the desktop.')];
  if (isOver(row)) {
    return online() ? [{
      key: 'resume', sig: s.answering,
      make: () => {
        const b = button('pb', [s.answering ? 'Starting the agent' : 'Continue this chat'], () => void resume(s));
        b.disabled = !!s.answering;
        return b;
      },
    }] : [];
  }
  if (isWorking(row) && online()) {
    const words = s.stopping ? 'Stopping' : row.state.state === 'starting' ? 'Starting' : 'Working';
    return [{
      key: 'busy', sig: words,
      make: () => {
        const b = el('div', 'busy', el('span', 'dots', el('i'), el('i'), el('i')), el('span', '', words));
        b.setAttribute('role', 'status');
        return b;
      },
    }];
  }
  return [];
}
const desk = (/** @type {string} */ words) => /** @type {Part} */ ({ key: 'desk', sig: words, make: () => card(words, null, []) });

/** @param {string} question @param {string | null} detail
 *  @param {{ label: string, sub: string, can: boolean, chosen: boolean, press: () => void }[]} options */
function card(question, detail, options) {
  const body = detail ? [/^(diff --git|@@ |--- )/m.test(detail) ? diff('', detail.split('\n')) : el('pre', 'out', detail)] : [];
  return el('div', 'ask', el('h2', '', question), ...body, el('div', 'ops', ...options.map((o, i) => {
    const b = button(o.chosen ? 'op on' : 'op', [el('i', '', String(i + 1)), el('b', '', o.label), ...(o.sub ? [el('span', '', o.sub)] : [])], o.press);
    b.disabled = !o.can;
    return b;
  })));
}

function drawField() {
  const s = now;
  if (!s) return;
  const { say: hint, to } = field();
  const box = msg();
  const busy = s.kind === 'fresh' && s.starting;
  // Words that are there stay readable and can be written on, except under a send.
  box.disabled = busy || (!to && !s.text);
  box.placeholder = hint;
  box.style.height = '44px';
  box.style.height = `${Math.min(130, box.scrollHeight)}px`;
  const b = /** @type {HTMLButtonElement} */ ($('go'));
  const stops = s.kind === 'session' && canStop();
  if (b.dataset.does !== String(stops)) {
    b.dataset.does = String(stops);
    b.className = stops ? 'go stop' : 'go';
    b.replaceChildren(stops ? ICON.stop() : ICON.send());
    b.setAttribute('aria-label', stops ? 'Stop the agent' : 'Send');
  }
  b.disabled = stops ? s.kind === 'session' && s.stopping : !to || busy || !s.text.trim();

  const row = here()?.row;
  const suggest = s.kind === 'session' && to === 'line' && row && !isWorking(row) && !s.text && !lines.of(s.id).length && !s.queue.length
    ? thread.replies(s.chat?.blocks ?? []) : [];
  patch($('sug'), suggest.map((t, i) => ({
    key: String(i), sig: t, make: () => button('sg', [t], () => {
      if (now !== s || s.kind !== 'session') return;
      sentAt = Date.now();
      void say(s, t);
    }),
  })));

  /** @type {Part[]} */
  const draft = [];
  if (s.kind === 'session' && s.drafts && online() && (to === 'line' || to === 'answer')) {
    const other = otherDraft(s);
    const { desk: box } = s.drafts;
    if (other) {
      draft.push({ key: 'other', sig: other, make: () => el('div', 'draft', el('span', '', `Draft from ${other.from ?? 'desktop'}: ${other.text}`),
        button('', ['Continue here'], () => continueWith(s, other))) });
    } else if (box?.text) {
      draft.push({ key: 'desk', sig: box, make: () => el('div', 'draft', el('span', '', `Typed at the desktop: ${box.text}`),
        ...(box.whole ? [button('', ['Continue here'], () => void takeFromDesk(s))] : [])) });
    }
  }
  patch($('dr'), draft);
}
