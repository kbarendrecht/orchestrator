// The few Socket.IO packets a relay and this phone say to each other, over one WebSocket.
//
// Engine.IO 4 puts one digit before a packet and Socket.IO 5 a second one. Written here,
// as `relay/wire.rs` is on the host's side, because the published client is a 40 KB bundle
// of transports this page never uses, next to the keys.

/** How long a relay may be silent past its own ping before it is gone. */
const SLACK_MS = 10_000;
const CONNECT_MS = 12_000;

/** @typedef {{ up: () => void, event: (name: string, arg: any) => void, down: (why: string) => void }} Hear */

/** One connection. It does not come back by itself: `down` is called once, whatever ended
 *  it, and a new one is the caller's. */
export function open(/** @type {string} */ relay, /** @type {object} */ auth, /** @type {Hear} */ hear) {
  const ws = new WebSocket(`${relay.replace(/^http/, 'ws')}/v1/updates/?EIO=4&transport=websocket`);
  /** @type {Map<number, (answer: any, lost?: string) => void>} */
  const asked = new Map();
  let next = 0;
  let over = false;
  let silence = CONNECT_MS;
  let timer = setTimeout(() => end('the relay does not answer'), CONNECT_MS);

  function end(/** @type {string} */ why) {
    if (over) return;
    over = true;
    clearTimeout(timer);
    ws.close();
    for (const answer of asked.values()) answer(null, why);
    asked.clear();
    hear.down(why);
  }

  ws.onclose = () => end('the connection with the relay was lost');
  ws.onerror = () => end('the relay cannot be reached');
  ws.onmessage = ({ data }) => {
    if (over || typeof data !== 'string') return;
    clearTimeout(timer);
    timer = setTimeout(() => end('the relay went silent'), silence);
    const rest = data.slice(1);
    if (data[0] === '0') {
      const { pingInterval = 25_000, pingTimeout = 20_000 } = JSON.parse(rest);
      silence = pingInterval + pingTimeout + SLACK_MS;
      ws.send(`40${JSON.stringify(auth)}`);
    } else if (data[0] === '2') ws.send('3');
    else if (data[0] === '1') end('the relay closed the connection');
    else if (data[0] === '4') message(rest);
  };

  function message(/** @type {string} */ packet) {
    const [, kind = '', id = '', body = ''] = /^(\d)(\d*)([\s\S]*)$/.exec(packet) ?? [];
    if (kind === '0') hear.up();
    else if (kind === '1') end('the relay ended the connection');
    else if (kind === '4') end(JSON.parse(body || '{}').message || 'the relay refused this phone');
    else if (kind === '2') {
      const [name, arg] = JSON.parse(body);
      hear.event(name, arg);
    } else if (kind === '3') {
      asked.get(+id)?.(JSON.parse(body)[0]);
      asked.delete(+id);
    }
  }

  return {
    close: () => end('closed'),
    /** Send an event and wait for its answer. Rejects after `within`, and then nobody
     *  knows whether it arrived. */
    ask: (/** @type {string} */ name, /** @type {object} */ arg, /** @type {number} */ within) =>
      new Promise((/** @type {(answer: any) => void} */ resolve, reject) => {
        if (over) return reject(new Error('there is no connection with the relay'));
        const id = next++;
        const late = setTimeout(() => {
          asked.delete(id);
          reject(new Error('the desktop did not answer in time'));
        }, within);
        asked.set(id, (answer, lost) => {
          clearTimeout(late);
          if (lost) reject(new Error(lost));
          else resolve(answer);
        });
        ws.send(`42${id}${JSON.stringify([name, arg])}`);
      }),
  };
}
