// The keys of this phone, and what is sealed with them.
//
// The layouts are Happy's, because the relay is its server: `relay/keys.rs` is the other
// side of each of these, and `tools/e2e/relay.mjs` runs the two against each other.
// WebCrypto does what it can. The box is XSalsa20, which it has not, so that and the
// signature are TweetNaCl's.

const text = new TextEncoder();

export const b64 = (/** @type {Uint8Array} */ bytes) => {
  let out = '';
  // In pieces: one call takes no more arguments than the stack has room for.
  for (let i = 0; i < bytes.length; i += 8192) out += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return btoa(out);
};
/** Both alphabets, with or without padding. Throws on anything else. */
export const unb64 = (/** @type {string} */ said) =>
  Uint8Array.from(atob(said.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));

const join = (/** @type {(Uint8Array | number[])[]} */ ...parts) => {
  const all = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    all.set(p, at);
    at += p.length;
  }
  return all;
};

async function hmac(/** @type {Uint8Array<ArrayBuffer>} */ key, /** @type {Uint8Array<ArrayBuffer>} */ data) {
  const k = await crypto.subtle.importKey('raw', key, { name: 'HMAC', hash: 'SHA-512' }, false, ['sign']);
  return new Uint8Array(await crypto.subtle.sign('HMAC', k, data));
}

/** The pair an account opens its machines' keys with, from its one secret. */
export async function contentPair(/** @type {Uint8Array<ArrayBuffer>} */ secret) {
  const root = await hmac(text.encode('Happy EnCoder Master Seed'), secret);
  const seed = (await hmac(root.slice(32), join([0], text.encode('content')))).slice(0, 32);
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-512', seed));
  return nacl.box.keyPair.fromSecretKey(hash.slice(0, 32));
}

/** What shows the relay whose account this is. */
export function proof(/** @type {Uint8Array} */ secret) {
  const pair = nacl.sign.keyPair.fromSeed(secret);
  const challenge = nacl.randomBytes(32);
  return {
    publicKey: b64(pair.publicKey), challenge: b64(challenge),
    signature: b64(nacl.sign.detached(challenge, pair.secretKey)),
  };
}

/** The answer to a scanned code: the account's public key and the code's own secret, for
 *  nobody but the desktop that showed it. */
export function approval(/** @type {Uint8Array} */ to, /** @type {Uint8Array} */ account, /** @type {Uint8Array} */ secret) {
  const once = nacl.box.keyPair();
  const nonce = nacl.randomBytes(24);
  return b64(join(once.publicKey, nonce, nacl.box(join([0], account, secret), nonce, to, once.secretKey)));
}

/** A machine's key out of its box, or `null` for one that is not this account's. */
export function openMachineKey(/** @type {string} */ boxed, /** @type {Uint8Array} */ mine) {
  const all = unb64(boxed);
  return all[0] === 0 ? nacl.box.open(all.subarray(57), all.subarray(33, 57), all.subarray(1, 33), mine) : null;
}

export const machineKey = (/** @type {Uint8Array<ArrayBuffer>} */ key) =>
  crypto.subtle.importKey('raw', key, 'AES-GCM', false, ['encrypt', 'decrypt']);

export async function seal(/** @type {CryptoKey} */ key, /** @type {unknown} */ value) {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const body = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, key, text.encode(JSON.stringify(value)));
  return b64(join([0], iv, new Uint8Array(body)));
}

/** Throws when it was not sealed with this key. */
export async function open(/** @type {CryptoKey} */ key, /** @type {string} */ sealed) {
  const all = unb64(sealed);
  const body = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: all.slice(1, 13) }, key, all.slice(13));
  return JSON.parse(new TextDecoder().decode(body));
}
