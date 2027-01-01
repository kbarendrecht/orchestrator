// The list: the desktop's rail, with every size for a thumb.

import { prSeverity, stateClass } from '../../web/js/row.js';
import * as host from './host.js';
import * as store from './store.js';
import { $, badge, button, el, ICON, link, mark, patch } from './ui.js';
import { clock, dotOf, fresh, nameOf, outage, wordOf } from './words.js';

/** @typedef {import('../types').Project} Project */
/** @typedef {import('./ui.js').Part} Part */

/** @type {(hash: string) => void} */
let go = () => {};
/** Which session was open last, which is the marked row. */
let last = store.get('last', '');
/** @type {Record<string, boolean>} */
const shut = store.get('shut', {});
let term = '';

export function wire(/** @type {(hash: string) => void} */ to) {
  go = to;
  $('mark').append(mark());
  $('find').prepend(ICON.find());
  $('tosettings').append(ICON.settings());
  $('tosettings').onclick = () => go('#settings');
  const field = /** @type {HTMLInputElement} */ ($('q'));
  field.oninput = () => {
    term = field.value.trim().toLowerCase();
    draw();
  };
}

export function opened(/** @type {string} */ session) {
  if (last === session) return;
  last = session;
  store.put('last', last);
}
export const lastOpened = () => last;

function fold(/** @type {string} */ what) {
  shut[what] = !shut[what];
  store.put('shut', shut);
  draw();
}

const matches = (/** @type {string} */ text) => !term || text.toLowerCase().includes(term);

export function draw() {
  const { checkouts } = host.list;
  const off = outage();
  const bar = $('listbar');
  bar.hidden = !off;
  if (off) bar.replaceChildren(el('b', '', off), ` Last contact ${host.seen ? clock(host.seen) : 'never'}. You can read, but not send.`);

  const drafts = fresh();
  /** @type {Part[]} */
  const parts = [];
  for (const p of checkouts) {
    const rows = p.sessions.filter((s) => matches(`${nameOf(s, p)} ${s.branch ?? ''}`));
    const mine = ['worktree', 'main'].filter((place) => drafts[`${place}|${p.path}`] && !term);
    if (term && !rows.length) continue;
    parts.push({
      key: p.path, sig: [p.name, p.colour, p.band, p.identicon, checkouts.length, p.sessions.length, shut[p.path], p.live],
      make: () => {
        const b = button('co', [ICON.caret(), badge(p, checkouts), el('b', '', p.name), el('small', '', p.live ? String(p.sessions.length) : 'down')], () => fold(p.path));
        b.setAttribute('aria-expanded', String(!shut[p.path]));
        return b;
      },
    });
    if (shut[p.path]) continue;
    for (const s of rows) {
      const [name, word, dot, tone] = [nameOf(s, p), wordOf(s, p), dotOf(s, p), stateClass(s, p)];
      parts.push({
        key: s.id, sig: [name, word, dot, tone, s.id === last],
        make: () => {
          const b = button('s', [el('i', dot), el('span', 'n', name), el('span', `w ${tone}`, word)], () => go(`#s/${s.id}`));
          if (s.id === last) b.setAttribute('aria-current', 'true');
          return b;
        },
      });
    }
    for (const place of mine) {
      const text = drafts[`${place}|${p.path}`]?.text ?? '';
      parts.push({
        key: `${place}|${p.path}`, sig: [text],
        make: () => button('s', [el('i', 'dot ring'), el('span', 'n', text), el('span', 'w', 'draft')], () => go(newIn(place, p))),
      });
    }
    if (!term) {
      parts.push({
        key: `+${p.path}`, sig: [],
        make: () => el('div', 'add',
          button('', [ICON.plus(), 'Worktree'], () => go(newIn('worktree', p))),
          button('', [ICON.plus(), 'Main'], () => go(newIn('main', p))),
          button('', [ICON.archive(), 'Archived'], () => go(`#a/${encodeURIComponent(p.path)}`))),
      });
    }
  }
  if (!parts.length) {
    const words = term ? 'No conversation matches.' : host.state === 'started' ? 'Connecting to the desktop.' : 'No project is open on the desktop.';
    parts.push({ key: 'none', sig: words, make: () => el('div', 'none', words) });
  }
  patch($('rows'), parts);
  drawPrs();
}

const newIn = (/** @type {string} */ place, /** @type {Project} */ p) => `#n/${place}/${encodeURIComponent(p.path)}`;

/** The pane at the foot: the PRs of the project you were last in, with nothing to press
 *  but the PR itself. */
function drawPrs() {
  const { checkouts } = host.list;
  const p = host.find(last)?.project ?? checkouts[0];
  $('prs').hidden = !p?.prs.length;
  if (!p?.prs.length) return;
  /** @type {Part[]} */
  const parts = [{
    key: 'head', sig: [p.name, p.colour, p.band, p.identicon, checkouts.length, p.prs.length, shut.prs],
    make: () => {
      const b = button('co', [ICON.caret(), el('b', '', 'PRs'), badge(p, checkouts), el('small', '', String(p.prs.length))], () => fold('prs'));
      b.setAttribute('aria-expanded', String(!shut.prs));
      return b;
    },
  }];
  if (!shut.prs) {
    for (const pr of p.prs) {
      const dot = `dot sdot ${prSeverity(pr)}`;
      const inside = () => [el('i', dot), el('em', '', `#${pr.number}`), el('span', '', pr.title)];
      const session = pr.session;
      parts.push({
        key: String(pr.number), sig: [pr.title, dot, pr.session],
        make: () => {
          if (session && host.find(session)) return button('pr', inside(), () => go(`#s/${session}`));
          const a = link(pr.url, ' ', 'pr');
          a.replaceChildren(...inside());
          return a;
        },
      });
    }
  }
  patch($('prs'), parts);
}
