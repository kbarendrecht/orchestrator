// Every element id in the page is unique, the ones `index.html` writes and the
// ones a module sets with `.id = '…'`.
//
// A second element with a taken id breaks nothing loudly: `getElementById` hands
// back the first one, so the module that owns the second draws into somebody
// else's pane and its own stays empty.

import { readdirSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');

/** @type {Map<string, string[]>} */
const seen = new Map();
const add = (/** @type {string} */ id, /** @type {string} */ where) => seen.set(id, [...(seen.get(id) ?? []), where]);

for (const m of readFileSync(`${root}/web/index.html`, 'utf8').matchAll(/\sid="([^"]+)"/g)) add(m[1], 'web/index.html');
const scripts = ['web/app.js', ...readdirSync(`${root}/web/js`).filter((f) => f.endsWith('.js')).map((f) => `web/js/${f}`)];
for (const file of scripts) {
  for (const m of readFileSync(`${root}/${file}`, 'utf8').matchAll(/\.id = '([^']+)'/g)) add(m[1], file);
}

const twice = [...seen].filter(([, where]) => where.length > 1);
for (const [id, where] of twice) console.error(`check-ids: #${id} is set in ${where.join(', ')}`);
if (twice.length) process.exit(1);
console.log(`check-ids: ok (${seen.size} ids)`);
