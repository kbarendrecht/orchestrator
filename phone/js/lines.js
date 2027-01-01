// The lines written on this phone that the host does not show yet.
//
// Kept in storage, so one whose answer never came is still there after the app was closed,
// with a way to send it again. It goes when the conversation or the host's queue has it.

import { call, pairing, Refused } from './host.js';
import * as store from './store.js';

/** @typedef {import('../types').Line} Line */

/** How long an idle agent may take to write down what it was sent. */
const UNHEARD_MS = 60_000;

/** @type {Line[]} */
let lines = store.get('lines', []);
// The app was closed under these, so nobody heard the answer.
for (const l of lines) if (l.st === 'sending') l.st = 'failed';

/** @type {() => void} */
let changed = () => {};
export const onChange = (/** @type {() => void} */ fn) => { changed = fn; };
function keep() {
  store.put('lines', lines);
  changed();
}

export const of = (/** @type {string} */ session) => lines.filter((l) => l.session === session);
/** Keep only what [`unheard`](./thread.js) left of a session's. */
export function settle(/** @type {string} */ session, /** @type {Line[]} */ left) {
  const before = lines.length;
  lines = lines.filter((l) => l.session !== session || left.includes(l));
  if (lines.length !== before) keep();
}

export function add(/** @type {Omit<Line, 'id' | 'at' | 'st'>} */ line, /** @type {Line['st']} */ st = 'sending') {
  const l = { ...line, id: crypto.randomUUID(), at: Date.now(), st };
  lines.push(l);
  keep();
  return l;
}
export function drop(/** @type {Line} */ line) {
  lines = lines.filter((l) => l !== line);
  keep();
}

/** Send it, for the first time or again.
 *
 *  **The same request again when nobody knows whether the first arrived**, and the host
 *  then answers what it did the first time. A refused one is a new request: the host would
 *  only repeat the refusal. */
export async function send(/** @type {Line} */ line) {
  if (line.st === 'failed' && line.why) line.id = crypto.randomUUID();
  line.st = 'sending';
  delete line.why;
  keep();
  try {
    const { checkout, session, text } = line;
    const said = await call('send', { checkout, session, text, from: pairing?.from }, { id: line.id });
    line.st = said.told ? 'sent' : 'queued';
    line.at = Date.now();
  } catch (e) {
    line.st = 'failed';
    if (e instanceof Refused) line.why = e.message;
  }
  keep();
}

/** One that is in neither the conversation nor the queue, long after the host took it. A `/command` is not written down as it was typed, so
 *  nothing says whether that one arrived, and it only goes. */
export function giveUp(/** @type {string} */ session) {
  for (const l of of(session)) {
    if ((l.st !== 'sent' && l.st !== 'queued') || Date.now() - l.at < UNHEARD_MS) continue;
    if (l.text.startsWith('/')) drop(l);
    else {
      l.st = 'failed';
      l.why = 'The agent did not take this line.';
      keep();
    }
  }
}
