// What the Grill and Preview tabs show before their skill has run: the question as
// the agent's bubble, and a bar under it to answer in.
//
// On the tab rather than in a dialog, because the tab is where the answer shows
// next and the bar is where you type once it runs. Shared by `grill.js` and
// `annotate.js`, and its own module because the first already imports the second.

import { activeCheckout, callOn, checkoutOf, el, reason, toast } from './core.js';

/** @typedef {import('../snapshot').SessionView} SessionView */
/** @typedef {'grill' | 'preview'} Skill */

const START = {
  grill: { ask: 'What should the agent grill you on?', placeholder: 'empty: the work in front of it', done: 'started; the agent prepares round 1' },
  preview: { ask: 'What should the agent show you?', placeholder: 'empty: the screen it is about to change', done: 'started; the agent captures a page to show' },
};

/** Topics typed and not started yet, per session and skill, so a repaint, a tab
 *  switch or a refused start gives the words back. Page memory only. */
const drafts = /** @type {Map<string, string>} */ (new Map());

/** Type a skill's start into the session. Answers whether it went. */
async function start(/** @type {SessionView} */ s, /** @type {Skill} */ skill, /** @type {string} */ topic) {
  try {
    const r = await callOn(checkoutOf(s.id) ?? activeCheckout(), `/api/session/${s.id}/grill/start`, { skill, topic });
    toast(r.via === 'queue' ? 'sent to the waiting agent' : START[skill].done);
    return true;
  } catch (e) {
    toast(`${skill}: ${reason(e)}`, true);
    return false;
  }
}

/** The question, as the agent's bubble. */
export const startQuestion = (/** @type {Skill} */ skill) => el('div', 'gr-msg gr-agent', START[skill].ask);

/** The bar that answers it. */
export function startBar(
  /** @type {SessionView} */ s,
  /** @type {Skill} */ skill,
  /** @type {{ placeholder?: string, ok?: string, started?: () => void }} */ { placeholder = START[skill].placeholder, ok = 'Start', started } = {},
) {
  const draft = `${s.id} ${skill}`;
  const foot = el('div', 'gr-bar');
  const row = foot.appendChild(el('div', 'gr-barrow'));
  const input = /** @type {HTMLInputElement} */ (row.appendChild(el('input', 'gr-topic')));
  input.value = drafts.get(draft) ?? '';
  input.placeholder = placeholder;
  input.setAttribute('aria-label', `topic for a new ${skill}`);
  input.oninput = () => { drafts.set(draft, input.value); };
  const go = /** @type {HTMLButtonElement} */ (row.appendChild(el('button', 'oqsend', ok)));
  go.type = 'button';
  go.dataset.submit = '';
  const begin = async () => {
    if (go.disabled) return;
    go.disabled = true;
    const went = await start(s, skill, input.value.trim());
    go.disabled = false;
    if (!went) return;
    drafts.delete(draft);
    input.value = '';
    started?.();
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
  /** @type {HTMLInputElement | null} */ (pane.querySelector('.gr-topic'));
