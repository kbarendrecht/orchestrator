// The PRs tab: the session's linked pull requests, one row each, and the input
// that links another.
//
// **A pane over the terminal, inside `#termwrap`**, for the reason the Refine pane
// is one: hiding the terminal would give xterm no size, and a refit at zero
// columns resizes the agent's pty.

import { $, activeCheckout, checkoutOf, copyRow, currentSession, el, foldOut, getOn, growIn, icon, openMenu, prSeverity, prState, prsOf, safeHref, snapshotFor, toast } from './core.js';
import * as Rail from './rail.js';

/** @typedef {import('../snapshot').SessionView} SessionView */

const state = {
  /** The session whose pane is up, or null for the terminal. */
  open: /** @type {string | null} */ (null),
  /** What the pane last drew; the same again draws nothing. */
  drawn: '',
  /** The session the link input is open for. A snapshot lands every few seconds,
   *  and a rebuild would throw the half-typed number away. */
  linking: /** @type {string | null} */ (null),
  /** The PR you linked or unlinked here, for its row to open or fold when the
   *  snapshot brings it, and when that was first drawn. One an agent links just
   *  stands there: you did not ask for it. */
  yours: /** @type {{ n: number, at: number } | null} */ (null),
};

/** How long a row takes to open, in ms. */
const OPEN_MS = 200;

let onClose = () => {};
/** The tabs live in refine.js, which imports this module, so they hear of an Esc here. */
export function closed(/** @type {() => void} */ fn) { onClose = fn; }

export const isOpen = () => state.open !== null && state.open === currentSession()?.id;

export function open(/** @type {string} */ id) {
  state.open = id;
  state.yours = null;
  state.drawn = '';
  paint();
  // Off the terminal, so Esc reaches the pane and not the pty under it.
  $('prtabpane').focus({ preventScroll: true });
}

export function close() {
  if (state.open === null) return;
  state.open = null;
  state.linking = null;
  paint();
  onClose();
}

/** Called with every snapshot: another session drops the pane. */
export function render() {
  if (state.open !== null && state.open !== currentSession()?.id) {
    state.open = null;
    state.linking = null;
  }
  paint();
}

export function key(/** @type {KeyboardEvent} */ e) {
  if (!isOpen()) return false;
  // The link input answers its own Esc.
  if (/** @type {HTMLElement} */ (e.target).closest?.('input')) return false;
  if (e.key === 'Escape') {
    close();
    return true;
  }
  return false;
}

/** What the tab shows beside its name: how many, in grey. Which one is red is the
 *  row's to say, inside the tab. */
export const count = (/** @type {SessionView} */ s) => prsOf(s).length;

/** The dot the header chip used to wear, so a PR reads the same here as in the rail. */
const dotOf = (/** @type {string} */ sev) => `dot sdot ${sev === 'bad' ? 'build' : sev || 'pr'}`;

function unlink(/** @type {SessionView} */ s, /** @type {number} */ n) {
  state.yours = { n, at: 0 };
  void Rail.editPrs(s, { remove: [n] });
}

function row(/** @type {SessionView} */ s, /** @type {ReturnType<typeof prsOf>[number]} */ p) {
  const sev = prSeverity(p);
  const a = el('a', 'pr-row');
  a.dataset.n = String(p.number);
  a.href = safeHref('url' in p ? p.url : '');
  a.target = '_blank';
  a.rel = 'noreferrer';
  a.appendChild(el('span', dotOf(sev)));
  a.appendChild(el('span', 'pr-n', `#${p.number}`));
  a.appendChild(el('span', 'pr-t', 'title' in p ? p.title : ''));
  a.appendChild(el('span', `pr-s ${sev}`, prState(p) ?? ''));
  // On hover only, inside the link, so it stops the click from opening the PR.
  const x = a.appendChild(icon('pr-x', 1.6, 'M4.5 4.5l7 7M11.5 4.5l-7 7'));
  x.title = `Unlink #${p.number} from this session`;
  x.setAttribute('role', 'button');
  x.onclick = (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    unlink(s, p.number);
  };
  a.oncontextmenu = (ev) => openMenu(ev, [
    copyRow('copy PR number', String(p.number)),
    ['unlink', null, () => unlink(s, p.number)],
  ]);
  return a;
}

function paint() {
  const pane = $('prtabpane');
  const s = currentSession();
  const up = isOpen() && !!s;
  pane.hidden = !up;
  if (!up || !s) {
    state.drawn = '';
    return;
  }
  if (state.linking === s.id && pane.querySelector('.pr-in')) return;
  state.linking = null;
  const prs = prsOf(s);
  const sig = JSON.stringify([s.id, prs.map((p) => [p.number, 'title' in p ? p.title : '', 'url' in p ? p.url : '', prSeverity(p), prState(p)])]);
  if (sig === state.drawn) return;
  state.drawn = sig;
  const list = el('div', 'pr-list');
  if (!prs.length) list.appendChild(el('div', 'pr-empty', 'No PR linked to this session'));
  for (const p of prs) list.appendChild(row(s, p));
  const add = list.appendChild(el('button', 'pr-add'));
  add.type = 'button';
  add.append(icon('addic', 1.6, 'M8 3.5v9M3.5 8h9'), 'Link a PR');
  add.onclick = () => openLinkInput(s, add);
  const y = state.yours;
  const find = (/** @type {number} */ n) => /** @type {HTMLElement | null} */ (pane.querySelector(`.pr-row:not(.leaving)[data-n="${n}"]`));
  const was = y && find(y.n);
  const i = was ? [...pane.querySelectorAll('.pr-row:not(.leaving)')].indexOf(was) : -1;
  pane.replaceChildren(list);
  if (!y) return;
  const now = find(y.n);
  if (was && !now) {
    state.yours = null;
    list.insertBefore(was, list.children[i] ?? null);
    foldOut(was);
  } else if (now && (!was || y.at)) {
    y.at ||= performance.now();
    // The poll fills in its title while it opens, and that builds the row again.
    const past = performance.now() - y.at;
    if (past < OPEN_MS) growIn(now, OPEN_MS, {}, past);
    else state.yours = null;
  }
}

/* **Suggestions from the project's open PRs**, by number, title or branch, so a
   PR is found by what you remember of it. The poll's list: the PRs you wrote or
   were asked to look at. Already linked ones are left out.

   **Then GitHub, for the rest**: a merged or closed PR, or somebody else's, is
   not in the poll. Asked once the typing pauses, and added under the open ones,
   so what is already listed never moves. */
function openLinkInput(/** @type {SessionView} */ s, /** @type {HTMLElement} */ button) {
  state.linking = s.id;
  const input = /** @type {HTMLInputElement} */ (el('input', 'pr-in'));
  input.placeholder = 'number, title or URL';
  input.setAttribute('aria-label', 'link a pull request');
  input.spellcheck = false;
  const list = el('div', 'prsug');
  list.setAttribute('role', 'listbox');
  document.body.appendChild(list);
  let sel = -1;
  /** @type {import('../repo').FoundPr[]} */
  let found = [];
  /** @type {{ q: string, prs: import('../repo').FoundPr[] }} */
  let asked = { q: '', prs: [] };
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let pause;
  /** @type {AbortController | null} */
  let inflight = null;
  const linked = new Set(s.prs.map((p) => p.number));
  // Asked from the typing only: a redraw for an arrow key or an answer must not
  // cancel the question in flight.
  const ask = (/** @type {string} */ q) => {
    clearTimeout(pause);
    inflight?.abort();
    if (q.length < 2 || asked.q === q) return;
    pause = setTimeout(() => {
      const ctl = new AbortController();
      inflight = ctl;
      getOn(checkoutOf(s.id) ?? activeCheckout(), `/api/prs/search?q=${encodeURIComponent(q)}`, ctl.signal)
        .then((/** @type {import('../repo').FoundPr[]} */ prs) => {
          asked = { q, prs };
          if (input.isConnected) suggest();
        })
        .catch(() => undefined);
    }, 300);
  };
  const suggest = () => {
    const q = input.value.trim().toLowerCase().replace(/^#/, '');
    const pool = (snapshotFor(s.id).prs || []).filter((p) => !linked.has(p.number));
    const open = pool
      .filter((p) => !q || String(p.number).startsWith(q) || p.title.toLowerCase().includes(q)
        || p.head_ref.toLowerCase().includes(q))
      .sort((a, b) => b.number - a.number)
      .map((p) => ({ number: p.number, title: p.title, head_ref: p.head_ref, outcome: null }));
    const more = asked.q === q
      ? asked.prs.filter((p) => !linked.has(p.number) && !open.some((o) => o.number === p.number))
      : [];
    found = [...open, ...more].slice(0, 8);
    if (sel >= found.length) sel = found.length - 1;
    const at = input.getBoundingClientRect();
    list.style.left = `${at.left}px`;
    list.style.top = `${at.bottom + 4}px`;
    list.hidden = !found.length;
    list.replaceChildren(...found.map((p, i) => {
      const r = el('div', 'prsug-row' + (i === sel ? ' sel' : ''));
      r.setAttribute('role', 'option');
      r.append(el('span', 'prsug-n', `#${p.number}`), el('span', 'prsug-t', p.title));
      if (p.outcome) r.append(el('span', `prsug-s ${p.outcome}`, p.outcome));
      r.append(el('span', 'prsug-b', p.head_ref));
      // Not a click: the press would blur the input first and close all this.
      r.onmousedown = (ev) => { ev.preventDefault(); link(p.number); };
      return r;
    }));
  };
  const done = () => {
    state.linking = null;
    state.drawn = '';
    clearTimeout(pause);
    inflight?.abort();
    list.remove();
    paint();
  };
  const link = (/** @type {number} */ n) => {
    state.linking = null;
    if (!linked.has(n)) state.yours = { n, at: 0 };
    list.remove();
    void Rail.editPrs(s, { add: [n] }).then(done);
  };
  input.oninput = () => {
    sel = -1;
    suggest();
    ask(input.value.trim().toLowerCase().replace(/^#/, ''));
  };
  input.onkeydown = (ev) => {
    if (ev.key === 'Escape') {
      ev.preventDefault();
      done();
      $('prtabpane').focus({ preventScroll: true });
      return;
    }
    if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
      ev.preventDefault();
      sel = Math.max(-1, Math.min(found.length - 1, sel + (ev.key === 'ArrowDown' ? 1 : -1)));
      suggest();
      return;
    }
    if (ev.key !== 'Enter') return;
    ev.preventDefault();
    const picked = found[sel];
    if (picked) return link(picked.number);
    const n = Rail.prNumber(input.value);
    if (n == null) {
      toast(`${input.value.trim() || 'that'} is not a PR number`, true);
      return;
    }
    link(n);
  };
  input.onblur = () => { if (state.linking === s.id) done(); };
  button.replaceWith(input);
  input.focus();
  suggest();
}
