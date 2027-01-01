// Pairing with a desktop, and what else there is to set on this phone.

import * as host from './host.js';
import { approval, b64, contentPair, unb64 } from './keys.js';
import * as push from './push.js';
import * as store from './store.js';
import { $, button, el, mark, why } from './ui.js';
import { clock, outage } from './words.js';

/** How long the desktop may take to show up after the code was answered. */
const TAKEN_MS = 30_000;

/** @type {() => void} */
let done = () => {};
/** @type {() => void} */
let stopCamera = () => {};
/** Which page is drawn, so a list that moves does not draw over what you type. */
let drawn = '';

export const wire = (/** @type {() => void} */ paired) => { done = paired; };

/** An installed app on iOS has a storage of its own, apart from the browser's. */
const isApple = /iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.userAgent.includes('Macintosh') && navigator.maxTouchPoints > 1);
const installed = () => matchMedia('(display-mode: standalone)').matches || 'standalone' in navigator && navigator.standalone === true;

const guess = () => {
  const agent = navigator.userAgent;
  if (/iPad/.test(agent) || (isApple && /Macintosh/.test(agent))) return 'iPad';
  if (isApple) return 'iPhone';
  return /Android/.test(agent) ? 'Android phone' : 'browser';
};

/** What is in a code, or the sentence that says what is wrong with it. */
export function read(/** @type {string} */ code) {
  const bad = 'This is not a pairing code. Copy the whole line from Settings, Phone.';
  const text = code.trim();
  if (!text.startsWith('orchd:pair?')) throw new Error(bad);
  const q = new URLSearchParams(text.slice(text.indexOf('?')));
  const relay = (q.get('relay') ?? '').replace(/\/+$/, '');
  /** @type {Uint8Array[]} */
  let parts = [];
  try {
    parts = ['key', 'secret'].map((k) => unb64(q.get(k) ?? ''));
  } catch (e) { /* said below */ }
  const [key, secret] = parts;
  if (key?.length !== 32 || secret?.length !== 32 || !relay) throw new Error(bad);
  // The browser refuses the others from a page on https, and says nothing that helps.
  if (!/^https:\/\//.test(relay) && !/^http:\/\/(localhost|127\.0\.0\.1)(:|$)/.test(relay)) {
    throw new Error('The phone needs an https address for the relay. Set one under "Address for the phone" on the desktop.');
  }
  return { relay, key, secret };
}

/** Answer a code: a new account on its relay, for this phone and that desktop. */
async function pair(/** @type {string} */ code, /** @type {string} */ from) {
  const { relay, key, secret } = read(code);
  const mine = unb64(host.newSecret());
  let token = '';
  try {
    token = await host.signIn(relay, mine);
    await host.http(relay, '/v1/auth/response', token, {
      publicKey: b64(key), response: approval(key, (await contentPair(mine)).publicKey, secret),
    });
  } catch (e) {
    if (e instanceof host.Refused) throw e;
    throw new Error('The relay cannot be reached from this phone.');
  }
  for (const until = Date.now() + TAKEN_MS; Date.now() < until;) {
    const found = await host.desktop(relay, token, mine).catch(() => null);
    if (found) {
      return { relay, secret: b64(mine), token, machine: found.id, key: b64(found.key), desktop: found.name, from };
    }
    await new Promise((resolve) => setTimeout(resolve, 1_000));
  }
  throw new Error('The desktop did not take this phone. Show a new code there and scan that one.');
}

export function close() {
  stopCamera();
  drawn = '';
}

/** The first page: no desktop yet, or one that ended the pairing. */
export function showPair() {
  const gone = host.state === 'gone';
  if (drawn === `pair ${gone}`) return;
  drawn = `pair ${gone}`;
  const name = el('input');
  name.value = host.pairing?.from ?? guess();
  name.maxLength = 40;
  name.id = 'from';
  const code = el('textarea');
  code.id = 'code';
  code.rows = 2;
  code.placeholder = 'orchd:pair?…';
  code.spellcheck = false;
  code.autocapitalize = 'off';
  const say = el('div');
  const view = el('div', 'camera');
  view.hidden = true;
  let busy = false;
  const go = async (/** @type {string} */ text) => {
    if (busy) return;
    busy = true;
    stopCamera();
    say.replaceChildren(el('div', 'stat', 'Pairing with the desktop'));
    try {
      const paired = await pair(text, name.value.trim() || guess());
      await host.forget();
      // Asked for once there is something to lose. Without it a browser may clear the keys.
      void navigator.storage?.persist?.();
      host.start(paired);
      drawn = '';
      done();
    } catch (e) {
      say.replaceChildren(why(e instanceof Error ? e.message : String(e)));
    }
    busy = false;
  };
  const scan = button('pb', ['Scan the code'], () => {
    if (!view.hidden) return stopCamera();
    say.replaceChildren();
    void look(view, scan).then((text) => { if (text) void go(text); }, (e) => {
      stopCamera();
      say.replaceChildren(why(e instanceof Error ? e.message : String(e)));
    });
  });
  $('page').replaceChildren(el('div', '',
    mark(), el('h1', '', 'Pair with your desktop'),
    ...(gone ? [el('p', '', 'The desktop ended the pairing with this phone. What it kept is still here until you pair again.')] : []),
    ...(isApple && !installed() ? [el('section', '', el('h2', '', 'First, add this app to the home screen'),
      el('p', '', 'In Safari: Share, then Add to Home Screen. Open it from there and pair in it. It does not share a pairing that you make here in the browser.'))] : []),
    el('section', '', el('h2', '', 'The name of this phone'), el('p', '', 'The desktop shows it at each line that you send from here.'), name),
    el('section', '', el('h2', '', 'Scan the code on your desktop'),
      el('p', '', 'On the desktop: Settings, Phone, Show the code.'), scan, view,
      el('label', '', 'Or paste the code', code), button('pb', ['Pair'], () => void go(code.value)), say),
  ));
  name.setAttribute('aria-label', 'The name of this phone');
}

/** The camera until it sees a code. iOS has no detector of its own, so it gets a library. */
async function look(/** @type {HTMLElement} */ view, /** @type {HTMLButtonElement} */ b) {
  const video = el('video');
  video.playsInline = true;
  video.muted = true;
  let over = false;
  /** @type {MediaStream | null} */
  let stream = null;
  stopCamera = () => {
    over = true;
    for (const t of stream?.getTracks() ?? []) t.stop();
    view.hidden = true;
    view.replaceChildren();
    b.textContent = 'Scan the code';
    stopCamera = () => {};
  };
  b.textContent = 'Stop the camera';
  view.hidden = false;
  view.replaceChildren(video);
  try {
    stream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: 'environment' } });
  } catch (e) {
    throw new Error('The camera is not available. Allow it for this app, or paste the code.');
  }
  if (over) {
    for (const t of stream.getTracks()) t.stop();
    return '';
  }
  video.srcObject = stream;
  await video.play();
  const detect = await detector(video);
  while (!over) {
    const text = await detect().catch(() => '');
    if (text) return text;
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  return '';
}

/** @returns {Promise<() => Promise<string>>} */
async function detector(/** @type {HTMLVideoElement} */ video) {
  const Own = window.BarcodeDetector;
  if (Own && (await Own.getSupportedFormats()).includes('qr_code')) {
    const d = new Own({ formats: ['qr_code'] });
    return async () => (await d.detect(video))[0]?.rawValue ?? '';
  }
  if (!window.jsQR) {
    await new Promise((resolve, reject) => {
      const s = el('script');
      // The one script that is not there from the start: 250 KB for one scan.
      /** @type {any} */ (s).src = policy.createScriptURL('vendor/jsqr.js');
      s.onload = resolve;
      s.onerror = () => reject(new Error('The scanner did not load. Paste the code.'));
      document.head.append(s);
    });
  }
  const canvas = el('canvas');
  const draw = canvas.getContext('2d', { willReadFrequently: true });
  return () => {
    const [w, h] = [video.videoWidth, video.videoHeight];
    if (!w || !draw) return Promise.resolve('');
    [canvas.width, canvas.height] = [w, h];
    draw.drawImage(video, 0, 0);
    return Promise.resolve(window.jsQR?.(draw.getImageData(0, 0, w, h).data, w, h)?.data ?? '');
  };
}
/** The CSP takes a script's address only from here, and here is one address.
 *  @type {{ createScriptURL: (url: string) => unknown }} */
const policy = /** @type {any} */ (window).trustedTypes?.createPolicy('orchd', {
  createScriptURL: (/** @type {string} */ url) => {
    if (url !== 'vendor/jsqr.js' && url !== 'sw.js') throw new TypeError(url);
    return url;
  },
}) ?? { createScriptURL: (/** @type {string} */ url) => url };
export const ownScript = (/** @type {string} */ url) => /** @type {string} */ (policy.createScriptURL(url));

/** @param {() => void} again Draw the page again. */
function notifications(again) {
  const state = push.state();
  const say = el('div');
  const head = el('h2', '', 'Notifications');
  if (state === 'none') {
    return el('section', '', head, el('p', '', isApple && !installed()
      ? 'They need this app on the home screen. In Safari: Share, then Add to Home Screen.'
      : 'This browser has none.'));
  }
  if (state === 'refused') {
    return el('section', '', head, el('p', '', 'This phone does not allow them for this app. Allow them in the settings of the phone.'));
  }
  const b = button('pb', [state === 'on' ? 'Turn notifications off' : 'Turn notifications on'], () => {
    b.disabled = true;
    say.replaceChildren();
    void (state === 'on' ? push.off() : push.on()).then(again, (e) => {
      b.disabled = false;
      say.replaceChildren(why(e instanceof Error ? e.message : String(e)));
    });
  });
  return el('section', '', head,
    el('p', '', 'When a session is done or waits for you, and you are not at the desktop. It says the name and the state of the session, and not the question.'), b, say);
}

/** The settings. Drawn again on every change of the connection, and not while you type. */
export function showSettings(/** @type {() => void} */ back) {
  const p = host.pairing;
  const sig = `settings ${push.state()} ${host.state} ${host.seen ? clock(host.seen) : ''}`;
  if (!p || drawn === sig || document.activeElement?.id === 'from') return;
  drawn = sig;
  const name = el('input');
  name.id = 'from';
  name.value = p.from;
  name.maxLength = 40;
  name.setAttribute('aria-label', 'The name of this phone');
  name.onchange = () => host.rename(name.value.trim() || guess());
  const wipe = button('pb', ['Remove chats from this phone'], () => {
    wipe.disabled = true;
    void store.forgetChats().then(() => { wipe.textContent = 'Removed from this phone'; });
  });
  // A second press and not a dialog: a browser's own may not show in an installed app.
  let sure = false;
  const end = button('pb', ['Unpair this phone'], () => {
    if (!sure) {
      sure = true;
      end.textContent = 'Press again to remove the keys, the chats and your drafts';
      return;
    }
    void push.off().catch(() => { /* the desktop hears it from the push service */ }).then(host.forget).then(() => location.replace('./'));
  });
  $('page').replaceChildren(el('div', '',
    button('pb back-to', ['All sessions'], back),
    el('h1', '', 'This phone'),
    el('section', '', el('h2', '', p.desktop), el('p', '', `${outage() ?? 'Connected.'} ${host.seen ? `Last contact ${clock(host.seen)}.` : ''}`),
      el('p', '', `Over ${p.relay}. The relay passes sealed messages and cannot read them.`)),
    el('section', '', el('h2', '', 'The name of this phone'), el('p', '', 'The desktop shows it at each line that you send from here.'), name),
    notifications(() => { drawn = ''; showSettings(back); }),
    el('section', '', el('h2', '', 'Chats on this phone'),
      el('p', '', 'The newest part of each chat that you opened stays here, so you can read it when the desktop is closed. It is not encrypted: the lock of the phone protects it.'), wipe),
    el('section', '', el('h2', '', 'Pairing'), el('p', '', 'Unpair it on the desktop as well, in Settings, Phone.'), end),
  ));
}
