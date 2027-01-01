// The phone's app as the folder that GitHub Pages serves: `target/phone-site/`.
//
//   node tools/phone-site.mjs
//
// Nothing is bundled. The app takes the row's words, the badge and the markdown from the
// desktop's page (`web/js/`), so the folder keeps the repo's own paths and every import
// resolves as it does in the checkout. What is added is the list of files that the service
// worker keeps, with a version that is a hash of them.

import { createHash } from 'node:crypto';
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');

/** What the app is made of, by its path in the repo: everything in `phone/`, and each file
 *  of `web/` that one of those names. */
export function files() {
  const own = readdirSync(join(root, 'phone'), { recursive: true, withFileTypes: true })
    .filter((f) => f.isFile() && !f.name.endsWith('.d.ts'))
    .map((f) => relative(root, join(f.parentPath, f.name)));
  const shared = new Set();
  const follow = (/** @type {string} */ file) => {
    if (!/\.(js|css)$/.test(file) || file.includes('/vendor/')) return;
    const text = readFileSync(join(root, file), 'utf8');
    for (const [, a, b] of text.matchAll(/^(?:import|export) .*from '(\.[^']+)'|url\('(\.[^']+)'\)/gm)) {
      const to = relative(root, resolve(root, dirname(file), a ?? b ?? ''));
      if (!to.startsWith('web/') || shared.has(to)) continue;
      shared.add(to);
      follow(to);
    }
  };
  own.forEach(follow);
  return [...own, ...shared].sort();
}

/** Write the folder and answer where it is. */
export function build(out = join(root, 'target/phone-site')) {
  rmSync(out, { recursive: true, force: true });
  const all = files();
  const hash = createHash('sha256');
  for (const f of all) {
    hash.update(f).update(readFileSync(join(root, f)));
    mkdirSync(dirname(join(out, f)), { recursive: true });
    cpSync(join(root, f), join(out, f));
  }
  // The font's licence travels with the font.
  for (const l of ['geist-OFL.txt', 'jetbrains-mono-OFL.txt']) cpSync(join(root, 'web/vendor/fonts', l), join(out, 'web/vendor/fonts', l));
  cpSync(join(root, 'LICENSE'), join(out, 'LICENSE'));
  const kept = ['./', ...all.filter((f) => f !== 'phone/sw.js' && f !== 'phone/index.html' && !f.endsWith('.txt'))
    .map((f) => relative('phone', f))];
  const sw = readFileSync(join(root, 'phone/sw.js'), 'utf8');
  const filled = sw.replace("const VERSION = 'dev';", `const VERSION = '${hash.digest('hex').slice(0, 12)}';`)
    .replace('const FILES = [];', `const FILES = ${JSON.stringify(kept)};`);
  if (!filled.includes('"./"') || filled.includes("'dev'")) throw new Error('phone/sw.js has no VERSION or FILES to fill in');
  writeFileSync(join(out, 'phone/sw.js'), filled);
  writeFileSync(join(out, '.nojekyll'), '');
  writeFileSync(join(out, 'index.html'), '<!doctype html><meta charset="utf-8"><title>orchestrator</title><meta http-equiv="refresh" content="0;url=phone/">\n');
  return out;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) console.log(build());
