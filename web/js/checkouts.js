// The open projects, as the host keeps them: open one, close, rename, reorder,
// reopen. The rail draws them; this asks the host to change them.

import { CHECKOUTS, callHost, chooseBox, closeMenu, el, getHost, icon, isArchived, justClosedOn, openPanel, promptBox, reason, snapshotOf, terms, toast } from './core.js';
import * as Open from './open.js';
import * as Term from './term.js';

export function addCheckoutButton() {
  const btn = el('button', 'railbtn addco');
  // A folder, drawn: the verb is opening one, and the `+` it had said "add a row".
  btn.append(icon('addic', 1.5, FOLDER), 'Open project');
  btn.title = 'Open another project beside this one';
  /* **A panel that opens up from the button**, as wide as the rail: each recent
     project by name with its path beside it, since two checkouts of one repository
     share a name and differ exactly in the path, then Browse under a line. */
  btn.onclick = async () => {
    if (justClosedOn(btn)) return;     // this press put the panel away
    let recent = [];
    try {
      ({ recent } = await getHost('/api/host/recent'));
    } catch (e) {
      // The list is a convenience; the dialog still works without it.
      toast(reason(e), true);
    }
    const row = (/** @type {HTMLElement[]} */ parts, /** @type {() => void} */ run) => {
      const b = el('button', 'ctxmenu-item oprow');
      b.setAttribute('role', 'menuitem');
      b.append(...parts);
      b.onclick = () => { closeMenu(); run(); };
      return b;
    };
    /** @type {HTMLElement[]} */
    const rows = [];
    if (recent.length) rows.push(el('div', 'opgrp', 'Recent'));
    for (const r of recent.slice(0, 8)) {
      const p = /** @type {{ path: string, name?: string }} */ (r);
      rows.push(row([el('span', 'opname2', p.name || p.path), el('span', 'oppath2', homeless(p.path), p.path)],
        () => void addCheckout(p.path)));
    }
    if (recent.length) rows.push(el('div', 'opsep'));
    rows.push(row([icon('addic', 1.5, FOLDER), el('span', 'opname2 browse', 'Browse for a folder\u2026')],
      () => void browseForCheckout()));
    openPanel(btn, rows);
  };
  return btn;
}

/** A folder, drawn: the button's own glyph, and Browse's in its panel. */
const FOLDER = 'M2.5 4.5a1 1 0 0 1 1-1h3l1.5 1.5h4.5a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1z';

/** A path with the home directory as `~`, the way a shell prints it. The page
 *  cannot ask for `$HOME`, so it is the first two parts of a Linux or macOS home. */
const homeless = (/** @type {string} */ p) => p.replace(/^\/(?:home|Users)\/[^/]+(?=\/|$)/, '~');

/** Raise the native folder dialog, then review what came back.
 *
 *  A cancelled dialog answers with no path, which is an answer rather than an
 *  error. In a browser tab there is no window to raise one from, and the host
 *  says so in the sentence every other window route uses.
 *
 *  **Through the review, which is the half this journey never had.** A folder the
 *  host has never seen has no config written for it, and the base branch, the
 *  GitHub repo, the environment tool and the repo's own dev processes are exactly
 *  what a first look can answer and a person cannot be expected to type. That step
 *  used to exist only on the first-run page, so it ran once per install and never
 *  for a checkout added from here.
 */
export async function browseForCheckout() {
  try {
    const { path } = await callHost('/api/host/pick');
    if (path) await Open.reviewAndAdd(path);
  } catch (e) {
    toast(reason(e), true);
  }
}

/** Ask the host to open a checkout, answering its one question if it asks.
 *
 *  **The question is whether to resume.** Closing a checkout keeps its session
 *  records — closing is a statement about the window, not a decision about
 *  conversations — so a path coming back is exactly when "resume those, or start
 *  empty" has to be asked rather than assumed.
 *
 *  @param {string} path
 *  @param {boolean} [resume]
 */
/** @returns {Promise<void>} */
export async function addCheckout(/** @type {string} */ path, /** @type {boolean | undefined} */ resume) {
  try {
    const { result } = await callHost('/api/host/checkout',
      resume === undefined ? { path } : { path, resume });
    if (result.added === 'ask') {
      const n = result.sessions;
      const yes = await chooseBox(
        `Resume ${n} conversation${n === 1 ? '' : 's'} in ${result.path}?\n\n`
        + 'They were live when this checkout was last closed. Resuming reopens each '
        + 'one at its prompt; it re-runs nothing.',
        { ok: 'Resume', other: 'Start empty' });
      // `Esc` is neither answer: the checkout stays closed rather than opening
      // one of the two ways nobody chose.
      if (yes !== null) await addCheckout(path, yes);
      return;
    }
    toast(`opened ${result.checkout.name}`);
  } catch (e) {
    toast(reason(e), true);
  }
}

/** Close a checkout, or start its daemon again when it is down.
 *
 *  Symmetric down to the last one, which is the host's rule and not the page's to
 *  soften: an empty host is the first-run page. It does not ask — the body says
 *  why, and `confirmBox` in `core.js` carries the rule.
 *
 *  @param {import('./core.js').Target} c
 */
export async function closeCheckout(c) {
  /* **No confirm: nothing here is lost.** The worktrees and branches stay on disk
     and the conversations are kept, so reopening the checkout offers to resume
     them — which is the rule this UI now holds to, that a box is for work that
     cannot be got back. What it *costs* is still worth saying, so the count moved
     from a question into the toast: one agent or six is the difference between a
     misclick you shrug at and one you want to know about. */
  const live = (snapshotOf(c.path)?.sessions ?? []).filter((s) => !isArchived(s)).length;
  try {
    await callHost('/api/host/checkout/close', { path: c.path });
    // Every terminal in that checkout is pointed at a daemon that has stopped.
    for (const [key, entry] of [...terms]) {
      if (entry.checkout.path === c.path) Term.close(c, key.slice(key.indexOf('\u0000') + 1));
    }
    toast(live
      ? `closed ${c.name} — ${live} session${live === 1 ? '' : 's'} stopped, and kept`
      : `closed ${c.name}`);
  } catch (e) {
    toast(reason(e), true);
  }
}

/** Call a checkout what you call it. The name is the host's, so the folder does
 *  not change; an empty name goes back to the folder's.
 *
 *  @param {import('./core.js').Target} c */
export async function renameCheckout(c) {
  const name = await promptBox('Name this project', { value: c.name, placeholder: 'the folder name', ok: 'Rename' });
  /* Unchanged is not a rename: storing it would pin a computed name like `w/app`,
     which then outlives the collision it was only long because of. */
  if (name === null || name.trim() === c.name) return;
  try {
    await callHost('/api/host/checkout/label', { path: c.path, name });
  } catch (e) {
    toast(reason(e), true);
  }
}

/** The order with `moved` put on one side of `onto`, or `null` when that is the
 *  order there already is: a drop there does nothing, so the rail draws no line.
 *
 *  @param {string} moved
 *  @param {string} onto
 *  @param {'before' | 'after'} side
 *  @returns {string[] | null}
 */
export function orderWith(moved, onto, side) {
  const now = CHECKOUTS.map((c) => c.path);
  const paths = now.filter((p) => p !== moved);
  const at = paths.indexOf(onto);
  if (at < 0) return null;
  paths.splice(side === 'after' ? at + 1 : at, 0, moved);
  return paths.every((p, i) => p === now[i]) ? null : paths;
}

/** Tell the host the order the projects should be in.
 *
 *  The whole order goes up, not a pair: the host stores a list, and sending it the
 *  list it should end with is one round trip that cannot half-apply.
 *
 *  @param {string[]} paths  the order `orderWith` answered
 *  @returns {Promise<boolean>} whether the host took it; the rail redraws when not
 */
export async function reorderCheckouts(paths) {
  try {
    await callHost('/api/host/checkout/order', { paths });
    // The host answers on `/ws/host`, which is what actually moves the rail — so
    // nothing is drawn from here and the two cannot disagree.
    return true;
  } catch (e) {
    toast(reason(e), true);
    return false;
  }
}

/** @param {import('./core.js').Target} c */
export async function reopenCheckout(c) {
  try {
    await callHost('/api/host/checkout/reopen', { path: c.path });
    toast(`reopening ${c.name}`);
  } catch (e) {
    toast(reason(e), true);
  }
}
