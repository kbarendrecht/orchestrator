/* The Phone tab of the settings: this desktop on a relay, where a phone can find it.
 *
 * The pairing is the host's (`orchd_serve::relay`). This module shows the three things it
 * can be, and asks again every two seconds while the tab is open, because what ends a
 * pairing code is a press on another device. */

import { $, callHost, copyText, ctl, getHost, reason } from './core.js';

/** @typedef {{ state: 'off' | 'pairing' | 'paired', url?: string, public_url?: string,
 *    link?: string, code?: { size: number, path: string }, online?: boolean, why: string | null }} Relay */

let poll = 0;
/** The code on the screen, so a poll does not draw it again. */
let drawn = '';
/** Why the last press was refused. It stays until the next one: the host does not keep it. */
let refused = '';

/** Ask the host and draw the answer. */
export async function load() {
  clearTimeout(poll);
  try {
    draw(/** @type {Relay} */ (await getHost('/api/host/relay')));
  } catch (e) {
    say(`could not read the pairing: ${reason(e)}`);
  }
  if (!$('settings').hidden) poll = window.setTimeout(() => void load(), 2000);
}

function say(/** @type {string} */ why) {
  // Only a change, or a screen reader says the same line every two seconds.
  if ($('setphonewhy').textContent !== why) $('setphonewhy').textContent = why;
}

function draw(/** @type {Relay} */ relay) {
  $('setphoneoff').hidden = relay.state !== 'off';
  $('setphonepairing').hidden = relay.state !== 'pairing';
  $('setphonepaired').hidden = relay.state !== 'paired';
  // Without a line there is still a word, because the first try takes a moment.
  say(refused || relay.why || (relay.state === 'paired' && !relay.online ? 'connecting' : ''));
  const link = relay.link ?? '';
  if (drawn !== link) {
    drawn = link;
    $('setphonelink').textContent = link;
    $('setphonecode').replaceChildren(...(relay.code ? [picture(relay.code)] : []));
  }
  if (relay.state !== 'paired') return;
  const state = $('setphonestate');
  state.textContent = relay.online ? 'online' : 'offline';
  state.className = `voice-model ${relay.online ? 'ready' : 'failed'}`;
  const [here, there] = [relay.url ?? '', relay.public_url ?? ''];
  $('setphoneat').textContent = here === there ? here : `${here} (phone: ${there})`;
}

/** Dark on white in every theme, with the four squares of margin a scanner needs. */
function picture(/** @type {{ size: number, path: string }} */ { size, path }) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', `-4 -4 ${size + 8} ${size + 8}`);
  svg.setAttribute('shape-rendering', 'crispEdges');
  svg.setAttribute('role', 'img');
  svg.setAttribute('aria-label', 'pairing code');
  const squares = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  squares.setAttribute('d', path);
  svg.append(squares);
  return svg;
}

async function press(/** @type {HTMLButtonElement} */ button, /** @type {string} */ route, /** @type {object} */ body = {}) {
  button.disabled = true;
  refused = '';
  try {
    await callHost(`/api/host/relay/${route}`, body);
  } catch (e) {
    refused = reason(e);
  }
  button.disabled = false;
  await load();
}

export function wire() {
  const pair = ctl('setphonepair');
  const show = () => press(pair, 'pair', {
    url: ctl('setphoneurl').value,
    public_url: ctl('setphonepublic').value || null,
  });
  pair.onclick = () => void show();
  for (const id of ['setphoneurl', 'setphonepublic']) {
    ctl(id).onkeydown = (/** @type {KeyboardEvent} */ e) => { if (e.key === 'Enter') void show(); };
  }
  for (const id of ['setphonecancel', 'setphoneunpair']) {
    ctl(id).onclick = () => void press(ctl(id), 'unpair');
  }
  ctl('setphonecopy').onclick = () => void copyText(drawn);
}

/** Between two times that the host hears you are here. It forgets you after two minutes. */
const HERE_MS = 20_000;
/** Tell the host whether somebody is at this desktop: then a phone gets no notification. */
export function watchDesk() {
  let last = 0;
  const tell = (/** @type {boolean} */ here) => {
    last = here ? Date.now() : 0;
    void callHost('/api/host/desk', { here }).catch(() => { /* the next key says it again */ });
  };
  const used = () => { if (document.hasFocus() && Date.now() - last > HERE_MS) tell(true); };
  for (const type of ['keydown', 'pointerdown', 'pointermove', 'wheel']) {
    addEventListener(type, used, { capture: true, passive: true });
  }
  addEventListener('focus', used);
  // Later, because a frame in this page takes the focus from the window too.
  addEventListener('blur', () => setTimeout(() => { if (!document.hasFocus()) tell(false); }));
}
