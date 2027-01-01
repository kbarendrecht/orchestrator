// What this app says about a session, over what the two pages share (`web/js/row.js`).

import { awaitsAnswer, isArchived, isStopped, refineWaiting, reviewWaiting, rowName, sessionDot, stateLabel } from '../../web/js/row.js';
import { find, state } from './host.js';
import * as store from './store.js';

/** @typedef {import('../types').Row} Row */
/** @typedef {import('../types').Project} Project */

export const nameOf = (/** @type {Row} */ s, /** @type {Project} */ of) => rowName(s, of);
export const wordOf = (/** @type {Row} */ s, /** @type {Project} */ of, full = false) => stateLabel(s, of, full);
export const dotOf = (/** @type {Row} */ s, /** @type {Project} */ of) => sessionDot(s, of);

/** An agent that cannot go on until you do something: what the count by the back arrow is
 *  of. A turn that only ended is not one. */
export const waitsOnYou = (/** @type {Row} */ s) => awaitsAnswer(s) || !!s.interaction || refineWaiting(s) || reviewWaiting(s);
export const isOver = (/** @type {Row} */ s) => isArchived(s) || (isStopped(s) && !s.asleep);
export const isWorking = (/** @type {Row} */ s) => s.state.state === 'working' || s.state.state === 'starting';

/** Main takes one session, unless the project says otherwise. Its holder's name, or `null`. */
export function mainHolder(/** @type {Project} */ p) {
  if (p.several_in_main || !p.main_held_by) return null;
  const held = find(p.main_held_by);
  return held ? nameOf(held.row, p) : 'another session';
}

export const online = () => state === 'on';
/** Why nothing can be sent, as a heading and a line, or `null`. */
export function outage() {
  if (state === 'on' || state === 'started') return null;
  return state === 'away' ? 'The desktop is closed.' : state === 'gone' ? 'This phone is not paired any more.' : 'No connection with the relay.';
}
/** "14:02", or the day as well when it was another one. */
export function clock(/** @type {number} */ ms) {
  const d = new Date(ms);
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  return d.toDateString() === new Date().toDateString() ? time : `${d.toLocaleDateString([], { day: 'numeric', month: 'short' })} ${time}`;
}

/** What you wrote for a session that does not exist yet, one for each place. `id` is the
 *  request it goes out with, kept so a lost answer starts no second one.
 *  @typedef {{ text: string, id: string, at: number }} Fresh */
/** @returns {Record<string, Fresh>} */
export const fresh = () => store.get('fresh', {});
export function keepFresh(/** @type {string} */ place, /** @type {string} */ text, /** @type {boolean} */ same = false) {
  const all = fresh();
  const had = all[place];
  if (text.trim()) all[place] = { text, id: same && had ? had.id : crypto.randomUUID(), at: had?.at ?? Date.now() };
  else delete all[place];
  store.put('fresh', all);
}
