// What this phone keeps: the pairing, the last list, what you typed, and the newest part
// of each conversation.
//
// The words are not encrypted. Their key would have to lie beside them, next to the
// account's secret, so it would protect nothing: the phone's own lock does that.

const PREFIX = 'orchd.';

/** Reads and writes that fail are a phone with no room or a private window: the app then
 *  works and forgets. @template T @param {string} name @param {T} otherwise @returns {T} */
export function get(name, otherwise) {
  try {
    const said = localStorage.getItem(PREFIX + name);
    return said === null ? otherwise : JSON.parse(said);
  } catch (e) {
    return otherwise;
  }
}
export function put(/** @type {string} */ name, /** @type {unknown} */ value) {
  try {
    if (value === null) localStorage.removeItem(PREFIX + name);
    else localStorage.setItem(PREFIX + name, JSON.stringify(value));
    return true;
  } catch (e) {
    return false;
  }
}

/** Everything but the chats, which [`forgetChats`] does. */
export function forget() {
  try {
    for (const name of Object.keys(localStorage)) if (name.startsWith(PREFIX)) localStorage.removeItem(name);
  } catch (e) { /* nothing was kept */ }
}

/** How many blocks of one conversation stay. What is before them is asked for again. */
const KEPT = 200;

/** @type {Promise<IDBDatabase> | null} */
let opening = null;
const db = () => (opening ??= new Promise((resolve, reject) => {
  const ask = indexedDB.open('orchd', 1);
  ask.onupgradeneeded = () => ask.result.createObjectStore('chats', { keyPath: 'key' });
  ask.onsuccess = () => resolve(ask.result);
  ask.onerror = () => reject(new Error('this browser keeps no chats'));
}));

/** @template T @param {IDBTransactionMode} mode @param {(chats: IDBObjectStore) => IDBRequest<T>} work
 *  @returns {Promise<T | undefined>} */
async function chats(mode, work) {
  try {
    const store = (await db()).transaction('chats', mode).objectStore('chats');
    return await new Promise((resolve, reject) => {
      const ask = work(store);
      ask.onsuccess = () => resolve(ask.result);
      ask.onerror = () => reject(ask.error ?? new Error('the chats cannot be read'));
    });
  } catch (e) {
    return undefined;
  }
}

/** @returns {Promise<import('../types').Chat | undefined>} */
export const chat = (/** @type {string} */ key) => chats('readonly', (s) => s.get(key));
export async function keepChat(/** @type {import('../types').Chat} */ c) {
  const cut = c.blocks.length - KEPT;
  const first = cut > 0 ? c.blocks[cut] : undefined;
  // A page is asked for before an offset, and the blocks of one offset stay together.
  const blocks = first ? c.blocks.filter((b) => b.at >= first.at) : c.blocks;
  await chats('readwrite', (s) => s.put({ ...c, blocks, start: first ? first.at : c.start }));
}
export const forgetChats = () => chats('readwrite', (s) => s.clear());
/** Keep only these, so a session that is gone does not stay on the phone. */
export async function keepOnly(/** @type {Set<string>} */ keys) {
  for (const key of await chats('readonly', (s) => s.getAllKeys()) ?? []) {
    if (typeof key === 'string' && !keys.has(key)) await chats('readwrite', (s) => s.delete(key));
  }
}
