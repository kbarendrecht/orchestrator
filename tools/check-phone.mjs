// The phone's app, where a type check and a browser say nothing.
//
//   * its colours are the desktop's: `phone/app.css` has its own `:root`, because it ships
//     apart from the page, and a shade that drifts is one nobody would look for;
//   * every class it styles is one it makes;
//   * how a conversation is folded, which is a pure function with the cases in it.
//
// Run by `mise run check-web`.

import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { change, items, lasted, merge, replies, summary, unheard } from '../phone/js/thread.js';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const read = (/** @type {string} */ p) => readFileSync(`${root}/${p}`, 'utf8');
const bare = (/** @type {string} */ css) => css.replace(/\/\*[\s\S]*?\*\//g, '');

// --- colours ---
const colours = (/** @type {string} */ css) => new Map(
  [...bare(css).matchAll(/(--[a-z0-9-]+):\s*(#[0-9a-fA-F]{6})\b/g)].map((m) => [m[1], m[2].toLowerCase()]));
const phone = read('phone/app.css');
const [theirs, ours] = [colours(read('web/app.css')), colours(phone)];
assert.ok(ours.size > 15, 'no colours found in phone/app.css');
for (const [name, value] of ours) assert.equal(value, theirs.get(name), `${name} in phone/app.css is not web/app.css's`);

// --- classes ---
const src = [...readdirSync(`${root}/phone/js`).map((f) => `phone/js/${f}`), 'phone/index.html', 'web/js/row.js'].map(read).join('\n');
const classes = new Set([...bare(phone).replace(/url\([^)]*\)/g, '').matchAll(/\.([A-Za-z][A-Za-z0-9_-]*)/g)].map((m) => m[1]));
const dead = [...classes].filter((c) => !new RegExp(`\\b${c}\\b`).test(src));
assert.deepEqual(dead, [], 'phone/app.css styles classes that nothing makes');

// --- the conversation ---
let at = 0;
const block = (/** @type {number} */ s, /** @type {any} */ what) => ({ at: (at += 10), n: 0, when: new Date(s * 1000).toISOString(), ...what });
const you = (s, text) => block(s, { kind: 'you', text, from: null });
const agent = (s, text, suggested = []) => block(s, { kind: 'agent', text, replies: suggested });
const tool = (s, name) => block(s, { kind: 'tool', id: `t${at}`, name, line: '' });
const note = (s, text) => block(s, { kind: 'note', text });
const shape = (all) => all.map((i) => (i.kind === 'work' ? [i.label, shape(i.inside)] : i.kind === 'tools' ? i.blocks.length : i.kind));

const turn = [you(0, 'go'), tool(1, 'Read'), tool(2, 'Bash'), agent(3, 'half way'), tool(4, 'Edit'), agent(360, 'done', ['a', 'b', 'c', 'd'])];
assert.deepEqual(shape(items(turn, false)), ['you', ['Worked for 6m', [2, 'agent', 1]], 'agent']);
assert.deepEqual(shape(items(turn, true)), ['you', 2, 'agent', 1, 'agent'], 'one that goes on is in full');
assert.deepEqual(shape(items([...turn, you(400, 'more'), tool(401, 'Read')], true)),
  ['you', ['Worked for 6m', [2, 'agent', 1]], 'agent', 'you', 1], 'and only the last one goes on');
assert.deepEqual(shape(items([you(0, 'go'), agent(1, 'yes')], false)), ['you', 'agent'], 'an answer alone has nothing to fold');
assert.deepEqual(shape(items([you(0, 'go'), tool(1, 'Bash'), note(2, 'Interrupted')], false)), ['you', 1, 'note'], 'nor has a turn with no answer');
assert.deepEqual(shape(items([tool(1, 'Bash'), agent(61, 'x'), note(62, 'an error')], false)), [['Worked for 1m', [1]], 'agent', 'note'], 'a page may begin inside a turn');
assert.deepEqual(replies(turn), ['a', 'b', 'c']);
assert.deepEqual(replies([...turn, you(9, 'x')]), []);
assert.equal(summary([tool(0, 'Read'), tool(0, 'Read'), tool(0, 'Bash'), tool(0, 'Odd')]), 'Read 2 files, ran 1 command, used 1 tool');
assert.deepEqual([400, 59_000, 3_600_000, 5_400_000].map(lasted), ['1s', '59s', '1h 0m', '1h 30m']);

const page = (blocks, more = {}) => ({ of: 'one', blocks, ended: [], start: null, end: blocks.at(-1)?.at ?? 0, more: false, ...more });
const first = merge(null, 'k', page(turn.slice(2), { start: 30, ended: [{ id: 't', failed: true }] }), 'newest');
const older = merge(first, 'k', page(turn.slice(0, 2)), 'before');
assert.deepEqual([older.blocks, older.start, older.end], [turn, null, turn.at(-1)?.at]);
const newer = merge(older, 'k', page([agent(500, 'new')]), 'after');
assert.deepEqual([newer.blocks.length, newer.ended.t], [7, true]);
assert.equal(merge(newer, 'k', page([you(0, 'x')], { of: 'two' }), 'after').blocks.length, 1, 'another conversation replaces it');

const line = (text, after, of = 'one') => ({ text, after, of });
const said = { ...newer, blocks: [you(600, 'yes'), you(700, 'yes'), you(800, 'a\n\nb')] };
const [one, two] = said.blocks;
assert.deepEqual(unheard([line('yes', one.at + 1)], said, []), [], 'the second of two');
assert.equal(unheard([line('yes', two.at + 1)], said, []).length, 1, 'an older line with these words is another one');
assert.equal(unheard([line('yes', 0), line('yes', 0), line('yes', 0)], said, []).length, 1, 'one prompt is one line');
assert.deepEqual(unheard([line('a', 0), line('b', 0)], said, []), [], 'lines that waited together are one prompt');
assert.deepEqual(unheard([line('later', 0)], said, [{ id: 'q', text: 'later', from: null }]), [], 'the host has it in its queue');
assert.deepEqual(unheard([line('yes', two.at + 1, 'before /clear')], said, []), [], 'a place in another conversation says nothing');

assert.deepEqual(change({ file_path: 'a', old_string: 'x\ny', new_string: 'z' }), { file: 'a', lines: ['-x', '-y', '+z'] });
assert.deepEqual(change('*** Begin Patch\n*** Update File: a.rs\n@@\n-x\n+y\n*** End Patch'), { file: 'a.rs', lines: ['@@', '-x', '+y'] });
assert.deepEqual(change({ file_path: 'a', content: 'x\n' }), { file: 'a', lines: ['+x'] });
assert.equal(change({ command: 'ls' }), null);

// --- a press on a notification, which no browser here can be made to do ---
/** @type {Record<string, (e: any) => void>} */
const on = {};
const press = async (/** @type {any[]} */ open, /** @type {any} */ data) => {
  /** @type {any[]} */
  const did = [];
  const app = { postMessage: (/** @type {any} */ m) => did.push(m), focus: () => did.push('focus') };
  const self = {
    addEventListener: (/** @type {string} */ name, /** @type {any} */ fn) => { on[name] = fn; },
    clients: { matchAll: async () => open.map(() => app), openWindow: async (/** @type {string} */ to) => did.push(to) },
  };
  runInNewContext(read('phone/sw.js'), { self, location: { origin: 'https://x' } });
  /** @type {Promise<any> | undefined} */
  let all;
  on.notificationclick?.({ notification: { close: () => did.push('close'), data }, waitUntil: (/** @type {any} */ p) => { all = p; } });
  await all;
  // Through JSON, because what the worker made has another realm's prototypes.
  return JSON.parse(JSON.stringify(did));
};
assert.deepEqual(await press([], { session: 's1' }), ['close', './#s/s1'], 'it starts the app on its session');
assert.deepEqual(await press([1], { session: 's1' }), ['close', { open: 's1' }, 'focus'], 'or the app that is open goes there');
assert.deepEqual(await press([], {}), ['close', './'], 'and one that names no session opens the list');

console.log(`check-phone: ok (${ours.size} colours, ${classes.size} classes)`);
