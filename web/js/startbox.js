// What the Refine tab shows before its skill has run: the question as the agent's
// bubble, and a bar under it to answer in.
//
// On the tab rather than in a dialog, because the tab is where the answer shows
// next and the bar is where you type once it runs.

import { activeCheckout, callOn, checkoutOf, el, reason, toast } from './core.js';

/** @typedef {import('../snapshot').SessionView} SessionView */

/** Topics typed and not started yet, per session, so a repaint, a tab
 *  switch or a refused start gives the words back. Page memory only. */
const drafts = /** @type {Map<string, string>} */ (new Map());

/** Type the skill's start into the session. Answers whether it went. */
async function start(/** @type {SessionView} */ s, /** @type {string} */ topic) {
  try {
    const r = await callOn(checkoutOf(s.id) ?? activeCheckout(), `/api/session/${s.id}/refine/start`, { topic });
    toast(r.via === 'queue' ? 'sent to the waiting agent' : 'started; the agent prepares round 1');
    return true;
  } catch (e) {
    toast(`refine: ${reason(e)}`, true);
    return false;
  }
}

/** The question, as the agent's bubble. */
export const startQuestion = () => el('div', 'rf-msg rf-agent', 'What do you want to refine?');

/** The bar that answers it. */
export function startBar(
  /** @type {SessionView} */ s,
  /** @type {{ placeholder?: string, ok?: string }} */ { placeholder = 'empty: the work in front of it', ok = 'Start' } = {},
) {
  const foot = el('div', 'rf-bar');
  const row = foot.appendChild(el('div', 'rf-barrow'));
  const input = /** @type {HTMLInputElement} */ (row.appendChild(el('input', 'rf-topic')));
  input.value = drafts.get(s.id) ?? '';
  input.placeholder = placeholder;
  input.setAttribute('aria-label', 'topic for a new refinement');
  input.oninput = () => { drafts.set(s.id, input.value); };
  const go = /** @type {HTMLButtonElement} */ (row.appendChild(el('button', 'oqsend', ok)));
  go.type = 'button';
  go.dataset.submit = '';
  const begin = async () => {
    if (go.disabled) return;
    go.disabled = true;
    const went = await start(s, input.value.trim());
    go.disabled = false;
    if (!went) return;
    drafts.delete(s.id);
    input.value = '';
  };
  go.onclick = () => { void begin(); };
  input.onkeydown = (e) => {
    if (e.key === 'Enter' && !e.isComposing && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      void begin();
    }
  };
  return foot;
}

/** The topic box in a pane, when that is what the pane shows. */
export const topicIn = (/** @type {HTMLElement} */ pane) =>
  /** @type {HTMLInputElement | null} */ (pane.querySelector('.rf-topic'));
