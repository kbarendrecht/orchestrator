// The desktop, as this phone knows it: on a relay, or away, and the list it said last.
//
// A phone suspends the socket in the background and says nothing about it, so coming back
// ([`wake`]) asks again rather than trusting what is open.

import { machineKey, open as unseal, openMachineKey, contentPair, proof, seal, unb64, b64 } from './keys.js';
import { open as connectTo } from './socket.js';
import * as store from './store.js';

/** @typedef {import('../types').List} List */
/** @typedef {import('../types').Pairing} Pairing */

/** The desktop's own sentence. Anything else that is thrown here is a connection that
 *  failed, and then nobody knows whether the desktop did what was asked. */
export class Refused extends Error {}

/** How long an answer may take. The relay waits 15 s for a desktop that is away. */
const WITHIN = 20_000;
const START_WITHIN = 65_000;
/** What a phone that comes back gives a socket that may be dead. */
const WAKE_WITHIN = 6_000;
const AGAIN_MAX = 15_000;

/** @type {Pairing | null} */
export let pairing = store.get('pairing', null);
/** @type {List} */
export let list = store.get('list', { rev: 0, checkouts: [] });
/** When the desktop answered last, by this phone's clock. */
export let seen = store.get('seen', 0);
/** `relay`: no connection. `away`: the relay is there and the desktop is not. `gone`: the
 *  desktop ended the pairing. `started` is before the first answer, which draws no alarm.
 *  @type {'started' | 'relay' | 'away' | 'on' | 'gone'} */
export let state = 'started';

/** @type {(() => void)[]} */
const listeners = [];
export const onChange = (/** @type {() => void} */ fn) => { listeners.push(fn); };
const changed = () => { for (const fn of listeners) fn(); };

/** @type {ReturnType<typeof connectTo> | null} */
let socket = null;
/** @type {CryptoKey | null} */
let key = null;
/** @type {ReturnType<typeof setTimeout> | undefined} */
let again;
let wait = 1_000;
/** @type {(() => void)[]} */
let waiters = [];

function become(/** @type {typeof state} */ next) {
  if (next === 'on') {
    for (const go of waiters) go();
    waiters = [];
  }
  if (state === next) return;
  state = next;
  changed();
}

/** A relay that answers nothing and one that answers "no" are not the same thing. */
export async function http(/** @type {string} */ relay, /** @type {string} */ route, /** @type {string | null} */ token, /** @type {object} */ body) {
  const res = await fetch(relay + route, {
    method: body ? 'POST' : 'GET',
    headers: { ...(body && { 'content-type': 'application/json' }), ...(token && { authorization: `Bearer ${token}` }) },
    ...(body && { body: JSON.stringify(body) }),
    cache: 'no-store', credentials: 'omit', referrerPolicy: 'no-referrer', signal: AbortSignal.timeout(WITHIN),
  });
  if (!res.ok) throw new Refused(res.status === 401 ? 'token' : `the relay answered ${res.status}`);
  return res.json();
}

export async function signIn(/** @type {string} */ relay, /** @type {Uint8Array} */ secret) {
  const { token } = await http(relay, '/v1/auth', null, proof(secret));
  if (typeof token !== 'string') throw new Refused('the relay did not accept this phone');
  return token;
}

/** The one desktop of this account, or `null`.
 *  @returns {Promise<{ id: string, key: Uint8Array<ArrayBuffer>, active: boolean, activeAt: number, rev: number, name: string } | null>} */
export async function desktop(/** @type {string} */ relay, /** @type {string} */ token, /** @type {Uint8Array<ArrayBuffer>} */ secret) {
  const mine = (await contentPair(secret)).secretKey;
  for (const m of await http(relay, '/v1/machines', token, /** @type {any} */ (null))) {
    const raw = m.dataEncryptionKey && openMachineKey(m.dataEncryptionKey, mine);
    if (!raw) continue;
    const k = await machineKey(raw);
    const rev = m.daemonState ? (await unseal(k, m.daemonState)).rev : 0;
    return { id: m.id, key: raw, active: !!m.active, activeAt: m.activeAt, rev, name: (await unseal(k, m.metadata)).name };
  }
  return null;
}

/** Take a pairing and go. */
export function start(/** @type {Pairing | null} */ p = pairing) {
  pairing = p;
  store.put('pairing', p);
  if (p) connect();
}

/** Forget the desktop and everything it said. */
export async function forget() {
  const old = socket;
  pairing = key = socket = null;
  old?.close();
  clearTimeout(again);
  list = { rev: 0, checkouts: [] };
  seen = 0;
  state = 'started';
  store.forget();
  await store.forgetChats();
}

export function rename(/** @type {string} */ from) {
  if (!pairing) return;
  pairing = { ...pairing, from };
  store.put('pairing', pairing);
}

function connect() {
  const p = pairing;
  if (!p || socket) return;
  clearTimeout(again);
  const mine = connectTo(p.relay, { token: p.token, clientType: 'user-scoped' }, {
    up: () => void look(p).catch((e) => lost(e.message === 'token' ? 'token' : 'look')),
    event: (name, arg) => { if (socket === mine) void heard(name, arg).catch(() => { /* not ours to read */ }); },
    down: (why) => lost(why),
  });
  socket = mine;

  function lost(/** @type {string} */ why) {
    if (socket !== mine) return;
    socket = null;
    mine.close();
    become('relay');
    const soon = async () => {
      // A relay whose own secret was changed does not know the token any more. The
      // account is the key pair, so the same one signs in again.
      if (p && /token|auth/i.test(why)) {
        const token = await signIn(p.relay, unb64(p.secret)).catch(() => null);
        if (token && pairing === p) {
          start({ ...p, token });
          return;
        }
      }
      connect();
    };
    again = setTimeout(() => void soon(), wait);
    wait = Math.min(wait * 2, AGAIN_MAX);
  }
}

/** Connected: is the desktop there? */
async function look(/** @type {Pairing} */ p) {
  const found = await desktop(p.relay, p.token, unb64(p.secret));
  if (pairing !== p) return;
  wait = 1_000;
  if (!found || found.id !== p.machine) return become('gone');
  key = await machineKey(unb64(p.key));
  if (!found.active) return become('away');
  // One that does not answer is away, and says so itself when it is back.
  await refresh().catch(() => {});
}

async function heard(/** @type {string} */ name, /** @type {any} */ arg) {
  if (!pairing || !key) return;
  if (name === 'ephemeral' && arg.type === 'machine-activity' && arg.id === pairing.machine) {
    if (!arg.active) become('away');
    else if (state !== 'on') await refresh();
  }
  const body = arg?.body;
  if (name === 'update' && body?.t === 'update-machine' && body.machineId === pairing.machine && body.daemonState) {
    const { rev } = await unseal(key, body.daemonState.value);
    if (rev !== list.rev || state !== 'on') await refresh();
  }
}

let asking = false;
let more = false;
/** Ask for the list. One at a time: a change while it is under way asks once more. */
async function refresh(/** @type {number} */ within = WITHIN) {
  if (asking) {
    more = true;
    return;
  }
  asking = true;
  try {
    do {
      more = false;
      const said = /** @type {List} */ (await ask('snapshot', {}, { within }));
      list = said;
      store.put('list', said);
    } while (more);
    become('on');
    changed();
  } catch (e) {
    // The relay says at once that nobody registered the method.
    if (socket) become('away');
    throw e;
  } finally {
    asking = false;
  }
}

/** Back in front of you, or back on a network. */
export function wake() {
  if (!pairing) return;
  wait = 1_000;
  if (!socket) return connect();
  const mine = socket;
  if (key) void refresh(WAKE_WITHIN).catch(() => { if (socket === mine) mine.close(); });
}

const connected = () => new Promise((/** @type {(v?: unknown) => void} */ resolve, reject) => {
  if (state === 'on' && socket) return resolve();
  waiters.push(resolve);
  setTimeout(() => reject(new Error(state === 'relay' ? 'no connection with the relay' : 'the desktop is not there')), 8_000);
});

/** Ask the desktop something. `id` is the request's own: the same one again gets the first
 *  answer, so a line whose answer was lost is not sent twice.
 *  @param {string} method @param {object} params @param {{ id?: string }} [how] @returns {Promise<any>} */
export async function call(method, params, { id } = {}) {
  await connected();
  return ask(method, params, { id, within: method === 'start' || method === 'resume' ? START_WITHIN : WITHIN });
}

/** @param {string} method @param {object} params @param {{ id?: string | undefined, within: number }} how @returns {Promise<any>} */
async function ask(method, params, { id = crypto.randomUUID(), within }) {
  if (!socket || !key || !pairing) throw new Error('no connection with the relay');
  const sealed = await seal(key, { id, at: Date.now(), method: `orchd.${method}`, params });
  const said = await socket.ask('rpc-call', { method: `${pairing.machine}:orchd`, params: sealed }, within);
  if (!said?.ok) throw new Error('the desktop is not there');
  const answer = await unseal(key, said.result);
  seen = Date.now();
  store.put('seen', seen);
  if (answer.error) throw new Refused(answer.error);
  return answer.ok;
}

/** The project and the row of a session, or `null` when the desktop has it no more. */
export function find(/** @type {string} */ session) {
  for (const project of list.checkouts) {
    const row = project.sessions.find((s) => s.id === session);
    if (row) return { project, row };
  }
  return null;
}

export const newSecret = () => b64(nacl.randomBytes(32));
