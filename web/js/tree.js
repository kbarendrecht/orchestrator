// The changes pane's other view: every file in the workspace, as folders.
//
// **Read through the finder's own list** (`FileView.listed`, `/api/paths`), so the
// tree honours `.gitignore` and leaves main's worktrees out for the same reason
// the finder does, and the two share one walk. A folder the walk left out as too
// big is drawn anyway and listed when you open it, the way the finder lists it
// when you type its name.

import { activeCheckout, el, icon, openMenu, paintSig, reason, reconcile, workspaceById } from './core.js';
import * as FileView from './fileview.js';

/** How long a fetched list is trusted without a reason to ask again. A change to
 *  what is on disk is that reason, so this only covers an edit git cannot see,
 *  such as a new ignored file. */
const TTL = 60_000;

/** One workspace's list and which of its folders are open.
 *
 *  `tree` is per folder, `''` being the root: the folders and files directly in
 *  it, and `order`, the two sorted, built when first drawn and dropped when one
 *  is added. `big` is the left-out folders, `under` their listings once opened,
 *  or `'loading'`, or why they could not be listed. `rev` moves whenever any of it
 *  does, for the pane's paint check.
 *
 *  @typedef {{ dirs: Set<string>, files: Set<string>, order: { dirs: string[], files: string[] } | null }} Folder
 *  @type {{ rev: number, ws: string | null, key: string | null, at: number, loading: boolean, failed: string | null,
 *           tree: Map<string, Folder>, total: number, truncated: boolean, big: Set<string>,
 *           under: Map<string, string | string[]>, open: Map<string, Set<string>>,
 *           shut: Map<string, Set<string>> }} */
const state = {
  rev: 0, ws: null, key: null, at: 0, loading: false, failed: null,
  tree: new Map(), total: 0, truncated: false, big: new Set(), under: new Map(), open: new Map(), shut: new Map(),
};

/** Every caller that asked while a fetch was in flight. The pane and the finder
 *  both draw from this one cache, so the answer has to reach whichever asked, not
 *  only the one whose ask started the fetch. */
const waiting = new Set();

/** A folder was pressed, and the next draw is its answer. */
let pressed = false;
/** The most rows one press moves. */
const MOVED_MAX = 60;

/** Fold `paths` into `tree`, every ancestor folder included. */
function fold(/** @type {Map<string, Folder>} */ tree, /** @type {string[]} */ paths) {
  const folder = (/** @type {string} */ dir) => {
    let f = tree.get(dir);
    if (!f) {
      f = { dirs: new Set(), files: new Set(), order: null };
      tree.set(dir, f);
      if (dir) {
        const cut = dir.lastIndexOf('/');
        const up = folder(cut < 0 ? '' : dir.slice(0, cut));
        up.dirs.add(dir);
        up.order = null;
      }
    }
    return f;
  };
  folder('');
  for (const p of paths) {
    const cut = p.lastIndexOf('/');
    const f = folder(cut < 0 ? '' : p.slice(0, cut));
    if (!f.files.has(p)) {
      f.files.add(p);
      f.order = null;
    }
  }
}

/** Ask for the list again when `key` moved or the answer is stale, keeping the
 *  last tree on screen until the new one lands. */
function load(/** @type {string} */ ws, /** @type {string} */ key, /** @type {() => void} */ redraw) {
  const same = state.ws === ws && state.key === key;
  if (same && Date.now() - state.at < TTL) return;
  waiting.add(redraw);
  if (state.loading) return;
  if (state.ws !== ws) {
    state.tree = new Map();
    state.under = new Map();
    state.failed = null;
  }
  state.loading = true;
  // A moved key means the disk changed, so the shared list is not trusted then.
  FileView.listed(activeCheckout(), ws, same ? TTL : 0).then(({ paths, truncated, leftOut }) => {
    const tree = new Map();
    fold(tree, paths);
    for (const dir of leftOut) fold(tree, [`${dir}/`]);
    // A big folder already opened keeps its listing across a refresh.
    for (const got of state.under.values()) if (Array.isArray(got)) fold(tree, got);
    Object.assign(state, {
      ws, key, at: Date.now(), tree, total: paths.length, truncated, big: new Set(leftOut), failed: null,
    });
  }, (e) => {
    Object.assign(state, { ws, key, at: Date.now(), failed: reason(e) });
  }).finally(() => {
    state.loading = false;
    state.rev++;
    const all = [...waiting];
    waiting.clear();
    for (const r of all) r();
  });
}

/** List one folder on its own, the first time it is opened: a left-out one, or any in a list cut off at its cap. */
function loadUnder(/** @type {string} */ ws, /** @type {string} */ dir, /** @type {() => void} */ redraw) {
  if (state.under.has(dir)) return;
  state.under.set(dir, 'loading');
  FileView.listed(activeCheckout(), ws, TTL, dir).then(({ paths }) => {
    if (state.ws !== ws) return;
    state.under.set(dir, paths);
    fold(state.tree, paths);
  }, (e) => {
    state.under.set(dir, reason(e));
  }).finally(() => {
    state.rev++;
    redraw();
  });
}

const leaf = (/** @type {string} */ p) => p.slice(p.lastIndexOf('/', p.length - 2) + 1);
const collator = new Intl.Collator();
const collate = (/** @type {string} */ a, /** @type {string} */ b) => collator.compare(a, b);
/** A folder's entries by name, sorted once per change to it rather than per draw. */
function sorted(/** @type {Folder} */ f) {
  if (!f.order) {
    const byName = (/** @type {string[]} */ xs) => xs.map((p) => [leaf(p), p])
      .sort((a, b) => collate(a[0] ?? '', b[0] ?? '')).map((x) => x[1] ?? '');
    f.order = { dirs: byName([...f.dirs]), files: byName([...f.files]) };
  }
  return f.order;
}

/** Draw the tree into `mount`.
 *
 *  `changed` is the pane's own list, so a file in the tree carries the letter its
 *  row there carries and a folder that holds one says so with a dot. **Every
 *  changed path is put in, not only what the walk listed**, so a dot always leads
 *  to its file: a deleted one is not on disk, and a monorepo past `MAX_PATHS`
 *  (20,438 files) is cut off partway, which left `projects/ai/tests` dotted
 *  with its changed folders missing. A deleted file shows struck through.
 *
 *  `pick` is what a file row does, opening the file pane when not given; the
 *  finder passes its own, to show the file beside the tree. `picked` is the row
 *  to mark as the one shown.
 *
 *  @param {HTMLElement} mount
 *  @param {string} ws
 *  @param {import('../base').DiffFile[]} changed
 *  @param {() => void} redraw
 *  `onlyChanged` keeps only the folders and files that hold a change: the
 *  changed files grouped by folder, as JetBrains' "group by directory" lists
 *  them (#46). Its folders start open, since the point is to see the files, and
 *  one closed by hand stays closed. `menu` is what a right-click on one of its
 *  file rows offers.
 *
 *  @param {{ pick?: (path: string, ev: MouseEvent) => void, picked?: string | null, onlyChanged?: boolean,
 *            menu?: (f: import('../base').DiffFile) => import('./core.js').MenuItem[] }} [how]
 *  @returns {string} what the footer says */
export function render(mount, ws, changed, redraw, how = {}) {
  /* Keyed on the snapshot's own list, not on `changed`: the pane hands over its
     fetched list when the snapshot's is capped, the finder the snapshot's, and
     two keys for one cache refetched the whole walk every time the other drew. */
  /* Only what changes the tree's shape: a file that is new, added, deleted or
     renamed. An edit to a file already there moves nothing on disk the walk
     would see, and it is every edit an agent makes. */
  const w = workspaceById(ws);
  const shape = (w?.changed ?? []).filter((f) => /^[?ADR]/.test(f.status || '')).map((f) => f.path);
  load(ws, paintSig([shape, w?.changed_since]), redraw);
  if (state.ws !== ws) {
    reconcile(mount, [{ key: 'twait', sig: '', build: () => el('div', 'fempty', 'Listing the files…') }]);
    return '';
  }
  if (state.failed) {
    const failed = state.failed;
    reconcile(mount, [{ key: 'tfail', sig: failed, build: () => el('div', 'fempty', failed) }]);
    return '';
  }

  const byPath = new Map(changed.map((f) => [f.path, f]));
  const status = new Map(changed.map((f) => [f.path, (f.status || 'M')[0] ?? 'M']));
  /* Git reports a new folder as one row, `src/new/`, so what is in it carries that
     row's mark rather than none, and that row's record under its own path. */
  const fresh = [...status.keys()].filter((p) => p.endsWith('/'));
  const inFresh = (/** @type {string} */ p) => fresh.some((d) => p.startsWith(d));
  const recordOf = (/** @type {string} */ p) => {
    const own = byPath.get(p);
    if (own) return own;
    const dir = byPath.get(fresh.find((d) => p.startsWith(d)) ?? '');
    return dir ? { ...dir, path: p } : null;
  };
  const tree = state.tree;
  fold(tree, changed.map((f) => f.path));
  /* The folders on the way to a change, for the dot. An untracked directory comes
     as one row, `src/new/`, so it marks itself as well as its parents. */
  const holds = new Set();
  for (const p of status.keys()) {
    const dir = p.endsWith('/') ? p.slice(0, -1) : p;
    for (let i = dir.indexOf('/'); i >= 0; i = dir.indexOf('/', i + 1)) holds.add(dir.slice(0, i));
    if (p.endsWith('/')) holds.add(dir);
  }

  /* Two sets per workspace, one per kind of tree: the folders opened in the
     whole tree, and the ones closed in the changed-only one, whose default is
     open. */
  const only = !!how.onlyChanged;
  const marks = only ? state.shut : state.open;
  let set = marks.get(ws);
  if (!set) marks.set(ws, set = new Set());
  const toggled = set;
  const isMarked = (/** @type {string} */ d) => holds.has(d) || inFresh(`${d}/`);
  const statusOf = (/** @type {string} */ p) => status.get(p) ?? (inFresh(p) ? '?' : '');
  // `src/new/` is a folder git reported whole, already drawn as one.
  const shownFiles = (/** @type {Folder} */ f) => sorted(f).files.filter((p) => !p.endsWith('/') && (!only || statusOf(p)));
  /* A folder the whole tree has not listed yet looks like it holds less than it
     does, so a chain never merges through one: a left-out folder until opened, or
     any folder in a list cut off at its cap. */
  const listed = (/** @type {string} */ d) => only || !(state.truncated || (state.big.has(d) && !Array.isArray(state.under.get(d))));
  /** A folder that holds one folder and no files is drawn as one row with it,
   *  `demo-app/src/app/`, down to the first folder that holds more (#62). */
  const chain = (/** @type {string} */ top) => {
    const paths = [top];
    for (let d = top; listed(d);) {
      const f = tree.get(d);
      if (!f) break;
      const dirs = only ? sorted(f).dirs.filter(isMarked) : sorted(f).dirs;
      const next = dirs[0];
      if (dirs.length !== 1 || next === undefined || shownFiles(f).length) break;
      paths.push(d = next);
    }
    return paths;
  };

  /** @type {{ key: string, sig: string, build: () => Element }[]} */
  const items = [];
  const walk = (/** @type {string} */ dir, /** @type {number} */ depth) => {
    const f = tree.get(dir);
    if (!f) return;
    const order = sorted(f);
    for (const top of order.dirs) {
      const marked = isMarked(top);
      if (only && !marked) continue;
      const paths = chain(top);
      const d = paths[paths.length - 1] ?? top;
      /* Open or closed is kept on any folder of the chain, since the chain grows
         and splits as files come and go, and a mark left on a folder that is now
         in the middle of one still counts. */
      const isOpen = only !== paths.some((p) => toggled.has(p));
      const big = state.big.has(d);
      const got = state.under.get(d);
      const note = got === 'loading' ? 'listing…' : typeof got === 'string' ? got : '';
      const names = paths.map(leaf);
      items.push({
        key: `td:${d}`,
        sig: paintSig([isOpen, marked, note, depth, names]),
        // Every folder in the changed-only tree holds a change, so a dot there says nothing.
        build: () => dirRow(d, names, depth, isOpen, marked && !only, note, () => {
          for (const p of paths) toggled.delete(p);
          if (only === isOpen) toggled.add(d);
          if (!isOpen) {
            /* A big ignored folder is never in the list, and in a list cut off
               at its cap any folder may be missing part of what is in it, so
               either is listed on its own when opened. */
            if (big || state.truncated) loadUnder(ws, d, redraw);
          }
          state.rev++;
          pressed = true;
          redraw();
        }),
      });
      if (isOpen) walk(d, depth + 1);
    }
    for (const p of shownFiles(f)) {
      const st = statusOf(p);
      const on = p === how.picked;
      const f = only ? recordOf(p) : null;
      items.push({
        key: `tf:${p}`, sig: paintSig([st, depth, ws, on, f]),
        build: () => fileRow(ws, p, depth, st, on, how.pick, f, how.menu),
      });
    }
  };
  walk('', 0);
  if (items.length === 0) {
    const none = only ? 'Nothing changed here.' : 'No files here.';
    items.push({ key: 'tnone', sig: none, build: () => el('div', 'fempty', none) });
  }
  /* A folder you pressed opens and shuts with motion; rows that come or go because
     the disk changed do not. A folder of more rows than a pane shows just opens. */
  const motion = pressed && Math.abs(items.length - mount.childElementCount) <= MOVED_MAX;
  pressed = false;
  reconcile(mount, items, motion);

  const n = state.total.toLocaleString();
  return state.truncated ? `first ${n} files` : `${n} file${state.total === 1 ? '' : 's'}`;
}

/** Moves whenever the tree would draw differently for the same snapshot. */
export const rev = () => state.rev;

/* Outline glyphs on the 16px grid `core.icon` draws: a folder shut and open,
   and a page with its corner turned. They do the chevron's job for a folder and
   give a file the same left edge. */
const FOLDER = ['M2 4.6c0-.9.7-1.6 1.6-1.6h2.5l1.5 1.7h4.8c.9 0 1.6.7 1.6 1.6v5.1c0 .9-.7 1.6-1.6 1.6H3.6c-.9 0-1.6-.7-1.6-1.6z'];
const FOLDER_OPEN = ['M2 11.4V4.6c0-.9.7-1.6 1.6-1.6h2.5l1.5 1.7h3.8c.9 0 1.6.7 1.6 1.6v.9',
  'M2.3 12.4 3.8 8.3c.2-.6.8-1 1.4-1h8.1c.7 0 1.2.7 1 1.4l-1.1 3.3c-.2.6-.8 1-1.4 1H3.4'];
const FILE = ['M9.3 2H4.6C3.7 2 3 2.7 3 3.6v8.8c0 .9.7 1.6 1.6 1.6h6.8c.9 0 1.6-.7 1.6-1.6V5.7z', 'M9.3 2v3.7H13'];

/** What a change dot stands for, for its tooltip: the dot carries no letter. */
const SAID = /** @type {Record<string, string>} */ ({ M: 'modified', A: 'added', D: 'deleted', R: 'renamed', '?': 'untracked' });

/** `names` is the folder's chain, top first; all but the last are dimmed, so the
 *  folder that holds the files is the one that reads. */
function dirRow(
  /** @type {string} */ dir, /** @type {string[]} */ names, /** @type {number} */ depth, /** @type {boolean} */ isOpen,
  /** @type {boolean} */ holds, /** @type {string} */ note, /** @type {() => void} */ toggle,
) {
  const row = el('button', 'trow dir');
  row.style.setProperty('--d', String(depth));
  row.setAttribute('aria-expanded', String(isOpen));
  const name = el('span', 'tname', names[names.length - 1]);
  if (names.length > 1) name.prepend(el('span', 'tpre', names.slice(0, -1).map((n) => `${n}/`).join('')));
  row.append(icon('tic', 1.3, ...(isOpen ? FOLDER_OPEN : FOLDER)), name);
  if (note) row.appendChild(el('span', 'ttag', note));
  if (holds) row.appendChild(el('span', 'tdot'));
  row.title = `${dir}/`;
  row.onclick = toggle;
  return row;
}

function fileRow(
  /** @type {string} */ ws, /** @type {string} */ path, /** @type {number} */ depth, /** @type {string} */ st,
  /** @type {boolean} */ on, /** @type {((path: string, ev: MouseEvent) => void) | undefined} */ pick,
  /** @type {import('../base').DiffFile | null} */ f,
  /** @type {((f: import('../base').DiffFile) => import('./core.js').MenuItem[]) | undefined} */ menu,
) {
  /* A deleted file has nothing on disk to show, so in the whole tree its row only
     says where it was. A `pick` opens the diff, which can show a deletion. */
  const inert = st === 'D' && !pick;
  const row = el('button', 'trow' + (st === 'D' ? ' gone' : '') + (inert ? ' inert' : '') + (on ? ' on' : ''));
  row.style.setProperty('--d', String(depth));
  row.append(icon('tic', 1.3, ...FILE), el('span', 'tname', leaf(path)));
  /* The letter is the class: `.tcd.M`, `.tcd.A`, `.tcd.D`, `.tcd.R`, and `?` for
     untracked, which CSS spells `.tcd.U`. */
  if (st) row.appendChild(el('span', 'tcd ' + (st === '?' ? 'U' : st)));
  row.title = [f?.old_path ? `${f.old_path} → ${path}` : path, ...(st ? [SAID[st] ?? st] : [])].join(' · ');
  if (!inert) row.onclick = (ev) => (pick ? pick(path, ev) : void FileView.open(ws, [path], 0, undefined, ev));
  if (f && menu) row.oncontextmenu = (ev) => openMenu(ev, menu(f));
  return row;
}
