// Notifications on this phone. The desktop sends them (`relay/push.rs`) to an address that
// this browser makes, and `sw.js` shows them.

import * as host from './host.js';
import * as store from './store.js';

/** Turned on here, and not taken back. The browser's own permission is another thing. */
const wanted = () => store.get('push', false);

/** @returns {'none' | 'refused' | 'on' | 'off'} */
export function state() {
  // Safari on iOS has none of these outside an app on the home screen.
  if (!('serviceWorker' in navigator) || !('PushManager' in window) || !('Notification' in window)) return 'none';
  if (Notification.permission === 'denied') return 'refused';
  return wanted() && Notification.permission === 'granted' ? 'on' : 'off';
}

const same = (/** @type {ArrayBuffer | null | undefined} */ a, /** @type {Uint8Array} */ b) =>
  !!a && a.byteLength === b.length && new Uint8Array(a).every((x, i) => x === b[i]);

/** Give the desktop this browser's address. `hello` makes it say so in a notification. */
async function give(/** @type {boolean} */ hello) {
  const { key } = await host.call('push_key', {});
  const mine = unb64url(key);
  const { pushManager } = await navigator.serviceWorker.ready;
  let sub = await pushManager.getSubscription();
  // One made for the desktop of an earlier pairing: this one cannot send to it.
  if (sub && !same(sub.options.applicationServerKey, mine)) {
    await sub.unsubscribe();
    sub = null;
  }
  sub ??= await pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: mine });
  const { endpoint, keys } = sub.toJSON();
  await host.call('push_on', { endpoint, p256dh: keys?.p256dh, auth: keys?.auth, hello });
}
const unb64url = (/** @type {string} */ s) =>
  Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));

/** Call it from a press, and first: iOS asks nothing once something else was waited for. */
export async function on() {
  if (await Notification.requestPermission() !== 'granted') {
    throw new Error('This phone does not allow notifications for this app. Allow them in its settings.');
  }
  await give(true);
  store.put('push', true);
}

export async function off() {
  store.put('push', null);
  const reg = await navigator.serviceWorker?.getRegistration();
  await (await reg?.pushManager?.getSubscription())?.unsubscribe();
  await host.call('push_off', {});
}

let given = false;
/** Once for each start: a browser may change the address and tell nobody. */
export async function renew() {
  if (given || state() !== 'on') return;
  given = true;
  await give(false).catch(() => { given = false; });
}

/** You are in this session now, so what was said of it is old. */
export async function seen(/** @type {string} */ session) {
  const reg = await navigator.serviceWorker?.getRegistration();
  for (const n of await reg?.getNotifications?.({ tag: session }) ?? []) n.close();
}
