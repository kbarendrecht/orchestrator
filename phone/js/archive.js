// The past conversations of one project, asked for when you open them.

import * as host from './host.js';
import { $, badge, button, el, ICON, patch, why } from './ui.js';
import { clock, dotOf, nameOf, outage } from './words.js';

/** @typedef {{ row: import('../types').Row, project: import('../types').Project }} Past */

/** What was asked for last, and which project's that is. */
let of = '';
/** @type {import('../types').Past[] | null} */
let rows = null;
let trouble = '';

async function load(/** @type {string} */ path) {
  if (of !== path) [of, rows] = [path, null];
  try {
    const { sessions } = await host.call('archived', { checkout: path });
    if (of === path) [rows, trouble] = [sessions, ''];
  } catch (e) {
    trouble = e instanceof Error ? e.message : String(e);
  }
}

/** One of them, by its id.
 *  @returns {Promise<Past | null>} */
export async function find(/** @type {string} */ path, /** @type {string} */ id) {
  if (of !== path || !rows) await load(path);
  const project = host.list.checkouts.find((c) => c.path === path);
  const row = rows?.find((r) => r.id === id);
  return row && project ? { row, project } : null;
}

export async function show(/** @type {string} */ path, /** @type {(hash: string) => void} */ go) {
  const project = host.list.checkouts.find((c) => c.path === path);
  const box = el('div');
  $('page').replaceChildren(el('div', 'past',
    el('div', 'past-head', button('back', [ICON.back()], () => go('back'), 'All sessions'),
      ...(project ? [badge(project, host.list.checkouts)] : []), el('h1', '', 'Archived')), box));
  const draw = () => {
    const none = trouble || outage() ? '' : rows ? 'Nothing is archived here.' : 'Loading';
    const said = outage() ? 'The archive is on the desktop.' : trouble;
    patch(box, [
      ...(said ? [{ key: 'why', sig: said, make: () => why(said) }] : []),
      ...(!rows?.length && none ? [{ key: 'none', sig: none, make: () => el('div', 'none', none) }] : []),
      ...(project ? rows ?? [] : []).map((r) => ({
        key: r.id, sig: [r.title],
        make: () => button('s', [
          el('i', dotOf(r, /** @type {any} */ (project))), el('span', 'n', nameOf(r, /** @type {any} */ (project))),
          el('span', 'w', clock(Date.now() - r.created_ms)),
        ], () => go(`#p/${encodeURIComponent(path)}/${r.id}`)),
      })),
    ]);
  };
  if (of !== path) [of, rows] = [path, null];
  draw();
  await load(path);
  if (box.isConnected) draw();
}
