// The rail: what is running, what is waiting on you, and the PRs beside it.
// Twenty-four names, three out; the rest is how a row decides what it says.

import { leave, EASE_OUT, $, GLYPH, quietState, activeCheckout, borrowFocus, returnFocus, gateOf, AGENT_LABEL, ageLabel, byNewest, call, callFor, callOn, caret, checkoutOf, CHECKOUTS, chooseBox, clock, confirmBox, copyRow, foldPane, markAt, settle, arrive, waited, creating, creatingIn, dotClass, el, icon, iconLabel, getOn, handedToPr, wordsPr, hasPr, inTrouble, isArchived, isRunning, isConversation, isStopped, isWaiting, keyChips, looseReviews, mainWorkspace, MOD_LABEL, newSession, newWorktree, openMenu, pending, QUEUE_MAX, reason, refreshButton, repoSummary, rollCount, safeHref, selected, sessionDot, sessionsOf, sessionOrder, setLooseReviews, setPendingSelect, setSelected, setSessionOrder, slideMark, snap, snapshotFor, snapshotOf, startingShown, stillMotion, stateClass, stateLabel, toast, paintSig, placeholderHeir, reconcile, unchanged, watchStarting } from './core.js';
import { badgesShown, badgeKey, checkoutBadge } from './badges.js';
import * as Term from './term.js';
import * as Settings from './settings.js';
import * as Voice from './voice.js';
import { openRule } from './automations.js';
import { addCheckoutButton, closeCheckout, orderWith, renameCheckout, reopenCheckout, reorderCheckouts } from './checkouts.js';

/* The conversation search, per checkout, and the two halves of its answer.
 *
 * **Names are free and transcripts are not**, which is the whole shape of this:
 * `arcQuery` matches the names the snapshot already carries, on every keystroke,
 * with no request at all; `arcHits` is what `/api/archive/search` came back with
 * for that same query, live conversations and past ones, and it arrives when it
 * arrives. Keyed by checkout path, because the field is one checkout's.
 *
 * `busy` is what draws the spinner, and it is the *last* row of the results:
 * hits land above it, so nothing already on screen moves when the slow half
 * lands. */
/** @type {Record<string, string>} */
const arcQuery = {};
/** @type {Record<string, { q: string, busy: boolean, hits: Record<string, { line: string, who: string }> }>} */
const arcHits = {};
/** @type {Record<string, ReturnType<typeof setTimeout>>} */
const arcTimer = {};

/** How long to wait for the typing to stop before reading any transcripts.
 *
 *  The names have already answered by then. This is the half that opens files,
 *  and a request per keystroke would have the daemon reading the same megabytes
 *  five times to answer the query you were on the way to. */
const ARC_DEBOUNCE = 250;

/** The shortest query worth reading transcripts for.
 *
 *  Two characters match almost every conversation, so a scan for one of them is a
 *  full read of the checkout's archive to tell you nothing. The daemon refuses the
 *  same length — a page is not the only thing that can call it. */
const ARC_MIN = 2;

/* The session whose name is being edited in place, or null. A snapshot lands
 * every second and rebuilds the rail, which would blow the input away mid-type —
 * so the rebuild is held off while it is open, the same way `tabDrag` holds off
 * `renderDrawer`. `renameSession` sets it and clears it. */
/** @type {string | null} */
let editingName = null;


/* **What a tree measures is the changed-files pane's business, not the rail's.**
   A row is a dot, a name, a state and what runs; `sessionRow` says so in as many
   words ("No dirty-file count"). But every edit an agent makes triggers a sweep,
   and the new counts ride the same snapshot — so with these in the signature the
   rail was rebuilt continuously while anyone was working, and the `+` beside the
   worktrees header strobed under the pointer. `dirty_count` is here for a blunter
   reason: nothing in the SPA reads it at all.

   Matched by bare name wherever it appears, the way the `_ms` rule is. Nothing
   else in the snapshot carries these names today; a session field called
   `measured` or `ahead` would be dropped here too, and the rail would go stale on
   it rather than churn. */
const NOT_DRAWN = [
  'changed', 'changed_omitted', 'changed_total', 'changed_since', 'behind', 'ahead', 'rebasing',
  'measured', 'dirty_count',
  /* `branches` is the workspace's whole branch history and no pane draws it —
     the context header used to take `[0]` from it and now reads `branch`, which
     is a different field and stays. It grows whenever a tree is put on a new
     branch, which is a thing the rail has no way to show and rebuilt for anyway. */
  'branches',
];

/** What the rail was last built from — see `unchanged`. */
const drawn = { sig: null, name: 'rail+pr' };

function renderRail() {
  /* Before the guards, not between them: the bar has its own inputs and its own
     guard, and being skipped by any of the rail's would leave it saying "2 need
     you" after they stopped. It sat after the first of the three, so a rename or a
     row drag froze it for the length of the gesture. */
  // A gesture is on a node this function replaces: rebuilding mid-drag drops the
  // header out from under the pointer and the drop never lands.
  /* A rename whose box is gone is over, however it ended. This return is the rail's
     only way to stop redrawing, so a flag left set by a gesture that ended without
     its closing event froze it for good: the selection moved, the terminal
     followed, and the highlight stayed on the row it was on. */
  renderNudge();
  // A session the snapshot shows live again is woken; its mark has done its job.
  for (const id of waking) {
    const s = snapshotFor(id).sessions.find((x) => x.id === id);
    if (!s || !isStopped(s)) waking.delete(id);
  }
  if (editingName !== null && !document.querySelector('#rail .sess-rename')) editingName = null;
  if (editingName !== null || dragging !== null || rowDrag !== null) return;

  /* The whole snapshot rather than the fields this reads, on purpose: a
     signature that lists its inputs is one refactor away from freezing the rail,
     and the rail is the one pane where stale is worse than an extra rebuild. So
     anything the daemon changes rebuilds it, and a push carrying nothing but new
     durations does not. `arcQuery` and the rest are the view state the
     snapshot cannot see. */
  const states = CHECKOUTS.map((c) => snapshotOf(c.path));
  /* The active checkout is in the signature in its own right, not only through
     `selected`: activating a checkout with no sessions moves nothing else, so the
     rail would keep its old `aria-current` and the header you pressed would stay
     dim. Found by pressing one. */
  /* `folded` is a `Set`, which `unchanged` cannot compare by value — so it goes in
     as its contents. Without it a fold wrote the key and redrew nothing, and the
     rail only caught up on the next reload. */
  /* **The create in flight is an input too**, and it was not in this list. The
     `+` buttons read `creating()` for their disabled state and `fillSessions`
     now draws a row from it, but the announcement that calls this function changes
     nothing the signature could see — so the render returned early and neither
     appeared until the next snapshot happened along. Which is exactly the window
     both of them exist to cover. */
  /* `arcQuery` and `arcHits` are view state the snapshot cannot see: typing in
     the palette and the answer coming back both change what it draws. */
  if (unchanged(drawn, [states, CHECKOUTS, activeCheckout().path, [...folded], [...closing], [...groupClosing],
    arcQuery, arcHits, showPrs, prsFolding, picked, selected, swapInFlight, creating(), creatingIn(),
    sessionOrder, badgesShown(), Voice.recording()], NOT_DRAWN)) {
    return;
  }

  const rail = $('rail');
  // An open card follows the snapshot like the rows do, and goes when its mark does.
  if (ovFor !== null && !fillOverlapCard(ovFor)) closeOverlapCard();

  /* **Reconciled, not replaced**, and `core.reconcile` holds the measurements
     that say why: a `replaceChildren` here destroys the row under the pointer
     several times a second, and its hover highlight then never finishes fading
     in. Only the session rows carry a signature of their own; everything else
     below takes `chrome`, which moves whenever the rail's own guard let this
     function run at all. That is deliberate — those are single elements nobody
     rests a pointer on, and a signature naming too little freezes a pane, which
     is the worse failure of the two. */
  /* **Taken from the guard rather than computed again.** `unchanged` keeps the
     signature it compared on the box, and this is that same signature — the same
     array, the same drop list. Rebuilding it here would stringify every
     checkout's whole snapshot a second time, which is the most expensive thing
     on this path, and would be a second copy of a twelve-item list to keep in
     step by hand. `drawn.sig` is a string by the time the guard has let us
     through; the fallback is for the type checker. */
  const chrome = drawn.sig ?? '';

  /* One block per checkout, in the order the host opened them. A checkout is a
     daemon and a daemon describes only itself, so each block is built from that
     checkout's own snapshot — there is no combined one to build from. */
  const several = badgesShown();
  /** @type {any[]} */
  const items = [];
  for (const [i, c] of CHECKOUTS.entries()) {
    const state = states[i];
    /* **No block and no header at all on a single-checkout install**, which is
       every install today: the rail is then exactly what it always was, and a
       header naming the only checkout there is is noise. Its items go straight
       into the rail rather than into a wrapper holding one thing. */
    if (!several) {
      items.push(...checkoutItems(c, state, chrome, false));
      continue;
    }
    /* One block per checkout, marked as a group so a screen reader can skip it
       whole — the header is its name, and the rail is otherwise a flat list of
       rows from several places. The block is built once and kept; its children
       are reconciled inside it, which is the whole point. */
    items.push({
      key: `co:${c.path}`,
      sig: 'co-block',
      build: () => {
        const b = el('div', 'co-block');
        b.setAttribute('role', 'group');
        b.dataset.path = c.path; // what `projectDrop` reads
        return b;
      },
      fill: (/** @type {HTMLElement} */ b) => {
        b.setAttribute('aria-label', c.name);
        reconcile(b, [
          { key: 'head', sig: chrome, build: () => checkoutHead(c) },
          {
            key: 'body',
            sig: 'co-body',
            build: () => {
              const w = el('div', 'co-body' + (folded.has(c.path) ? ' shut' : ''));
              w.appendChild(el('div', 'co-inner'));
              return w;
            },
            fill: (/** @type {HTMLElement} */ w) => fillCheckoutBody(w, c, state, chrome),
          },
        ]);
      },
    });
  }

  /* **Below the sessions, not among them.** There is one of this however many
     projects are open, so a row inside a project's own block said the opposite —
     and inside the scroller it slid away under a long list or an open archive,
     which is the one thing a button you press by hand must not do. Its own strip
     between the scroller and the PR pane, always drawn: it is how a second
     checkout is ever opened, and it replaces the header's switcher.

     Reconciled rather than replaced, like the rail below it: it is a button with
     a hover, and one rebuilt under the pointer on every repaint is the fault
     `core.reconcile` exists for. */
  // Signed by its HTML for the reason the add row is: a button rebuilt on every
  // snapshot loses a click in WebKit.
  const addco = addCheckoutButton();
  reconcile($('railfoot'), [{ key: 'addco', sig: addco.outerHTML, build: () => addco }]);
  // Built once: it draws nothing a snapshot changes.
  if (!$('railsearch').firstChild) $('railsearch').appendChild(searchField());
  const blocks = () => /** @type {[unknown, HTMLElement][]} */ (
    [...rail.querySelectorAll(':scope > .co-block')].map((b) => [/** @type {HTMLElement} */ (b).dataset.path, b]));
  if (projectDropped && performance.now() < projectDropped.until && several
      && blocks().map(([p]) => p).join('\n') !== CHECKOUTS.map((c) => c.path).join('\n')) {
    settle(blocks, () => reconcile(rail, items), projectDropped.path);
    projectDropped = null;
  } else reconcile(rail, items);
  if (spotFor) spotlight(spotFor);
  renderPalette();

  // Its own pane below the scroller, so it stays put while sessions scroll. It
  // describes one repository, so it follows the checkout you are in.
  /* **A checkout with no forge has no PR pane.** There is nothing in it to act on,
     and a repo without a GitHub remote is usually meant to be one; the settings
     field for the remote says what the pane needs.
     `repos.upstream` is the fact itself rather than `pr_error`, which is a sentence
     and would have to be matched as one. The review queue answers a *different*
     question and hides itself on its own signal — a repo with its own
     `reviews_command` has a queue and no forge — so see `queue.js` rather than
     assuming this decides both. */
  const prpane = $('prpane');
  const forge = !!snap.repos?.upstream;
  prpane.hidden = !forge;
  /* Folded is a head and nothing to give a dragged height to, so the height lets
     go and the handle goes with it. */
  const prsClosed = !forge || !showPrs;
  prpane.classList.toggle('closed', prsClosed);
  $('splitpr').hidden = prsClosed;
  if (forge) {
    // Reconciled like the rail above it, and for the same reason: a `.prrow` is
    // hovered and clicked, and this pane is rebuilt by the rail's guard — so it
    // was being thrown away on every session state change, none of which it draws.
    reconcile(prpane, [{
      key: 'prs',
      sig: 'ws',
      build: () => el('div', 'ws'),
      fill: (/** @type {HTMLElement} */ g) => fillPrGroup(prpane, g),
    }]);
  }
}

/** What one checkout puts in the rail, below its header when it has one. */
function checkoutItems(/** @type {import('./core.js').Target} */ c, /** @type {import('../snapshot').Snapshot | null | undefined} */ state, /** @type {string} */ chrome, /** @type {boolean} */ several) {
  if (!state) {
    // A checkout whose daemon has not reported yet, or is down. The row stays
    // either way, because the row is what `reopen` acts on.
    return [{
      key: `down:${c.path}`,
      sig: chrome,
      build: () => el('div', 'railbtn', c.live ? 'starting\u2026' : 'not running'),
    }];
  }
  /* One list per checkout, main's sessions and the worktrees' together. The
     group headings are gone; `fillSessions` says why. It draws its own head only on a
     single-checkout install, where there is no `checkoutHead` above it and the
     rail would otherwise open on a bare session row with nothing naming it.

     The `.ws` box is built once and kept — a constant signature — because what
     has to survive a repaint is inside it. */
  return [{
    key: `ws:${c.path}`,
    sig: 'ws',
    build: () => el('div', 'ws'),
    fill: (/** @type {HTMLElement} */ g) => fillSessions(g, c, state, mainWorkspace(state), chrome, !several),
  }];
}

/** `+ open project`, and the menu of ways to name one.
 *
 *  A menu rather than a screen, because the answer is nearly always one of the
 *  checkouts you had open before — the host keeps that list, and the folder dialog
 *  is the way in for the one it has never seen.
 *
 *  **"Project" on the button, "checkout" everywhere in the code.** They are the
 *  same thing said to two audiences: what you pick is a folder you think of as a
 *  project, and what the host opens is a git checkout with a daemon of its own.
 *  The label is for the person standing in front of the rail; the noun stays in the
 *  code, the config and this file's own prose, because every rule about it —
 *  containment, one repository per daemon, `checkout_dir` — is a rule about a
 *  checkout and reads as nonsense about a project.
 */
/* Which checkouts are folded away, by path.
 *
 * **In the browser, unlike the order.** Folding is a view preference — which part
 * of the rail you are looking at right now — and it sits beside the drawer's
 * collapsed state and the column widths, which live here for the same reason. The
 * *order* is the host's, because the set and its order are one thing and the app
 * and a browser tab have to agree about a rail they both draw. */
const FOLDED_KEY = 'orch.checkoutFolded';
const folded = (() => {
  try {
    return new Set(JSON.parse(localStorage.getItem(FOLDED_KEY) || '[]'));
  } catch (e) {
    return new Set();
  }
})();

/* **A fold moves**, rather than the rows vanishing at once. The body's grid row
   goes between `1fr` and `0fr` (`.co-body` in app.css), so the height is the real
   one without measuring it here. Folding keeps the rows while they shrink, in
   `closing`, and drops them once it is over: a folded checkout still draws
   nothing. Unfolding draws them into a shut body and opens it. */
const FOLD_MS = 180;
/** Checkouts folding away right now, whose rows stay until the fold is over. */
const closing = new Set();
/** Checkouts whose caret should turn from where it was, once, on the next head. */
const turning = new Set();

/** Fill a checkout's body, and move it when its fold changed since the last fill.
 *  @param {HTMLElement} w @param {import('./core.js').Target} c
 *  @param {import('../snapshot').Snapshot | null} state @param {string} chrome */
function fillCheckoutBody(w, c, state, chrome) {
  const shut = folded.has(c.path);
  const inner = /** @type {HTMLElement} */ (w.firstElementChild);
  // Folded: the header and nothing else. It still says what it is hiding, see `checkoutHead`.
  reconcile(inner, !shut || closing.has(c.path) ? checkoutItems(c, state, chrome, true) : []);
  if (shut === w.classList.contains('shut')) return;
  if (!shut) void w.offsetHeight; // the rows land shut first, so the opening has a start
  w.classList.toggle('shut', shut);
}

function setFolded(/** @type {string} */ path, /** @type {boolean} */ on) {
  if (on) folded.add(path);
  else folded.delete(path);
  if (!stillMotion()) {
    turning.add(path);
    if (on) {
      closing.add(path);
      setTimeout(() => { closing.delete(path); renderRail(); }, FOLD_MS + 40);
    }
  }
  try {
    localStorage.setItem(FOLDED_KEY, JSON.stringify([...folded]));
  } catch (e) { /* private mode: the fold still holds for this session */ }
  renderRail();
}

/** Which checkout is being dragged, while one is.
 *
 *  The rail rebuilds every second, and rebuilding the node under the pointer ends
 *  the gesture — so `renderRail` stands still while this is set. */
/** @type {string | null} */
let dragging = null;

/** Which session row is being dragged, while one is, and out of which checkout.
 *
 *  Same reason as `dragging` above — the rail rebuilds every second and the
 *  gesture is on a node that rebuild replaces. `path` is here because each
 *  checkout keeps an order of its own, so a drop on another one's row is refused. */
/** @type {{ id: string | null, g: string | null, path: string } | null} */
let rowDrag = null;

/* **A drag that never said it ended is ended by the next pointer event.** Pointer
   events do not fire while an HTML5 drag is in flight, so one arriving with no
   button held means the drag is over, whether or not `dragend` reached the page.
   It does not always: a drag the webview's own drop handling swallowed, or one let
   go outside the window, can leave the flag set, and the rail stands still for as
   long as it is — which read as the highlight stuck on one row while clicks
   selected others. */
/* **But not one that is still alive.** A live drag keeps firing `dragover`, and a
   button-less `pointermove` inside one cleared `rowDrag` mid-gesture: `dragover`
   then stopped accepting, and the drop did nothing. Whether WebKitGTK sends that
   `pointermove` during a real GTK drag is not something a synthesized drag can
   show, so the guard holds either way: a move within a second of a `dragover`
   is part of the drag. A press still ends it at once, since nothing presses
   mid-drag. */
let lastDragOver = 0;
document.addEventListener('dragover', () => { lastDragOver = performance.now(); }, true);
for (const ev of /** @type {const} */ (['pointermove', 'pointerdown'])) {
  document.addEventListener(ev, (e) => {
    if (!(rowDrag || dragging)) return;
    const ended = e.type === 'pointerdown'
      || (e.buttons === 0 && performance.now() - lastDragOver > 1000);
    if (ended) {
      rowDrag = null;
      dragging = null;
      markDrop(null);
      renderRail();
    }
  }, true);
}

/* **Under the last row is where "to the bottom" is let go**, and only a row took a
   drop: the space below it, the add row and the rail's empty end did nothing, so
   the drop was lost and dragging there again showed no line. A drag anywhere in
   the rail that is not over a row is handed to the nearest row of its own checkout,
   whose handlers already decide the side from the pointer's height: below the
   last row is after it. */
function nearestRow(/** @type {DragEvent} */ ev) {
  if (!rowDrag) return null;
  const target = /** @type {HTMLElement} */ (ev.target);
  if (!target.closest?.('#rail') || target.closest('.sess[data-checkout]')) return null;
  const drag = rowDrag;
  const rows = /** @type {HTMLElement[]} */ ([...document.querySelectorAll('#rail .sess[data-checkout]:not(.leaving)')])
    .filter((r) => r.dataset.checkout === drag.path);
  /* **Only space that belongs to the dragged row's own checkout.** Its block (the
     add row is in it), or the rail's bare end when that checkout is the last
     block. Another checkout's header or block is refused as it always was: with
     two open, dropping a row of one on the other's header reordered the first. */
  const block = target.closest('.ws');
  if (block) {
    if (!rows.some((r) => block.contains(r))) return null;
  } else {
    if (target.id !== 'rail') return null;
    const last = [...document.querySelectorAll('#rail .ws')].at(-1);
    if (!last || !rows.some((r) => last.contains(r))) return null;
  }
  let best = null;
  let gap = Infinity;
  for (const r of rows) {
    const box = r.getBoundingClientRect();
    const d = ev.clientY < box.top ? box.top - ev.clientY : ev.clientY > box.bottom ? ev.clientY - box.bottom : 0;
    if (d < gap) { gap = d; best = r; }
  }
  return best;
}
for (const type of /** @type {const} */ (['dragover', 'drop'])) {
  document.addEventListener(type, (ev) => {
    const row = nearestRow(ev);
    if (!row) return;
    if (type === 'dragover') row.ondragover?.(ev);
    else row.ondrop?.(ev);
  }, true);
}

/** The project just dropped. The order is the host's and comes back on its socket,
 *  so the draw that moves the block is a later one, and it is told by this which
 *  block was dropped. After `until` a new order is somebody else's move.
 *  @type {{ path: string, until: number } | null} */
let projectDropped = null;

/** Everything in the rail that a dropped row can push, by what it is. */
const railPlaces = () => /** @type {[unknown, HTMLElement][]} */ (
  [...document.querySelectorAll('#rail :is(.sess, .ws-add, .co-head)')].map((n) => {
    const row = /** @type {HTMLElement} */ (n);
    const of = /** @type {HTMLElement | null} */ (row.closest('.co-block'))?.dataset.path;
    return [row.dataset.id ?? row.dataset.group ?? `${row.className.split(' ')[0]}:${of}`, row];
  }));

/** Where a dragged project would land, or `null` where a drop does nothing.
 *
 *  **The whole block takes the drop, not only its header**: the line is drawn
 *  around the block, and a header is a thin strip to aim at. The half the pointer
 *  is in decides the side. The gaps and the rail's bare end belong to the nearest
 *  block, which is how "to the bottom" is reached. */
function projectDrop(/** @type {DragEvent} */ ev) {
  if (!dragging) return null;
  const target = /** @type {HTMLElement} */ (ev.target);
  if (!target.closest?.('#rail')) return null;
  const away = (/** @type {HTMLElement} */ b) => {
    const box = b.getBoundingClientRect();
    return Math.max(box.top - ev.clientY, ev.clientY - box.bottom, 0);
  };
  const block = /** @type {HTMLElement | null} */ (target.closest('.co-block'))
    ?? /** @type {HTMLElement[]} */ ([...document.querySelectorAll('#rail .co-block')])
      .sort((a, b) => away(a) - away(b))[0];
  if (!block?.dataset.path) return null;
  const box = block.getBoundingClientRect();
  /** @type {'before' | 'after'} */
  const side = ev.clientY > box.top + box.height / 2 ? 'after' : 'before';
  const paths = orderWith(dragging, block.dataset.path, side);
  return paths && { block, side, paths };
}
document.addEventListener('dragover', (ev) => {
  if (!dragging) return;
  const to = projectDrop(ev);
  markDrop(to?.block ?? null, to?.side);
  // No `preventDefault` is the refusal, so the cursor agrees with the line.
  if (to) ev.preventDefault();
}, true);
document.addEventListener('drop', (ev) => {
  const to = projectDrop(ev);
  const path = dragging;
  if (!to || !path) return;
  ev.preventDefault();
  dragging = null;
  markDrop(null);
  projectDropped = { path, until: performance.now() + 2000 };
  void reorderCheckouts(to.paths).then((took) => { if (!took) renderRail(); });
}, true);

/** The row or project block the drop line is on, while a drag is over one. */
/** @type {HTMLElement | null} */
let dropMark = null;

/** Draw where a drop on `row` lands — a line above or below it, or the row lit as
 *  the one it would group with — or take the mark away with `null`. `first` is the
 *  lower half of an open group's head, which is the top of the group, so it draws
 *  the line under the head.
 *
 *  A class rather than a node, so a rail rebuild cannot leave a stray one behind:
 *  a rebuilt row is a fresh node without it, and the next `dragover`, a few
 *  hundred milliseconds later at most, puts it back. */
function markDrop(/** @type {HTMLElement | null} */ row, /** @type {DropZone | null} */ zone = null) {
  if (dropMark && dropMark !== row) dropMark.classList.remove('drop-before', 'drop-after', 'drop-into');
  dropMark = row;
  if (!row) return;
  row.classList.toggle('drop-before', zone === 'before');
  row.classList.toggle('drop-after', zone === 'after' || zone === 'first');
  row.classList.toggle('drop-into', zone === 'into');
}

/** @typedef {'before' | 'after' | 'first' | 'into'} DropZone */
/** @typedef {import('./core.js').RailGroup} RailGroup */
/** @typedef {import('../snapshot').SessionView} SessionView */
/** One line of a checkout's list: a session, or a group and its live members. */
/** @typedef {{ s: SessionView } | { g: RailGroup, members: SessionView[] }} RailItem */

/** How long a drag has to rest on the middle of a row before a drop there groups.
 *
 *  **Sorting is the gesture you get, grouping the one you ask for.** Without the
 *  hold the middle of every row was a group target, and a drag that only meant to
 *  sort grouped whatever it crossed when let go a little early. While the pointer
 *  moves, each row splits in two halves and a drop sorts, as it always did; held
 *  still on the middle half this long, the row lights up and a drop groups.
 *  0.7s was tried in the mock-up first and asked to be a fifth shorter. */
const GROUP_HOLD_MS = 560;

/** A random id, not a counter: two windows on one checkout share the list. */
const newGroupId = () => `g${Math.random().toString(36).slice(2, 10)}`;

/** Where the pointer has rested during the current drag, and since when. A key
 *  rather than the node, because a rebuild may replace the node under a pointer
 *  that never moved. */
let rest = { key: '', since: 0 };

/** @returns {e is RailGroup} */
const isGroup = (/** @type {string | RailGroup} */ e) => typeof e !== 'string';

/** What a drop on `row` would do, from where the pointer is on it and how long it
 *  has rested there.
 *
 *  @param {DragEvent} ev
 *  @param {HTMLElement} row
 *  @param {{ key: string, head: boolean, open: boolean, sameGroup: boolean }} on
 *    `head` for a group's head, `open` for an unfolded one, `sameGroup` when the
 *    row is a member of the group the dragged row is already in — where the only
 *    thing to do is sort.
 *  @returns {DropZone}
 */
function dropZone(ev, row, on) {
  const box = row.getBoundingClientRect();
  const f = box.height ? (ev.clientY - box.top) / box.height : 0;
  const middle = f >= 0.25 && f <= 0.75;
  const key = on.key + (middle ? ':mid' : '');
  const now = performance.now();
  if (rest.key !== key) rest = { key, since: now };
  // Past the middle means after, which is the only way to reach the bottom.
  /** @type {DropZone} */
  let zone = f > 0.5 ? 'after' : 'before';
  const groupable = rowDrag !== null && rowDrag.g === null && !on.sameGroup;
  if (middle && groupable && now - rest.since >= GROUP_HOLD_MS) zone = 'into';
  /* **The lower half of an open head is the top of its group.** Aiming at the
     first place in a group is aiming at the line between the head and the first
     member; read as "after the head" that dropped the row into the group's last
     place, so nothing seemed to move. A group being dragged is never put inside
     one, so for it this stays "after the whole group". */
  if (on.head && on.open && zone === 'after' && rowDrag?.g === null) zone = 'first';
  return zone;
}

/** The rail's own order for one checkout, with anything the order has never seen
 *  **above** every placed row — `byNewest` is ascending over an age, so the newest
 *  session is first, and a worktree you just cut is the newest thing there is. The
 *  body says what sending them to the bottom cost.
 *
 *  @param {string} path
 *  @param {import('../snapshot').SessionView[]} list
 */
function inRailOrder(path, list) {
  const order = sessionOrder[path] ?? [];
  if (!order.length) return list.slice().sort(byNewest);
  // Built once rather than `indexOf` per comparison, which walks the list again
  // for every pair the sort looks at.
  /* A group's members rank at the group's place, in the group's own order, so the
     list reads as one sequence whether or not the group is drawn. */
  /** @type {Map<string, number>} */
  const at = new Map();
  order.forEach((e, i) => {
    if (!isGroup(e)) at.set(e, i);
    else e.members.forEach((m, j) => at.set(m, i + (j + 1) / (e.members.length + 1)));
  });
  /* A session the order has never seen ranks **above** every placed row, not
     below. `created_ms` is an age, so `byNewest` ascending is newest first — and a
     worktree you have just cut is the newest thing there is. Sent to the bottom it
     dropped off the end of an eight-row rail the moment it appeared, and a single
     drag made that permanent for the checkout. */
  const rank = (/** @type {import('../snapshot').SessionView} */ s) => at.get(s.id) ?? -1;
  return list.slice().sort((a, b) => rank(a) - rank(b) || byNewest(a, b));
}

/** A checkout's list as it is drawn: each session on its own line, unless it is in
 *  a group with at least one other live member, in which case the group stands at
 *  its first member's place with every live member under it.
 *
 *  **A group of one is drawn as its row.** An archived member leaves the list
 *  rather than the group, so a group can shrink to one live member without a
 *  write; a head over a single row says nothing, so it is not drawn, and the next
 *  write drops the group (`placeRow`).
 *
 *  @param {string} path
 *  @param {SessionView[]} rows the sessions in rail order — see `inRailOrder`
 *  @returns {RailItem[]}
 */
function railLayout(path, rows) {
  const groups = (sessionOrder[path] ?? []).filter(isGroup);
  const live = new Map(rows.map((s) => [s.id, s]));
  /** @type {RailItem[]} */
  const out = [];
  const placed = new Set();
  for (const s of rows) {
    if (placed.has(s.id)) continue;
    const g = groups.find((x) => x.members.includes(s.id));
    const members = g ? g.members.flatMap((m) => live.get(m) ?? []) : [];
    if (g && members.length > 1) {
      for (const m of members) placed.add(m.id);
      out.push({ g, members });
    } else {
      out.push({ s });
    }
  }
  return out;
}

/** The order to write back for what is drawn, with each group carrying only
 *  its live members. Built from the drawing rather than the stored list for the
 *  reason `dropSessionRow` used to give — a session that has gone takes its place
 *  with it.
 *
 *  @param {RailItem[]} layout
 *  @returns {(string | RailGroup)[]}
 */
function layoutEntries(layout) {
  return layout.map((it) => ('g' in it ? { ...it.g, members: it.members.map((m) => m.id) } : it.s.id));
}

/** Move a row or a group to where a drop put it, and return the whole new list.
 *
 *  The whole list rather than a pair, for the reason `reorderCheckouts` gives: an
 *  order stored as a list is one write that cannot half-apply, and a drop that
 *  moves a row *and* makes or empties a group is still one.
 *
 *  @param {(string | RailGroup)[]} entries from `layoutEntries`
 *  @param {{ id: string | null, g: string | null }} moved
 *  @param {{ id: string | null, g: string | null, zone: DropZone }} onto
 *  @param {(id: string) => string} nameOf the name a new group takes from the row it was dropped on
 */
function placeRow(entries, moved, onto, nameOf) {
  const list = entries.map((e) => (isGroup(e) ? { ...e, members: [...e.members] } : e));
  const groupAt = (/** @type {string} */ gid) => list.findIndex((e) => isGroup(e) && e.g === gid);
  /** @returns {{ arr: string[] | (string | RailGroup)[], i: number, group: RailGroup | null } | null} */
  const find = (/** @type {string} */ id) => {
    for (let i = 0; i < list.length; i++) {
      const e = list[i];
      if (e === id) return { arr: list, i, group: null };
      if (isGroup(e)) {
        const j = e.members.indexOf(id);
        if (j >= 0) return { arr: e.members, i: j, group: e };
      }
    }
    return null;
  };
  /** @type {string | RailGroup} */
  let item;
  if (moved.g !== null) {
    const i = groupAt(moved.g);
    if (i < 0) return entries;
    item = /** @type {RailGroup} */ (list.splice(i, 1)[0]);
  } else {
    const at = moved.id === null ? null : find(moved.id);
    if (!at || moved.id === null) return entries;
    at.arr.splice(at.i, 1);
    item = moved.id;
  }
  const target = onto.g !== null ? /** @type {RailGroup | undefined} */ (list[groupAt(onto.g)]) : undefined;
  if (onto.g !== null && !target) return entries;
  if ((onto.zone === 'into' || onto.zone === 'first') && typeof item === 'string') {
    if (target) {
      if (onto.zone === 'first') target.members.unshift(item);
      else target.members.push(item);
    } else if (onto.id !== null) {
      const at = find(onto.id);
      if (!at) return entries;
      if (at.group) at.group.members.splice(at.i + 1, 0, item);
      else {
        const g = { g: newGroupId(), name: nameOf(onto.id), members: [onto.id, item] };
        list.splice(at.i, 1, g);
      }
    }
  } else if (target) {
    list.splice(groupAt(target.g) + (onto.zone === 'before' ? 0 : 1), 0, item);
  } else if (onto.id !== null) {
    const at = find(onto.id);
    if (!at) return entries;
    if (at.group && typeof item !== 'string') return entries; // a group never goes inside a group
    at.arr.splice(at.i + (onto.zone === 'before' ? 0 : 1), 0, /** @type {any} */ (item));
  }
  // Under two members a group is a head over one row, so it becomes that row again.
  return list.flatMap((e) => (isGroup(e) && e.members.length < 2 ? e.members : [e]));
}

/** Whether a session is a review: the worktree says so, and `triage::review_tree`
 *  names it for the Review button and for an automation alike, also one that
 *  reviews with a skill of its own and so carries no review pass. */
const isReview = (/** @type {SessionView} */ s) => /^review-\d+$/.test(s.workspace);

/** Put the reviews that are in no group in the checkout's reviews group, newest on
 *  top, and make that group once there are two to hold: last in the list, so your
 *  own work stays above it. Where you drag it after that is where it stays.
 *
 *  Only while drawing, and only for a loose one: a review you dragged into another
 *  group stays there, and one you took out stays out (`looseReviews`). A group you
 *  named Reviews yourself is used rather than joined by a second one.
 *
 *  @param {string} path
 *  @param {SessionView[]} sessions the live sessions of the checkout
 */
function groupReviews(path, sessions) {
  const stored = sessionOrder[path] ?? [];
  const groups = stored.filter(isGroup);
  const joining = sessions
    .filter((s) => isReview(s) && !looseReviews.has(s.id) && !groups.some((g) => g.members.includes(s.id)))
    .sort(byNewest)
    .map((s) => s.id);
  if (!joining.length) return;
  const into = groups.find((g) => g.reviews) ?? groups.find((g) => g.name.trim().toLowerCase() === 'reviews');
  if (into && sessions.some((s) => into.members.includes(s.id))) {
    setSessionOrder(path, stored
      .filter((e) => isGroup(e) || !joining.includes(e))
      .map((e) => (e === into ? { ...into, members: [...joining, ...into.members] } : e)));
    return;
  }
  // A group of one is drawn as its row, so the first review waits for a second.
  if (joining.length < 2) return;
  const drawn = layoutEntries(railLayout(path, inRailOrder(path, sessions)));
  /** @type {RailGroup} */
  const made = { g: newGroupId(), name: 'Reviews', members: joining, reviews: true };
  setSessionOrder(path, [...drawn.filter((e) => isGroup(e) || !joining.includes(e)), made]);
}

/** Rewrite one group of a checkout's list — fold it, rename it, or with `null`
 *  dissolve it into its members where it stands. */
function editGroup(/** @type {string} */ path, /** @type {string} */ gid, /** @type {((g: RailGroup) => RailGroup) | null} */ edit) {
  const order = sessionOrder[path] ?? [];
  // Before the write: the next draw would put ungrouped reviews straight back.
  if (!edit) setLooseReviews(order.flatMap((e) => (isGroup(e) && e.g === gid ? e.members : [])), true);
  setSessionOrder(path, order.flatMap((e) => {
    if (!isGroup(e) || e.g !== gid) return [e];
    return edit ? [edit(e)] : e.members;
  }));
  renderRail();
}

/** The member a folded group speaks for: the one that needs you most, by the same
 *  classes the dots wear, and the first in the group's order on a tie. Rule 4 in
 *  `CLAUDE.md` is why: a fold must never hide an agent that is waiting on you. */
function mostUrgent(/** @type {SessionView[]} */ members) {
  const rank = (/** @type {SessionView} */ s) => {
    const d = dotClass(s);
    if (d === 'blocked') return 0;
    if (d === 'build' || d === 'bad') return 1;
    if (d === 'done') return 2;
    if (d === 'working') return 3;
    return 4;
  };
  return members.reduce((best, s) => (rank(s) < rank(best) ? s : best));
}

/* **A group folds the way a checkout does** (`setFolded`): the members stay while
   the body's grid row shrinks to `0fr`, and go once it has. Opening draws them
   into a shut body and opens it. The body is one kept node per group, so the
   move has a start; see `groupBody`. */
/** Groups folding away right now, whose rows stay until the fold is over. */
const groupClosing = new Set();
/** Groups whose caret should turn from where it was, once, on the next head. */
const groupTurning = new Set();

function foldGroup(/** @type {string} */ path, /** @type {string} */ gid, /** @type {boolean} */ on) {
  if (!stillMotion()) {
    groupTurning.add(gid);
    if (on) {
      groupClosing.add(gid);
      setTimeout(() => { groupClosing.delete(gid); renderRail(); }, FOLD_MS + 40);
    }
  }
  editGroup(path, gid, (x) => ({ ...x, folded: on || undefined }));
}

/** The box a group's member rows are drawn in, kept across builds: its signature
 *  never moves, and `fill` reconciles the rows inside it on every pass. A box
 *  rebuilt on each fold would have no height to move from.
 *
 *  **Clipped only while it moves or is shut.** Its rows need `overflow:hidden`
 *  to shrink, and that would also cut the drop line off the first member's top
 *  edge and the focus ring off every member, so `moving` holds the clip for the
 *  length of the move and an open body clips nothing.
 *
 *  @param {RailGroup} g
 *  @param {{ key: string, sig: string, build: () => Element }[]} rows the members to draw now
 */
function groupBody(g, rows) {
  return {
    key: `gb:${g.g}`,
    sig: 'gbody',
    build: () => {
      const box = el('div', `gbody${g.folded ? ' shut' : ''}`);
      box.appendChild(el('div', 'gbody-in'));
      return box;
    },
    fill: (/** @type {HTMLElement} */ box) => {
      reconcile(/** @type {Element} */ (box.firstElementChild), rows);
      const shut = !!g.folded;
      if (shut === box.classList.contains('shut')) return;
      if (!shut) void box.offsetHeight; // the rows land shut first, so the opening has a start
      box.classList.add('moving');
      box.classList.toggle('shut', shut);
      setTimeout(() => box.classList.remove('moving'), FOLD_MS + 40);
    },
  };
}

/** A group's head: the caret, its name, and when folded the most urgent member's
 *  dot and word. A press folds or opens it; the menu renames or ungroups it.
 *
 *  **Current while folded over the session you are on**, so the rail never loses
 *  the row the centre pane is showing — `MOD Space` can land on a member of a
 *  folded group, and the head is then what says where you are. */
function groupHead(/** @type {string} */ path, /** @type {RailGroup} */ g, /** @type {SessionView[]} */ members) {
  const btn = el('button', 'sess ghead');
  btn.dataset.group = g.g;
  btn.setAttribute('aria-expanded', String(!g.folded));
  btn.setAttribute('aria-current', String(!!g.folded && !startingShown() && members.some((m) => m.id === selected)));
  const row = el('div', 'sess-row');
  const turn = row.appendChild(el('span', 'gcaret')).appendChild(caret());
  /* A new head after every fold, so the caret's own transition would never run:
     it starts where it was and turns on the next frame, as `checkoutHead`'s does. */
  if (groupTurning.delete(g.g)) {
    turn.style.transform = g.folded ? 'rotate(90deg)' : 'none';
    requestAnimationFrame(() => { void turn.getBoundingClientRect(); turn.style.transform = ''; });
  }
  row.appendChild(el('span', 'sess-name', g.name));
  btn.appendChild(row);
  if (g.folded) {
    const top = mostUrgent(members);
    const sub = el('div', 'sess-sub');
    sub.appendChild(el('span', sessionDot(top)));
    // A fold must not hide that the microphone is on.
    if (members.some((m) => isRecorded(m.id))) sub.appendChild(recordMark());
    const word = stateLabel(top);
    const st = sub.appendChild(el('span', `sess-state ${stateClass(top)}`, word));
    st.title = `${railName(top, { id: top.workspace })}: ${stateLabel(top, true)}`;
    btn.appendChild(sub);
  }
  btn.onclick = () => foldGroup(path, g.g, !g.folded);
  btn.oncontextmenu = (ev) => openMenu(ev, [
    ['rename', null, () => renameGroup(path, g)],
    ['ungroup', null, () => editGroup(path, g.g, null)],
  ]);
  return btn;
}

/** Rename a group in place, the way `renameSession` renames a row: the rail holds
 *  still while the box is open, Enter or a blur keeps the name, Escape drops it,
 *  and a blank name keeps the old one rather than leaving a head with none. */
function renameGroup(/** @type {string} */ path, /** @type {RailGroup} */ g) {
  const head = $('rail').querySelector(`[data-group="${g.g}"]`);
  const span = head?.querySelector('.sess-name');
  if (!head || !span) return;
  editingName = `g:${g.g}`;
  const input = document.createElement('input');
  input.className = 'sess-rename';
  input.draggable = false;
  const row = /** @type {HTMLElement} */ (head);
  row.draggable = false;
  input.value = g.name;
  span.replaceWith(input);
  input.focus();
  input.select();
  let done = false;
  const finish = (/** @type {boolean} */ commit) => {
    if (done) return;
    done = true;
    editingName = null;
    input.replaceWith(span);
    row.draggable = true;
    const given = input.value.trim();
    if (commit && given && given !== g.name) editGroup(path, g.g, (x) => ({ ...x, name: given }));
    else renderRail();
  };
  input.onkeydown = (e) => {
    if (e.key === 'Enter') { e.preventDefault(); finish(true); }
    else if (e.key === 'Escape') { e.preventDefault(); finish(false); }
    e.stopPropagation();
  };
  input.onblur = () => finish(true);
  input.onclick = (e) => e.stopPropagation();
  input.onpointerdown = (e) => e.stopPropagation();
}

/** What each row's menu offers for groups, filled by `fillSessions` on every
 *  build because the answer depends on the row drawn above it. */
/** @type {Map<string, { join: (() => void) | null, leave: (() => void) | null }>} */
const groupActs = new Map();

/** The menu's way to group, for the keyboard and for anyone who would rather not
 *  drag — the reorder has no key path, so the menu is it. */
function groupMenu(/** @type {SessionView} */ s) {
  const acts = groupActs.get(s.id);
  if (!acts) return [];
  /** @type {import('./core.js').MenuItem[]} */
  const items = [['group with the row above', null, acts.join]];
  if (acts.leave) items.push(['leave group', null, acts.leave]);
  return items;
}

/** ` in alpha`, for a message read away from the rail — or nothing at all when
 *  there is only one checkout.
 *
 *  **Where identity is actually missing.** Every pane sits on one row beside the
 *  identity chip, which names the checkout you are in; a modal does not, and a
 *  toast outlives the glance that raised it. `main` and `invoice` name a workspace
 *  in *every* checkout, and a session name is no more unique — so a confirmation
 *  that says "Swap branches between main and invoice?" says nothing about which
 *  pair.
 *
 *  It became reachable with the rail: a row in a checkout you are not looking at
 *  is actionable now, and `callFor` sends the action to that row's daemon. Before
 *  that there was one checkout and nothing to confuse.
 *
 *  Empty on a single-checkout install, which is every install today — naming the
 *  only checkout there is would be noise on every dialog.
 *
 *  @param {any} s a session, whose checkout is derived the way everything else is
 */
function inCheckout(s) {
  if (CHECKOUTS.length < 2) return '';
  const c = checkoutOf(s.id);
  return c ? ` in ${c.name}` : '';
}

/** The strip naming one checkout, above its groups.
 *
 *  Drawn only when there is more than one, so a single-checkout install is
 *  untouched. `aria-current` rather than a class alone, because "the one you are
 *  in" is the fact a screen reader needs and the colour is what a sighted reader
 *  gets instead.
 *
 *  **The verbs are not here**, and `addRow` carries that argument: they were, for
 *  one commit, and three labels do not fit a header that has to survive a 210px
 *  rail.
 *
 *  @param {import('./core.js').Target} c
 */
function checkoutHead(c) {
  /* One button, like `groupHead`: a press anywhere on the strip folds or opens the
     project. Going to a project is what its session rows are for. */
  const head = el('button', 'co-head');
  head.type = 'button';
  // What the top strip used to say: this is where the repository lives now.
  head.title = repoSummary(c);
  const shut = folded.has(c.path);
  if (!c.live) head.classList.add('down');
  head.setAttribute('aria-expanded', String(!shut));
  head.setAttribute('aria-current', String(c.path === activeCheckout().path));
  head.onclick = () => setFolded(c.path, !shut);

  const turn = head.appendChild(el('span', 'cofold')).appendChild(caret());
  /* A new head after every fold, so the caret's own transition would never run:
     it starts where it was and turns on the next frame. */
  if (turning.delete(c.path)) {
    turn.style.transform = shut ? 'rotate(90deg)' : 'none';
    requestAnimationFrame(() => { void turn.offsetWidth; turn.style.transform = ''; });
  }

  /* Hidden from a screen reader: the name beside it says the same, in full. */
  const badge = checkoutBadge(c);
  badge.setAttribute('aria-hidden', 'true');
  head.appendChild(badge);

  head.appendChild(el('span', 'co-name', c.name));

  if (c.clash) {
    /* Two daemons polling one repository cannot see each other's fix runs, and
       nothing else in the product would ever say so — the host finds this out
       only when the second daemon reports what it will poll. */
    const warn = el('span', 'co-clash', 'same repo');
    warn.title = `also open as ${c.clash} — their fix runs cannot see each other`;
    head.appendChild(warn);
  }
  if (!c.live) head.appendChild(el('span', 'co-clash', 'down'));
  else head.appendChild(checkoutCount(c));
  // A fold must not hide that the microphone is on.
  if (shut && Voice.recording()?.checkout === c.path) head.appendChild(recordMark());

  head.oncontextmenu = (ev) => openMenu(ev, [
    [shut ? 'show' : 'fold away', null, () => setFolded(c.path, !shut)],
    // A dead checkout's row exists so this can be pressed; a live one has nothing
    // to reopen.
    ['reopen', null, c.live ? null : () => reopenCheckout(c)],
    ['rename\u2026', null, () => void renameCheckout(c)],
    ['colour and icon…', null, () => Settings.openProject(c.path)],
    ['close', 'bad', () => closeCheckout(c)],
  ]);

  /* Drag the header to reorder the rail. HTML5 drag-and-drop rather than pointer
     maths: the rail is one column, so the only question is "above or below this
     one", and `projectDrop` answers it. The order is the host's — see
     `Host::order_checkouts` — so a drop posts it rather than writing a local key. */
  head.draggable = true;
  head.ondragstart = (ev) => {
    dragging = c.path;
    // Absent only for a synthetic event nothing here dispatches.
    if (!ev.dataTransfer) return;
    ev.dataTransfer.effectAllowed = 'move';
    // Firefox starts no drag at all without a payload, even one nothing reads.
    ev.dataTransfer.setData('text/plain', c.path);
  };
  head.ondragend = () => { dragging = null; markDrop(null); renderRail(); };
  return head;
}

/** How many live sessions a checkout holds.
 *
 *  **Only the total.** `wants_attention` is set by a finished turn too, so a
 *  count of it here would claim something is waiting when nothing asked. The
 *  rows' own dots say which session wants you.
 *
 *  @param {import('./core.js').Target} c
 */
function checkoutCount(c) {
  const mine = (snapshotOf(c.path)?.sessions ?? []).filter((s) => !isArchived(s));
  const count = rollCount(el('span', 'co-count'), mine.length, `live:${c.path}`, 'idle');
  count.title = `${mine.length} live session(s)`;
  return count;
}

/** Dot colour for a PR, sharing the session legend so one key covers both (§9). */
function prDot(/** @type {import('../snapshot').PrView} */ p) {
  // Red first, above everything. A PR that is failing or conflicting is failing
  // whoever happens to be sitting in it, and the teal "a session holds this" used
  // to hide exactly that: you opened a session on a red PR and the row went calm.
  if (inTrouble(p)) return 'build';
  /* **The PR's state and nothing else.** A session holding it gave the row an
     `auto` class after `.dot.auto` was gone, so a green PR with a session in it
     drew the grey default. The row's `session` button already says one is there. */
  if (p.is_draft) return 'idle';
  if (p.needs_you) return 'blocked';
  if (p.checks === 'passing') return 'ok';
  return 'idle';
}

let showPrs = true;
/** The pane is folding shut, and its rows stay in it until it is. */
let prsFolding = false;

function togglePrs() {
  showPrs = !showPrs;
  prsFolding = !showPrs;
  foldPane($('prpane'), renderRail, () => {
    if (!prsFolding) return;
    prsFolding = false;
    renderRail();
  });
}

/** The session a pointer just picked, so the `click` behind it does not pick it
 *  again. See `sessionRow`. */
/** @type {string | null} */
let picked = null;

/** The one button on a PR row: start the pass that answers its threads.
 *
 *  **It does the thing rather than offering a menu of things.** It used to open
 *  `prMenu`, which is the same list a right-click already gives, so the row had two
 *  gestures for one menu and none for the action everybody wanted. A right-click
 *  still opens the menu; this is the verb.
 *
 *  **And the verb is the pane pass.** `/orchd:handle-review` in a session you
 *  watch: one agent, `AskUserQuestion` for the calls it cannot make, replies
 *  drafted and posted only on a go. There was a second review verb, an overlay of
 *  cards; a review you finish in a terminal won, and the overlay was removed. */
function reviewButtons(/** @type {import('../snapshot').PrView} */ p) {
  const wrap = el('span', 'prpair');
  /* `handle`, not `resolve`. GitHub has a literal "Resolve conversation" button,
     and this flow's own first paragraph says marking a thread resolved stays the
     reviewer's — so a row button saying `resolve`, beside a PR, promised the one
     thing the pass refuses to do. It also now says the same word as the skill it
     starts. */
  const btn = prAction('button', 'handle', 'Handle');
  btn.title = `Work #${p.number}'s review threads in a pane you can take over`;
  btn.onclick = (ev) => {
    // The row is an anchor to the PR on GitHub; this is not that.
    ev.preventDefault();
    ev.stopPropagation();
    void startHandleReview(p.number, btn);
  };
  wrap.appendChild(btn);
  return wrap;
}

/* Menu copy, one convention for all of them: a lowercase verb phrase, and the
   object only when it is *not* the row you right-clicked — the row already says
   which session, so "fork session" says it twice, while "swap with main" names
   something else and earns it. No trailing ellipsis on the ones that open a
   prompt or a picker: every item here leads somewhere, so marking three of them
   is noise rather than a distinction. */

/** Everything you can start from a PR row.
 *
 *  The same list behind the `review` button and behind a right-click, because
 *  they are the same question — "do something with this PR" — and having two
 *  different menus for it is how you end up hunting for the one that has the item
 *  you want. */
/** @returns {[string, string | null, (() => void) | null][]} */
function prMenu(/** @type {import('../snapshot').PrView} */ p, /** @type {HTMLButtonElement | null} */ btn) {
  return /** @type {[string, string | null, (() => void) | null][]} */ ([
    ['open in main checkout', null, () => openPr(p.number, 'main')],
    ['open in worktree', null, () => openPr(p.number, 'worktree')],
    // Greyed where the row offers no press, for the reason the row's chip gives.
    ['handle review', null, p.press.kind === 'refused' ? null : () => startHandleReview(p.number, btn)],
    copyRow('copy PR number', String(p.number)),
  ]);
}

/** Start a plain session on a PR: a worktree pinned to its head branch, or the
 *  main checkout moved onto it. */
async function openPr(/** @type {number} */ number, /** @type {string} */ where) {
  try {
    const r = await call(`/api/pr/${number}/open`, { where });
    setPendingSelect(r.session);
    toast(`#${number} in ${r.workspace}`);
  } catch (e) {
    toast(reason(e), true);
  }
}

/** Start the pane pass on a PR, and land on the session doing it. */
/** Start a run on a PR, and ask what to do with a dirty tree rather than only
 *  refuse: set the files aside on the bank, or commit them. Resolves the
 *  daemon's answer, or null when the question was dismissed.
 *
 *  **Both ways out are one click**, because the refusal alone ("commit or
 *  stash first") sent you to a terminal to do what the daemon can do for you.
 *  @param {number} number @param {string} action */
async function startPrRun(number, action) {
  try {
    return await call(`/api/pr/${number}/${action}`);
  } catch (e) {
    const gate = gateOf(e);
    if (gate?.gate !== 'dirty') throw e;
    const n = gate.files.length;
    const files = `${n} uncommitted file${n === 1 ? '' : 's'}`;
    const pick = await chooseBox(
      `The tree of #${number} has ${files}, and the run writes into it. Set them aside (you can put them back from its changes pane), or commit them to the branch?`,
      { ok: 'Set them aside', other: 'Commit them' },
    );
    if (pick === null) return null;
    const r = await call(`/api/pr/${number}/${action}`, { dirty: pick ? 'bank' : 'commit' });
    toast(pick ? `${files} set aside` : `${files} committed`);
    return r;
  }
}

async function startHandleReview(/** @type {number} */ number, /** @type {HTMLButtonElement | null} */ btn) {
  if (btn) btn.disabled = true;
  try {
    const r = await startPrRun(number, 'handle-review');
    if (!r) return;
    setPendingSelect(r.session);
    toast(`handling #${number}`);
  } catch (e) {
    toast(reason(e), true);
  } finally {
    if (btn) btn.disabled = false;
  }
}

/** A PR row's verb: a raised button with the verb's own icon and its word.
 *
 *  **The icon carries the colour, the word stays the text colour**: amber while
 *  it is yours to press, blue while the run it started is going. The same icon
 *  either way rather than a spinner, so a row reads the same verb before and
 *  during, and nothing on the rail moves while an agent works (a rebuilt row
 *  would restart an animation every snapshot anyway).
 *
 *  @template {'button' | 'span'} T
 *  @param {T} tag a span for the running one, which is a link to the run rather
 *         than a press
 *  @param {'fix' | 'handle'} verb
 *  @param {string} label
 *  @param {boolean} [running]
 *  @returns {HTMLElementTagNameMap[T]} */
function prAction(tag, verb, label, running = false) {
  return iconLabel(tag, 'pract' + (running ? ' running' : ''), label, verb === 'fix'
    ? 'M10.5 2.5a3 3 0 0 0-3.2 4.2L2.8 11.2a1.2 1.2 0 0 0 1.7 1.7l4.5-4.5a3 3 0 0 0 4.2-3.2l-1.8 1.8-1.6-.4-.4-1.6z'
    : 'M3 3.5h10v7H7l-3 2.5v-2.5H3z');
}

/** A hand-triggered run against a PR. `action` is the endpoint; `label` is what
 *  the button says, because the endpoint's name is not the useful word on a row.
 *  A refusal from the guard table is shown verbatim: it is the whole point of
 *  triggering by hand. */
function actionButton(/** @type {import('../snapshot').PrView} */ p, /** @type {string} */ action, /** @type {string} */ label) {
  const b = prAction('button', 'fix', label);
  /* **The PR's own base, not the checkout's default.** This said "Rebase on
     develop" on every repo, and `snap.upstream_ref` was only half a fix: the run
     this describes resolves `rebase_target`, which takes the PR's `base_ref` and
     falls back to `upstream_ref` only when the poller does not know one. A PR
     against a release branch, or stacked on another PR's head, would be promised
     one ancestor and force-pushed onto another — and this is the one button here
     that rewrites published history. */
  b.title = `Rebase on ${p.base_ref || snap.upstream_ref || 'its base'},`
    + ' fix what CI says, push — in a pane you can take over';
  b.onclick = async (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    b.disabled = true;
    try {
      const r = await startPrRun(p.number, action);
      if (!r) return;
      setPendingSelect(r.session);
      toast(`${label} ${p.number}`);
    } catch (e) {
      toast(reason(e), true);
    } finally {
      b.disabled = false;
    }
  };
  return b;
}

/** Fill the PR pane, keeping every row whose own signature has not moved.
 *
 *  Split out of a `prGroup()` that returned a fresh tree: the pane is redrawn
 *  whenever the rail is, and the rail is redrawn whenever any session's state
 *  moves — none of which this pane shows. `core.reconcile` has the measurements.
 *
 *  The head names its own inputs rather than taking the rail's `chrome`, the way
 *  `queue.js` does for the pane beside it: what it draws is the PR list and the
 *  poll, and neither moves when a session does. */
function fillPrGroup(/** @type {HTMLElement} */ block, /** @type {HTMLElement} */ group) {
  const prs = snap.prs || [];
  /* It lists one checkout's PRs — the one you are in — and it sits below the
     scroller, so the header whose badge would have said which has scrolled away.
     Its own head wears the badge instead. Only with several checkouts open, like
     every other piece of this chrome. */
  const owner = badgesShown() ? activeCheckout() : null;

  /* Whether there is an age to show, not what it says: `paintSig` drops every
     `_ms` field, because the text is a `data-clock` node `tick` rewrites in
     place. `snap.pr_poll` earns its place the same way it does in `queue.js` —
     `refreshButton` clears the spinner it started when that counter moves. */
  const hasAge = snap.pr_age_ms != null && !snap.pr_polling;
  const headSig = paintSig([showPrs, snap.pr_error, snap.pr_poll ?? 0,
    !!snap.pr_polling, hasAge, owner && badgeKey(owner)]);

  /** @type {any[]} */
  const items = [{ key: 'head', sig: headSig, build: () => prHead(owner) }];
  if (!showPrs && !prsFolding) {
    reconcile(group, items);
    return;
  }

  /* The body lives in its own element rather than loose in the group, so this
     pane has the shape the review queue already had: a head that stays put and a
     list that scrolls under it. That is what lets one rule cap both at ten rows
     without either pane having to know how tall its own head is — and it is why
     the two empty states had drifted apart in the first place, each being styled
     where it happened to sit. */
  items.push({
    key: 'list',
    sig: 'prlist',
    build: () => el('div', 'prlist'),
    fill: (/** @type {HTMLElement} */ list) => {
      const late = waited(list);
      reconcile(list, prRowItems(prs));
      if (late) arrive(list);
    },
  });
  reconcile(group, items);
}

/** The PR pane's head: whose PRs, the poll age and the refresh button.
 *
 *  @param {import('./core.js').Target | null} owner the checkout, with several open */
function prHead(owner) {
  const head = el('button', 'prgroup-head');
  head.setAttribute('aria-expanded', String(showPrs));
  head.appendChild(caret());
  head.appendChild(el('span', 'eyebrow', 'PRs'));
  if (owner) head.appendChild(checkoutBadge(owner));

  // The summary sits where the detail already is, rather than duplicated at
  // the top of the rail (§9).
  const count = el('span', 'prcount');
  if (snap.pr_error) {
    count.appendChild(el('b', 'f', 'unavailable'));
    head.title = snap.pr_error;
  } else if (snap.pr_age_ms != null && !snap.pr_polling) {
    /* **No count and no "N failing"**: every row says its own state on its dot,
       and which one needs you is its button, so the head repeating either was a
       second copy of the same news. What is left is how long since a poll
       actually landed. Live-ticked off the snapshot clock like the rail's other
       ages, so a poller that is stuck without erroring reads as stale rather than
       current. Hidden while a fetch is in flight. */
    count.appendChild(clock('prage', snap.pr_age_ms, ' ago', ''));
  }
  head.appendChild(count);
  /* No badge for the token's source. It used to carry a `⚠` when the token came
     from `gh auth token`, whose scopes are wider than §6 wants — but that is the
     fallback which makes the app work at all, so the mark was permanent, could not
     be acted on without setting up a PAT, and sat next to the PR count as if
     something were wrong. `token_source` is still in the snapshot for anyone
     diagnosing over the API; it is just not a thing to look at every day. */
  head.appendChild(refreshButton('pr', snap.pr_poll ?? 0, '/api/prs/refresh', snap.pr_polling));
  head.onclick = togglePrs;
  return head;
}

/** One item per PR row, plus the two states that replace the whole list. */
function prRowItems(/** @type {any[]} */ prs) {
  // Held in a local, because the narrowing does not reach inside `build`.
  const failed = snap.pr_error;
  if (failed) {
    return [{
      key: 'error',
      sig: paintSig([failed]),
      /* The cause is the head's tooltip, as in the review queue; the row only
         says that it failed and offers the head's own refresh. */
      build: () => quietState({
        glyph: GLYPH.fault,
        title: 'PRs unavailable',
        action: { label: 'Try again', run: () => /** @type {HTMLElement | null} */ (document.querySelector('#prpane .prgroup-head .rvrefresh'))?.click() },
      }),
    }];
  }
  if (!prs.length) {
    return [{ key: 'empty', sig: 'none', build: () => quietState({ glyph: GLYPH.pr, title: 'No open PRs' }) }];
  }
  /* Everything a row reads from outside the PR itself is named here: whether its
     session is the one you are in, which marks the `session` chip. A reused row
     keeps the closures it was built with, so a signature that missed one would
     leave a chip pointing at the wrong place. */
  return prs.slice(0, QUEUE_MAX).map((/** @type {any} */ p) => ({
    key: `pr:${p.number}`,
    /* `press` rides inside `p`, so a run starting or ending repaints the row
       through `p` alone: it is the daemon's answer to what the row draws. */
    sig: paintSig([p, p.session === selected]),
    build: () => prRow(p),
  }));
}

/** One PR: what it is, what it wants, and the one chip that moves you. */
function prRow(/** @type {any} */ p) {

    // Rows for PRs that already have a session are dimmed, and the chip at the
    // end of the row goes to it (§9).
    const row = el('a', 'prrow' + (p.session ? ' linked' : ''));
    row.href = safeHref(p.url);
    row.oncontextmenu = (ev) => openMenu(ev, prMenu(p, null));
    // ⌘-click, middle-click and copy-link all behave, and the browser already
    // holds the GitHub session.
    row.target = '_blank';
    row.rel = 'noreferrer';
    row.appendChild(el('span', 'dot ' + prDot(p)));
    row.appendChild(el('span', 'num', `#${p.number}`));
    row.appendChild(el('span', 'ttl', p.title, p.title));

    const needsResolve = p.needs_you;
    const needsFix = inTrouble(p);

    // A reason chip next to a button just repeats it and steals width from the
    // title, which is the part you actually read.
    if (!needsResolve && !needsFix) {
      const why = [];
      if (p.unresolved_capped) why.push('50+ threads');
      if (p.children && p.children.length) why.push(`${p.children.length} stacked`);
      if (p.is_draft) why.push('draft');
      if (why.length) row.appendChild(el('span', 'link', why[0]));
    }

    // Both buttons are hand-triggered, and no poll result ever presses one: a PR
    // going red is not a reason for anything to start, which is what keeps the
    // guard table a gate you read rather than one that trips behind you.
    /* **What a press can do is the daemon's answer** (`state::Press`), not rules
       copied here. The page used to work it out — the automation record for
       `fixing`, a session's pass for `handling`, `canPress` for whether a press
       could do what it says — and `canPress` had to change in step with `triage`
       whenever the hand-off learned something. It still missed a PR you may not
       push to: both buttons, then a refusal on the press. Which verb is the
       daemon's too: `press.verbs`, most pressing first. */
    const press = p.press;
    const running = press.kind === 'running' ? press : null;
    if (running) {
      const fixing = running.command === 'fix-pr';
      const b = prAction('span', fixing ? 'fix' : 'handle', fixing ? 'Fixing\u2026' : 'Handling\u2026', true);
      b.title = fixing ? 'Go to the run' : 'Go to the session handling the review';
      b.onclick = (ev) => { ev.preventDefault(); ev.stopPropagation(); setSelected(running.session); };
      row.appendChild(b);
    } else if (press.kind === 'open') {
      /* **One button, the first verb.** Two on one row only took the title's
         room; a PR that also needs a fix shows Fix once the review is done. */
      const [verb] = press.verbs;
      if (verb === 'handle-review') row.appendChild(reviewButtons(p));
      else if (verb === 'fix-pr') row.appendChild(actionButton(p, 'fix-pr', 'Fix'));
    } else if (needsResolve || needsFix) {
      /* No button whose only outcome is an error toast, and not silence either: a
         chip where the button would be, carrying the sentence the press would have
         been refused with. On the row itself it was invisible — the title span has
         a tooltip of its own, and it covers most of the row. */
      const c = el('span', 'link', 'blocked');
      c.title = press.why;
      row.appendChild(c);
    }

    /* The row opens the PR; going to its session is the explicit chip, so one does
       not swallow the other. It names the destination rather than the motion,
       because every other chip on this row — `review`, `fix`, `fixing` — is about
       the PR, and this is the only one that moves you somewhere.

       **Not while a run is showing, `fixing` or `handling`.** A running pass is
       exactly "a live session on that branch", so the row drew two chips onto the
       same uuid: the run's, which says what is happening and already goes there,
       and this, which only says that something is. */
    if (p.session && !running) {
      /* Marked when it points at the session you are already in, because pressing
         it then is a no-op and a chip that answers before you press it is better
         than one that answers by doing nothing. `setSelected` is instant and
         local — no request, no snapshot — so there was nothing to see at all. */
      const here = p.session === selected;
      /* The Fix button's shape with a terminal icon in the neutral colour (option A
         of the session/fix review): one family of verbs on the row, and the amber
         stays on the one that needs you. */
      const j = iconLabel('button', 'jump' + (here ? ' here' : ''), 'Session', 'M3 4.5l3.5 3.5L3 11.5', 'M8 12h5');
      j.title = here ? 'You are in this session' : 'Go to the session on this branch';
      j.onclick = (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        // Said out loud as well as shown, for the press that changes nothing: the
        // marked state is easy to miss on a row you were already looking past.
        if (here) {
          toast('already in this session');
          return;
        }
        setSelected(p.session);
      };
      row.appendChild(j);
    }
  return row;
}

/** One checkout's sessions: a single list, and the two ways to add to it.
 *
 *  **This replaces two headed groups, and the reason is a count.** With two
 *  projects open the rail drew two project headers, four group headings and four
 *  "no sessions" lines to carry two sessions — five times as much chrome as
 *  content, and none of it shrank when a group was empty. The headings are gone;
 *  main and worktree sessions share one list, newest first until you drag one.
 *
 *  **Main is marked and a worktree is not**, which is the whole of what the two
 *  headings were saying. A tag on every row would be a column of one repeated
 *  word — nearly every session is a worktree session — so only the exception
 *  carries one, and it means something every time it appears.
 */
/** Fill one checkout's list, keeping every row whose own signature has not moved.
 *
 *  **It fills a box rather than returning one**, and that is the change: it used
 *  to build a fresh `.ws` group per repaint, which threw away every row in it.
 *  `core.reconcile` carries the measurements — a row rebuilt under the pointer
 *  loses its hover highlight for as long as the rebuilds keep coming.
 *
 *  `chrome` is the signature everything that is not a session row takes. Only the
 *  rows are worth naming precisely: they are what a pointer rests on, there are
 *  many of them, and a session's own slice of the snapshot is exactly what one
 *  draws from. */
function fillSessions(/** @type {HTMLElement} */ group, /** @type {import('./core.js').Target} */ c, /** @type {import('../snapshot').Snapshot} */ state, /** @type {import('../snapshot').WorkspaceView | undefined} */ main, /** @type {string} */ chrome, /** @type {boolean} */ titled = false) {
  /* One reader for both the header's verbs and this list — see `checkoutFacts`.
     `main` is still a parameter because the caller has it, and the two must be the
     same workspace. */
  const { mainActive, treeActive, archived } = checkoutFacts(c, state);

  /** @type {any[]} */
  const items = [];

  /* **A head only when nothing above it is one.** With several checkouts open the
     `.co-head` names each block and this would be a second heading saying less;
     with one — which is every install today — there is no header at all, and the
     rail opened on a bare session row. It counts what it holds, the way the two
     panes below the rail do. */
  const shut = folded.has(c.path);
  if (titled) {
    /* **The project's own name, not the word "sessions".** A rail that holds one
       project and calls its list `Sessions` is naming the obvious and leaving out
       the thing worth knowing — which checkout all of this is in. Set like the
       multi-checkout header's name, so opening a second project changes where the
       name sits and not what it looks like. Folds on a double-click, the same
       gesture that folds the header it mirrors. */
    items.push({
      key: 'head',
      sig: chrome,
      build: () => {
        const head = el('div', 'ws-title');
        head.title = repoSummary(c);
        head.appendChild(el('span', 'co-name solo', c.name));
        const live = mainActive.length + treeActive.length;
        head.appendChild(rollCount(el('span', 'ws-count'), live, `live:${c.path}`, 'none'));
        head.ondblclick = () => setFolded(c.path, !shut);
        return head;
      },
    });
    if (shut) {
      reconcile(group, items);
      return;
    }
  }


  /* **The press shows before the daemon answers.** A worktree is a POST, the
     repo's hooks and a `claude` boot; a session in main is a spawn — ten seconds
     and four in which nothing appeared in the rail at all, so the button read as
     dead and pressing again was the reasonable thing to do. The row lands first and
     the real one replaces it, which is what `pendingSelect` was already for.
     **Where the session will land**: at the top, where `inRailOrder` puts a
     session it has never seen, so the row you watch does not jump when it is done. */
  const heir = placeholderHeir(c.path, [...mainActive, ...treeActive]);
  const heirDrawn = [...mainActive, ...treeActive].some((s) => s.id === heir);
  if (creatingIn() === c.path && !heirDrawn) items.push({ key: 'starting', sig: chrome, build: () => startingRow() });

  /* Newest first until you say otherwise, and then your order — see
     `inRailOrder`. **Main's sessions are in the same list and have no place of
     their own**: the `M` on the row says which they are, and a session in main can
     then be grouped with the worktree sessions it started. */
  groupReviews(c.path, [...mainActive, ...treeActive]);
  const rows = inRailOrder(c.path, [...mainActive, ...treeActive]);
  const layout = railLayout(c.path, rows);
  /* **The drop handler closes over this list**, so it belongs in every row's
     signature: a reused row keeps the closures it was built with, and one holding
     last repaint's order would write the wrong order back. */
  const entries = layoutEntries(layout);
  const order = JSON.stringify(entries);
  /** @type {Map<string, string>} which group each drawn member is in */
  const memberOf = new Map();
  for (const it of layout) if ('g' in it) for (const m of it.members) memberOf.set(m.id, it.g.g);
  const nameOf = (/** @type {string} */ id) => {
    const s = rows.find((x) => x.id === id);
    return s ? railName(s, { id: s.workspace }) : 'group';
  };
  const place = (/** @type {{ id: string | null, g: string | null }} */ moved, /** @type {{ id: string | null, g: string | null, zone: DropZone }} */ onto) => {
    const placed = placeRow(entries, moved, onto, nameOf);
    const id = moved.id;
    if (id !== null) {
      const grouped = placed.some((e) => isGroup(e) && e.members.includes(id));
      if (grouped || memberOf.has(id)) setLooseReviews([id], !grouped);
    }
    setSessionOrder(c.path, placed);
    settle(railPlaces, renderRail, id ?? moved.g);
  };

  /** Make a row or a group head draggable, and a place to drop.
   *  @param {HTMLElement} row
   *  @param {{ id: string | null, g: string | null, member: string | null, open: boolean }} me
   *    `g` for a head; `member` is the group a session row is drawn inside. */
  const draggable = (row, me) => {
    row.draggable = true;
    // Whose row this is, so a drag over the rail's empty space can find the
    // nearest row that would take it (see `nearestRow`).
    row.dataset.checkout = c.path;
    row.ondragstart = (ev) => {
      rowDrag = { id: me.id, g: me.g, path: c.path };
      rest = { key: '', since: 0 };
      // Absent only for a synthetic event nothing here dispatches.
      if (!ev.dataTransfer) return;
      ev.dataTransfer.effectAllowed = 'move';
      // Firefox starts no drag at all without a payload, even one nothing reads.
      ev.dataTransfer.setData('text/plain', me.id ?? me.g ?? '');
    };
    row.ondragend = () => { rowDrag = null; markDrop(null); renderRail(); };
    // No `preventDefault` is the refusal: the pointer keeps the no-drop cursor
    // over a row in another checkout, so the gesture says so before it is let go.
    /* One predicate for both handlers. It was written twice — once here and once
       with `moved.id !== s.id` bolted on in `ondrop` — which is two places to edit
       when another refusal arrives, and a drop the two disagree
       about would write another checkout's ids into this one's order. A group
       is refused over a member row, because a group never goes inside a group,
       and over its own head, which would move nothing. */
    const accepts = (/** @type {typeof rowDrag} */ d) => !!d && d.path === c.path
      && !(d.g !== null && (me.member !== null || d.g === me.g));
    const on = () => ({
      key: me.id ?? `g:${me.g}`,
      head: me.g !== null,
      open: me.open,
      sameGroup: rowDrag?.id != null && memberOf.get(rowDrag.id) != null
        && memberOf.get(rowDrag.id) === (me.member ?? me.g),
    });
    row.ondragover = (ev) => {
      if (!accepts(rowDrag)) return;
      ev.preventDefault();
      // The row being dragged gets no mark: dropping it on itself moves nothing.
      markDrop(rowDrag?.id !== null && rowDrag?.id === me.id ? null : row, dropZone(ev, row, on()));
    };
    row.ondrop = (ev) => {
      ev.preventDefault();
      const moved = rowDrag;
      const zone = moved && accepts(moved) ? dropZone(ev, row, on()) : null;
      rowDrag = null;
      markDrop(null);
      if (moved && zone && !(moved.id !== null && moved.id === me.id)) {
        place(moved, { id: me.id, g: me.g, zone });
      } else {
        renderRail();
      }
    };
    return row;
  };

  /* The menu's group verbs depend on the row drawn above, so they are worked out
     from the drawing — a folded group is one row — and handed to `groupMenu`. */
  /** @type {{ id: string | null, g: RailGroup | null, folded: boolean }[]} */
  const drawnRows = [];
  for (const it of layout) {
    if ('g' in it) {
      drawnRows.push({ id: null, g: it.g, folded: !!it.g.folded });
      if (!it.g.folded) for (const m of it.members) drawnRows.push({ id: m.id, g: it.g, folded: false });
    } else {
      drawnRows.push({ id: it.s.id, g: null, folded: false });
    }
  }
  drawnRows.forEach((r, i) => {
    if (r.id === null) return;
    const id = r.id;
    const above = drawnRows[i - 1];
    /** @type {(() => void) | null} */
    let join = null;
    if (above && above.g !== r.g) {
      join = above.id === null && above.g
        ? () => place({ id, g: null }, { id: null, g: above.g?.g ?? null, zone: 'into' })
        : () => place({ id, g: null }, { id: above.id, g: null, zone: 'into' });
    }
    const own = r.g;
    groupActs.set(id, { join, leave: own ? () => place({ id, g: null }, { id: null, g: own.g, zone: 'after' }) : null });
  });

  /* One signature per row, over the session and the workspace it takes its name
     from, with `NOT_DRAWN` taking out the same fields the rail as a whole ignores
     — `changed` and the counts beside it ride every snapshot and no row shows
     them. Everything a row reads from outside itself is named here too.

     **Including the PR, through the three derived values the row actually
     draws.** A row's words and its dot come from `stateLabel`, `stateClass` and
     `dotClass`, and all three read the session's PR out of the snapshot — so a PR
     that merged while the session sat still changed everything on the row and
     nothing in this signature. The row kept saying `#41 open`, in green, against a
     snapshot that knew better. Naming the derived values rather than the PR object
     is deliberate: they are exactly what is on screen, so the guard cannot drift
     from the drawing again. */
  const rowSig = (/** @type {SessionView} */ s, /** @type {any} */ w, /** @type {boolean} */ fromMain) =>
    paintSig([s, w, s.id === selected, startingShown(), fromMain, order, c.path,
      stateLabel(s), stateClass(s), dotClass(s), hasPr(s), overlapMark(state, s.workspace),
      runningOf(state, s), isRecorded(s.id), !!startedBy(state, s)], NOT_DRAWN);
  const listRow = (/** @type {SessionView} */ s, /** @type {string | null} */ member) => {
    // The workspace is only needed for the name it lends the row.
    const w = { id: s.workspace };
    const fromMain = s.workspace === main?.id;
    return {
      key: `s:${s.id}`,
      was: s.id === heir ? 'starting' : undefined,
      sig: rowSig(s, w, fromMain),
      build: () => {
        const row = sessionRow(s, w, fromMain, overlapMark(state, s.workspace), runningOf(state, s), !!startedBy(state, s));
        if (member) row.classList.add('member');
        if (s.id === heir) fadeArrival(row, s.id);
        return draggable(row, { id: s.id, g: null, member, open: false });
      },
    };
  };
  for (const it of layout) {
    if (!('g' in it)) {
      items.push(listRow(it.s, null));
      continue;
    }
    const { g, members } = it;
    /* The head draws the most urgent member when folded, so what that member
       shows is in its signature; open, it draws only its name. */
    const top = g.folded ? mostUrgent(members) : null;
    items.push({
      key: `g:${g.g}`,
      sig: paintSig([g, order, c.path, startingShown(), g.folded && members.some((m) => m.id === selected),
        top && [top.id, stateLabel(top), stateClass(top), dotClass(top), hasPr(top)],
        g.folded && members.some((m) => isRecorded(m.id))], NOT_DRAWN),
      build: () => draggable(groupHead(c.path, g, members), { id: null, g: g.g, member: null, open: !g.folded }),
    });
    const showRows = !g.folded || groupClosing.has(g.g);
    items.push(groupBody(g, showRows ? members.map((m) => listRow(m, g.g)) : []));
  }

  /* **Signed by what it draws, not by `chrome`.** `chrome` moves on every
     redraw, so the row was rebuilt on every snapshot, and a click whose press and
     release land on different nodes is never sent in WebKit: `+ worktree` pressed
     while a snapshot landed did nothing at all. Built every time to read its
     HTML, which is cheap; inserted only when that HTML changed. */
  const add = addRow(c, state);
  // Plus what its menus close over and its HTML does not show: which agents
  // the right-click offers and which of them it marks as the default.
  const addSig = `${add.outerHTML}|${(state.agents || []).join()}|${state.default_agent}`;
  items.push({ key: 'add', sig: addSig, build: () => add });
  /* **The past is in the palette now**, on its Past tab, which the archive button
     opens. One past conversation stays here: the one the centre pane is showing,
     so the rail is never silent about what you are looking at. */
  const pastInView = archived.find((s) => s.id === selected);
  if (pastInView) {
    items.push({ key: `arc:${pastInView.id}`, sig: paintSig([pastInView, true], NOT_DRAWN), build: () => archivedRow(pastInView) });
  }
  // With motion: a session that starts opens its row, one that ends folds it.
  reconcile(group, items, true);
}


/** The magnifier both search fields draw. */
const GLASS = ['M7 2.8a4.2 4.2 0 1 0 0 8.4a4.2 4.2 0 1 0 0-8.4', 'M10.2 10.2 13.5 13.5'];

/** The search field over the rail: a press opens the palette on the checkout you
 *  are in, like `MOD K`. A button drawn like a field; the typing happens in
 *  the palette.
 *
 *  **One, above the scroller, for every open project**: there is one palette, so
 *  there is one way in. The palette's project pill is how another project is
 *  searched. */
function searchField() {
  const field = el('button', 'arcfield');
  field.type = 'button';
  field.title = `Search conversations · ${MOD_LABEL} K`;
  field.append(icon('arcglass', 1.5, ...GLASS),
    el('span', 'arcq', 'search conversations'), keyChips('MOD K'));
  /** @type {HTMLElement} */ (field.lastElementChild).classList.add('arcn');
  field.onclick = () => openSearch();
  return field;
}

/** Ask the daemon what the transcripts say, once the typing stops.
 *
 *  Fire-and-forget, like everything else on this path: the answer lands in
 *  `arcHits` and the rail redraws from it. A failure leaves the names showing,
 *  which is the half that was always going to be there.
 *
 *  @param {import('./core.js').Target} c
 */
function askTranscripts(c) {
  const q = searchQuery(c);
  clearTimeout(arcTimer[c.path]);
  if (q.length < ARC_MIN) {
    delete arcHits[c.path];
    return;
  }
  // `busy` from the keystroke, not from the request: the spinner is the answer to
  // "is something still coming", and the debounce is part of the wait.
  arcHits[c.path] = { q, busy: true, hits: {} };
  arcTimer[c.path] = setTimeout(() => {
    void getOn(c, `/api/archive/search?find=${encodeURIComponent(q)}`)
      .then((/** @type {any} */ r) => {
        // The query moved on while this was in flight. Its answer is about a word
        // that is no longer in the box.
        if (searchQuery(c) !== q) return;
        /** @type {Record<string, { line: string, who: string }>} */
        const hits = {};
        for (const h of r.hits || []) hits[h.id] = { line: h.line, who: h.who ?? '' };
        arcHits[c.path] = { q, busy: false, hits };
      })
      .catch(() => {
        if (searchQuery(c) === q) arcHits[c.path] = { q, busy: false, hits: {} };
      })
      .finally(() => renderRail());
  }, ARC_DEBOUNCE);
}

/* --- the search palette ------------------------------------------------------

   **In the middle of the window, over everything.** It was a sheet over the rail
   at the rail's 320px, where the matched line was cut after five words and every
   wave of transcript hits redrew the list under your cursor. One line per result,
   one height, so nothing reflows; live, past and both as tabs; and the archive
   button opens it on Past with nothing typed, so it is the archive too.

   **A row you can see never moves.** Results keep the order they arrived in
   (`pal.order`), and a hit that arrives later is added at the end, never in
   between, so a wave of transcript hits grows the list below what you read. */
/** @type {{ path: string | null, tab: 'all' | 'live' | 'past', sel: number, order: string[],
 *           q: string, sig: string, el: HTMLElement | null, shownSel: number, glide: boolean }} */
const pal = { path: null, tab: 'all', sel: 0, order: [], q: '', sig: '', el: null, shownSel: -1, glide: false };

/** The query in checkout `c`'s field, as it is matched. */
const searchQuery = (/** @type {import('./core.js').Target} */ c) => (arcQuery[c.path] || '').trim().toLowerCase();

/** One result: a conversation, and the line that matched when it was its words
 *  rather than its name.
 *  @typedef {{ kind: 'live' | 'arc', s: import('../snapshot').SessionView, hit: { line: string, who: string } | null }
 *    | { kind: 'ext', x: import('../snapshot').ExternalView, hit: { line: string, who: string } | null }} Result */

/** What checkout `c`'s query finds: live conversations first, then past ones,
 *  each newest first, by name or by what was said in it.
 *  @param {import('./core.js').Target} c @param {import('../snapshot').Snapshot | null} state
 *  @returns {Result[]} */
function searchResults(c, state) {
  const q = searchQuery(c);
  if (!q || !state) return [];
  const answer = arcHits[c.path];
  // Only the answer to the query in the box: an older one is about another word.
  const hits = answer && answer.q === q ? answer.hits : {};
  const { mainActive, treeActive, archived, external } = checkoutFacts(c, state);
  const named = (/** @type {string} */ text) => text.toLowerCase().includes(q);
  /** @type {Result[]} */
  const out = [];
  for (const s of [...mainActive, ...treeActive].sort(byNewest)) {
    if (named(railName(s, { id: s.workspace })) || hits[s.id]) out.push({ kind: 'live', s, hit: hits[s.id] ?? null });
  }
  for (const s of [...archived].sort(byNewest)) {
    if (named(railName(s, { id: s.workspace })) || hits[s.id]) out.push({ kind: 'arc', s, hit: hits[s.id] ?? null });
  }
  for (const x of external) {
    if (named(x.title || '') || hits[x.id]) out.push({ kind: 'ext', x, hit: hits[x.id] ?? null });
  }
  return out;
}

/** `text` with the first `q` in it marked. */
function marked(/** @type {string} */ text, /** @type {string} */ q, /** @type {string} */ cls) {
  const span = el('span', cls);
  const at = q ? text.toLowerCase().indexOf(q) : -1;
  if (at < 0) {
    span.textContent = text;
    return span;
  }
  span.append(text.slice(0, at), el('mark', 'cpal-mark', text.slice(at, at + q.length)), text.slice(at + q.length));
  return span;
}

/** Go to a result, and give the rail back. */
function openResult(/** @type {import('./core.js').Target} */ c, /** @type {Result | undefined} */ r) {
  if (!r) return;
  if (r.kind === 'ext') void openExternal(c, r.x);
  else if (r.kind === 'live') setSelected(r.s.id);
  else void openArchived(r.s);
}

/** What the palette lists with nothing typed: the live conversations, then the
 *  past ones newest first. That is the archive, browsed rather than searched.
 *  @param {import('./core.js').Target} c @param {import('../snapshot').Snapshot | null} state
 *  @returns {Result[]} */
function browseResults(c, state) {
  if (!state) return [];
  const { mainActive, treeActive, archived, external } = checkoutFacts(c, state);
  return [
    ...[...mainActive, ...treeActive].sort(byNewest).map((s) => /** @type {Result} */ ({ kind: 'live', s, hit: null })),
    ...[...archived].sort(byNewest).map((s) => /** @type {Result} */ ({ kind: 'arc', s, hit: null })),
    ...external.map((x) => /** @type {Result} */ ({ kind: 'ext', x, hit: null })),
  ];
}

/** The palette's tabs, in the order Tab walks them. */
const PAL_TABS = /** @type {const} */ (['all', 'live', 'past']);

/** The name a result's row and the foot show. */
const resultName = (/** @type {Result} */ r) => (r.kind === 'ext' ? (r.x.title || 'untitled') : railName(r.s, { id: r.s.workspace }));

/** A result's identity in `pal.order`, whatever its row draws. */
const resultKey = (/** @type {Result} */ r) => (r.kind === 'ext' ? `ext:${r.x.id}` : `${r.kind}:${r.s.id}`);

/** Whether the open tab shows `r`. */
const onTab = (/** @type {Result} */ r) => pal.tab === 'all' || (pal.tab === 'live' ? r.kind === 'live' : r.kind !== 'live');

/** The palette's checkout, while it is open. */
const palCheckout = () => (pal.path !== null ? CHECKOUTS.find((x) => x.path === pal.path) : undefined);

/** Open the palette on checkout `c`, on `tab`. `q` replaces the query when given:
 *  the archive button opens it empty, the field keeps what you last searched. */
export function openPalette(/** @type {import('./core.js').Target} */ c, /** @type {'all' | 'live' | 'past'} */ tab, /** @type {string | undefined} */ q = undefined) {
  const box = paletteEl();
  if (q !== undefined) arcQuery[c.path] = q;
  pal.path = c.path;
  pal.tab = tab;
  restart();
  box.hidden = false;
  /** @type {HTMLElement} */ (box.previousElementSibling).hidden = false;
  const scope = /** @type {HTMLElement} */ (box.querySelector('.cpal-scope'));
  const several = CHECKOUTS.filter((x) => x.path).length > 1;
  scope.hidden = !several;
  if (several) {
    const badge = checkoutBadge(c);
    badge.setAttribute('aria-hidden', 'true');
    scope.replaceChildren(badge, c.name);
    scope.title = `Searching ${c.name}, press for the next project`;
  }
  const input = /** @type {HTMLInputElement} */ (box.querySelector('.cpal-q'));
  input.value = arcQuery[c.path] || '';
  borrowFocus('palette');
  input.focus();
  input.select();
  // The past half is read by the daemon: ask it to look again for conversations
  // it did not start, the way opening the archive always did.
  if (tab !== 'live') void callOn(liveTarget(c), '/api/external/refresh').catch(() => undefined);
  askTranscripts(c);
  renderPalette();
}

/** Open the palette on the checkout you are in: `MOD K`. */
export function openSearch() {
  openPalette(activeCheckout(), 'all');
}

/** Whether the palette is open, for the key map's Escape. `null`, not falsy: the
 *  page-only target's path is ''. */
export const paletteOpen = () => pal.path !== null;

/** Close the palette and give the keyboard back. The query is kept, so the next
 *  open shows what you last searched. */
export function closePalette() {
  if (pal.path === null) return;
  pal.path = null;
  const box = pal.el;
  if (box) {
    box.hidden = true;
    /** @type {HTMLElement} */ (box.previousElementSibling).hidden = true;
    returnFocus('palette', box);
  }
}

/** Forget what the list was showing: a new query, a new tab or a new open. */
function restart() {
  pal.order = [];
  pal.sel = 0;
  pal.shownSel = -1;
  pal.sig = '';
  const list = pal.el?.querySelector('.cpal-list');
  if (list) list.scrollTop = 0;
}

/** The palette's elements, made once on `document.body`, so no rebuild of the
 *  rail can take them with it. */
function paletteEl() {
  if (pal.el) return pal.el;
  const scrim = el('div', 'cpal-scrim');
  scrim.hidden = true;
  scrim.onclick = () => closePalette();
  const box = el('div', 'cpal');
  box.hidden = true;
  box.setAttribute('role', 'dialog');
  box.setAttribute('aria-label', 'Search conversations');
  const head = box.appendChild(el('div', 'cpal-head'));
  head.appendChild(icon('cpal-glass', 1.5, ...GLASS));
  /* Which project this searches, and a press moves to the next one. Shown only
     with more than one open: the field over the rail opens on the one you are in,
     and this is how you search another without leaving it. */
  const scope = head.appendChild(el('button', 'cpal-scope'));
  scope.type = 'button';
  scope.onclick = () => {
    const open = CHECKOUTS.filter((x) => x.path);
    const at = open.findIndex((x) => x.path === pal.path);
    const next = open[(at + 1) % open.length];
    if (next && next.path !== pal.path) openPalette(next, pal.tab, input.value);
  };
  const input = /** @type {HTMLInputElement} */ (head.appendChild(el('input', 'cpal-q')));
  input.type = 'text';
  input.placeholder = 'search names and what was said';
  input.spellcheck = false;
  input.autocomplete = 'off';
  input.setAttribute('aria-label', 'search conversations');
  const tabs = head.appendChild(el('div', 'cpal-tabs'));
  tabs.setAttribute('role', 'tablist');
  for (const t of PAL_TABS) {
    const b = tabs.appendChild(el('button', 'cpal-tab'));
    b.type = 'button';
    b.dataset.tab = t;
    b.setAttribute('role', 'tab');
    b.onclick = () => { pal.tab = t; restart(); renderPalette(); input.focus(); };
  }
  box.appendChild(el('div', 'cpal-bar'));
  box.appendChild(el('div', 'cpal-status'));
  const list = box.appendChild(el('div', 'cpal-list'));
  list.setAttribute('role', 'listbox');
  box.appendChild(el('div', 'cpal-foot'));
  sizePalette(box);

  input.oninput = () => {
    const c = palCheckout();
    if (!c) return;
    arcQuery[c.path] = input.value;
    restart();
    askTranscripts(c);
    renderPalette();
  };
  input.onkeydown = (ev) => {
    const c = palCheckout();
    if (!c) return;
    if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
      ev.preventDefault();
      // Built here only: every other key reaches `renderPalette`, which builds it.
      const { rows } = paletteRows(c);
      pal.sel = Math.max(0, Math.min(rows.length - 1, pal.sel + (ev.key === 'ArrowDown' ? 1 : -1)));
      pal.glide = true;
      renderPalette();
    } else if (ev.key === 'Enter') {
      ev.preventDefault();
      act(c);
    } else if (ev.key === 'Tab') {
      ev.preventDefault();
      const step = ev.shiftKey ? PAL_TABS.length - 1 : 1;
      pal.tab = PAL_TABS[(PAL_TABS.indexOf(pal.tab) + step) % PAL_TABS.length];
      restart();
      renderPalette();
    } else if (ev.key === 'Escape') {
      ev.preventDefault();
      closePalette();
    }
  };
  document.body.append(scrim, box);
  pal.el = box;
  return box;
}

/** The palette's size: dragged from an edge or a bottom corner, remembered per
 *  browser, and back to the stylesheet's default on a double-click. It is centred,
 *  so a side edge moves both sides and the width grows twice the drag. */
const PAL_SIZE = { key: 'orch.searchPalette', minW: 480, minH: 300 };

function sizePalette(/** @type {HTMLElement} */ box) {
  const root = document.documentElement;
  const apply = (/** @type {{ w: number, h: number } | null} */ size) => {
    if (!size) {
      root.style.removeProperty('--cpal-w');
      root.style.removeProperty('--cpal-h');
      return;
    }
    root.style.setProperty('--cpal-w', `${Math.round(size.w)}px`);
    root.style.setProperty('--cpal-h', `${Math.round(size.h)}px`);
  };
  try {
    const kept = JSON.parse(localStorage.getItem(PAL_SIZE.key) ?? 'null');
    if (kept && Number.isFinite(kept.w) && Number.isFinite(kept.h)) apply(kept);
  } catch { /* nothing kept, or private mode: the default size */ }
  for (const edge of ['e', 'w', 's', 'se', 'sw']) {
    const handle = box.appendChild(el('div', 'cpal-edge'));
    handle.dataset.edge = edge;
    handle.onmousedown = (ev) => {
      if (ev.button !== 0) return;
      ev.preventDefault();
      const r = box.getBoundingClientRect();
      const from = { x: ev.clientX, y: ev.clientY, w: r.width, h: r.height };
      document.body.classList.add('cpal-sizing');
      const move = (/** @type {MouseEvent} */ e) => {
        const dx = e.clientX - from.x;
        const dy = e.clientY - from.y;
        const w = edge.includes('e') ? from.w + 2 * dx : edge.includes('w') ? from.w - 2 * dx : from.w;
        const h = edge.includes('s') ? from.h + dy : from.h;
        apply({ w: Math.max(PAL_SIZE.minW, w), h: Math.max(PAL_SIZE.minH, h) });
      };
      const up = () => {
        window.removeEventListener('mousemove', move);
        document.body.classList.remove('cpal-sizing');
        const now = box.getBoundingClientRect();
        try {
          localStorage.setItem(PAL_SIZE.key, JSON.stringify({ w: now.width, h: now.height }));
        } catch { /* the drag still worked for this run */ }
      };
      window.addEventListener('mousemove', move);
      window.addEventListener('mouseup', up, { once: true });
    };
    handle.ondblclick = () => {
      apply(null);
      try {
        localStorage.removeItem(PAL_SIZE.key);
      } catch { /* nothing to forget */ }
    };
  }
}

/** The rows the palette shows, in the order they arrived.
 *
 *  Keys already in `pal.order` keep their place; a key the answer no longer has
 *  goes; a new one is added at the end.
 *  @param {import('./core.js').Target} c */
function paletteRows(c) {
  const state = snapshotOf(c.path);
  const q = searchQuery(c);
  const all = q ? searchResults(c, state) : browseResults(c, state);
  /** @type {Map<string, Result>} */
  const present = new Map(all.map((r) => [resultKey(r), r]));
  pal.order = pal.order.filter((k) => present.has(k));
  const ordered = new Set(pal.order);
  for (const k of present.keys()) if (!ordered.has(k)) pal.order.push(k);
  const shown = /** @type {Result[]} */ (pal.order.map((k) => present.get(k)).filter((r) => !!r));
  return {
    q,
    rows: shown.filter(onTab),
    counts: {
      all: shown.length,
      live: shown.filter((r) => r.kind === 'live').length,
      past: shown.filter((r) => r.kind !== 'live').length,
    },
  };
}

/** Enter on the selection: go to it or resume it. */
function act(/** @type {import('./core.js').Target} */ c) {
  const { rows } = paletteRows(c);
  const r = rows[pal.sel];
  if (!r) return;
  closePalette();
  openResult(c, r);
}

/** The line a row shows: the hit, cut so the match is in view; or, for a name
 *  match, where it ran.
 *  @param {Result} r @param {string} q */
function rowLine(r, q) {
  const span = el('span', 'cpal-ln');
  if (r.hit && q) {
    const line = r.hit.line;
    const at = line.toLowerCase().indexOf(q);
    // A match deep in a long line is cut to, so it is never past the ellipsis.
    const from = at > 24 ? at - 20 : 0;
    span.appendChild(marked((from ? '\u2026' : '') + line.slice(from), q, ''));
    return span;
  }
  const where = r.kind === 'ext' ? (r.x.workspace === 'main' ? 'outside' : `outside · ${r.x.workspace}`)
    : sessionBranch(r.s) || r.s.workspace;
  span.appendChild(el('span', 'cpal-where', where));
  return span;
}

/** What Enter does with `r`, said in the footer before you press it. */
const verb = (/** @type {Result} */ r) => (r.kind === 'live' ? 'go to' : r.kind === 'ext' ? 'open' : 'resume');

/** Draw the palette from the snapshot, the answer and its own state. Signed, so a
 *  snapshot that changes nothing it shows does not touch the list. */
export function renderPalette() {
  const c = palCheckout();
  if (!c) {
    if (pal.path !== null) closePalette();
    return;
  }
  const box = paletteEl();
  const { q, rows, counts } = paletteRows(c);
  const answer = arcHits[c.path];
  const busy = q.length >= ARC_MIN && !!answer && answer.q === q && answer.busy;
  if (pal.sel > rows.length - 1) pal.sel = Math.max(0, rows.length - 1);
  const sig = paintSig([q, pal.tab, pal.sel, busy, counts, rows.map((r) => (r.kind === 'ext'
    ? [r.x.id, r.x.title, r.hit]
    : [r.s.id, railName(r.s, { id: r.s.workspace }), r.kind === 'live' ? [stateLabel(r.s), sessionDot(r.s)] : r.s.created_ms, r.hit]))]);
  if (sig === pal.sig) return;
  pal.sig = sig;

  // The tabs keep their nodes, so a count changing never moves them.
  const tabs = /** @type {HTMLElement} */ (box.querySelector('.cpal-tabs'));
  const wasOn = tabs.querySelector('.cpal-tab.on');
  const was = wasOn?.getBoundingClientRect();
  for (const b of box.querySelectorAll('.cpal-tab')) {
    const t = /** @type {'all' | 'live' | 'past'} */ (/** @type {HTMLElement} */ (b).dataset.tab);
    b.textContent = `${t} ${counts[t]}`;
    b.classList.toggle('on', pal.tab === t);
    b.setAttribute('aria-selected', String(pal.tab === t));
  }
  const on = /** @type {HTMLElement | null} */ (tabs.querySelector('.cpal-tab.on'));
  if (wasOn && on !== wasOn) slideMark(tabs, was, on);
  box.querySelector('.cpal-bar')?.classList.toggle('busy', busy);
  const status = /** @type {HTMLElement} */ (box.querySelector('.cpal-status'));
  // Only while searching: browsing, the list says what it is by itself.
  status.replaceChildren(...(q ? [
    el('span', '', busy ? 'searching transcripts' : q.length < ARC_MIN ? 'names only, type one more letter for what was said' : 'transcripts searched'),
    el('span', '', `${counts.all} found`),
  ] : []));

  const list = /** @type {HTMLElement} */ (box.querySelector('.cpal-list'));
  const kept = list.scrollTop;
  // Only under the arrow keys: a new list has no cursor that moved.
  const cursorWas = pal.glide ? markAt(list, '.cpal-row.sel') : null;
  pal.glide = false;
  const next = document.createDocumentFragment();
  let section = '';
  rows.forEach((r, i) => {
    // Headings only while browsing: a search is one list, a browse is two kinds.
    const sec = !q && pal.tab === 'all' ? (r.kind === 'live' ? 'Live' : 'Past') : '';
    if (sec && sec !== section) {
      next.appendChild(el('div', 'cpal-sect', sec));
      section = sec;
    }
    const row = el('div', 'cpal-row' + (i === pal.sel ? ' sel' : ''));
    row.setAttribute('role', 'option');
    row.setAttribute('aria-selected', String(i === pal.sel));
    const name = resultName(r);
    const when = r.kind === 'live' ? stateLabel(r.s)
      : `${ageLabel(r.kind === 'ext' ? r.x.last_used_ms : r.s.created_ms)} ago`;
    row.append(el('span', r.kind === 'live' ? sessionDot(r.s) : 'dot archived'), marked(name, q, 'cpal-nm'),
      rowLine(r, q), el('span', 'cpal-when', when));
    row.title = name;
    row.onclick = () => { pal.sel = i; act(c); };
    if (r.kind === 'arc') row.oncontextmenu = (ev) => openMenu(ev, archivedMenu(r.s));
    next.appendChild(row);
  });
  if (!rows.length) {
    next.appendChild(el('div', 'cpal-empty', busy ? 'searching transcripts\u2026'
      : q ? 'nobody said that' : 'no conversations yet'));
  }
  list.replaceChildren(next);
  list.scrollTop = kept;
  // Only a moved selection scrolls; a new wave of results never does.
  if (pal.sel !== pal.shownSel) {
    list.querySelector('.sel')?.scrollIntoView({ block: 'nearest' });
    pal.shownSel = pal.sel;
  }
  slideMark(list, cursorWas, /** @type {HTMLElement | null} */ (list.querySelector('.cpal-row.sel')), 90);

  const r = rows[pal.sel];
  const what = r ? `${verb(r)} ${resultName(r)}` : '';
  const foot = /** @type {HTMLElement} */ (box.querySelector('.cpal-foot'));
  foot.replaceChildren(el('span', '', '\u2191\u2193 move'), el('span', '', 'tab live \u00b7 past'), el('span', 'cpal-sp'));
  if (what) {
    const doing = foot.appendChild(el('span', '', '\u21b5 '));
    doing.appendChild(el('b', '', what));
  }
  foot.appendChild(el('span', '', 'esc'));
}

/** The session that last took the placeholder's place, and when.
 *  @type {{ id: string, at: number } | null} */
let arrival = null;
const ARRIVAL_MS = 150;

/** Fade in the words of a row that takes the placeholder's place.
 *
 *  A row this new is rebuilt a few times while it fades (it gets selected, its
 *  state moves), so each build picks the fade up where the last one was rather
 *  than starting it over or cutting it short. */
function fadeArrival(/** @type {HTMLElement} */ row, /** @type {string} */ id) {
  if (arrival?.id !== id) arrival = { id, at: performance.now() };
  const since = performance.now() - arrival.at;
  if (since >= ARRIVAL_MS) return;
  row.classList.add('arriving');
  row.style.setProperty('--arrive-ms', `${ARRIVAL_MS}ms`);
  row.style.setProperty('--arrive-at', `${-Math.round(since)}ms`);
}

/** A session that has been asked for and does not exist yet.
 *
 *  It wears the selected row's own fill while the centre pane is showing the
 *  create, because the two have to agree about what the board is about.
 *
 *  **It is a button now.** It used not to be, on the reasoning that there is no id
 *  to select and a row that looked pressable and was not would be worse than
 *  silence. That held while the overlay was unconditional; once picking a session
 *  takes the overlay down, this row is the only way back to a create that is still
 *  running — and the output it is now showing is worth coming back to. What it
 *  selects is not a session, it is *the create*, which is why it goes through
 *  `watchStarting` rather than `setSelected`.
 */
function startingRow() {
  const row = el('button', 'sess starting');
  row.type = 'button';
  const watched = startingShown();
  if (watched) row.setAttribute('aria-current', 'true');
  row.onclick = () => watchStarting(true);
  /* **Both lines, or the row is a different height from every other one.** A
     session row is a name over its state, and a placeholder with only the first
     of those sat shorter than the rows around it and read as clipped. So it takes
     the same shape: the name it does not have yet, and what is happening to it.
     The stylesheet adds the dots after a pending name. */
  const top = el('div', 'sess-row');
  top.appendChild(el('span', 'conn-dot'));
  top.appendChild(el('span', 'sess-name pending', 'creating'));
  row.appendChild(top);
  const sub = el('div', 'sess-sub');
  sub.appendChild(el('span', 'sess-state', creating() ?? 'starting'));
  row.appendChild(sub);
  /* The row's own bottom spacer, which every real row ends on. Without it this one
     measured 49px against their 60 and read as clipped — the height of a row is
     `.sess-row` plus `.sess-sub` plus this, and a placeholder that skipped it was
     not the same object. */
  row.appendChild(el('div', 'sess-pad'));
  return row;
}

/** The two ways to start a session and the archive, a row each under the list.
 *
 *  **Under the list, not on the header, and that was tried the other way.** The
 *  verbs spent a commit on `checkoutHead`, which costs no row and puts them beside
 *  the name they act on — and then three labels did not fit: the width check
 *  failed by 52px at `COLS.rail.min`, and the fixes for that were clipping a word
 *  or trading `archived` for an icon. Here they have the room, and the row reads as
 *  one sentence about the list above it: what you can add on the left, what it is
 *  holding back on the right.
 *
 *  **Both verbs say what they make, and a worktree session is a session too** —
 *  which is why the second of these is `+ main` and not `+ session`. `+ worktree`
 *  leads because it is nearly every session there is; main is the exception, and
 *  often refused.
 *
 *  @param {import('./core.js').Target} c
 *  @param {import('../snapshot').Snapshot} state
 */
function addRow(c, state) {
  const row = el('div', 'ws-add');
  const { main, archived, external } = checkoutFacts(c, state);

  /* Dead while one is being cut, and it says which one in the tooltip. Two things
     make one press look like none: the POST is a worktree, the repo's hooks and a
     `claude` boot, and the row that lands after it says `…creating` for as long as
     it takes Claude Code to name the tree. Both are covered — the claim in `core`
     for the first, `pending` for the second — because the second window is the
     longer one and a `+` that came back to life halfway is the same invitation to
     press again.

     Live ones only. A placeholder session that died before `SessionStart` keeps
     the placeholder workspace for good, and counting that would leave the button
     dead until a restart. */
  const cutting = creating()
    || (state.sessions.some((/** @type {import('../snapshot').SessionView} */ s) => pending(s) && !isArchived(s)) ? 'creating a worktree' : null);
  const tree = addButton('Worktree', 'MOD N');
  tree.disabled = !!cutting;
  /* Naming a worktree is not a control: it is shift-click and `Shift N`, and it
     stays in this tooltip because that is the only place it is ever discovered. */
  tree.title = cutting || `New worktree session · ${MOD_LABEL} N (shift-click to name it)`;
  tree.onclick = (/** @type {MouseEvent} */ ev) => void newWorktree(ev.shiftKey, liveTarget(c));
  /* **A plain press is the default agent, and the menu is where you pick.**
     Only when this checkout has more than one: with one agent there is nothing to
     choose, and a menu holding one item is a click that asks a question with one
     answer. Unless settings name a default, the pick is remembered by the daemon,
     so the next plain press and the keyboard chords follow it. */
  agentMenu(tree, state, cutting ? null : (a) => void newWorktree(false, liveTarget(c), a));
  row.appendChild(tree);

  /* Main is exclusive: one active session at a time, and no queue. While it is
     occupied the button is disabled and says who holds it — unless
     `allow_several_in_main` is set, which is a config-file decision the daemon
     reports in the snapshot, and then a second one is a thing you do on purpose.

     **Who holds it is the daemon's answer, `held_by`, not the recorded claim.**
     The claim can name a session that has gone and none of several live ones, so
     reading it here enabled a button the daemon then refused. `held_by` can also
     name a session auto-resume has not brought back yet, which is not alive, so
     the row is looked up among every session rather than the live ones. */
  const heldBy = main?.held_by ?? null;
  const occupant = heldBy
    ? state.sessions.find((/** @type {import('../snapshot').SessionView} */ s) => s.id === heldBy) ?? { title: null, id: heldBy }
    : null;
  const several = !!state.several_in_main;
  /* No chips on this one: both chords on one line left no room for the archive,
     and this chord is the rarer of the two. The tooltip still says it. */
  const inMain = addButton('Main', null);
  // Occupied, or already making something: the second reason is the one that used
  // to be invisible, and pressing through it is how you get two of them.
  inMain.disabled = !main || (!!occupant && !several) || !!creating();
  /* The chord belongs in the tooltip of the button that does the same thing:
     finding the button once is how you stop needing it. `MOD_LABEL` rather than a
     literal — the modifier is ⌘ on macOS and Ctrl everywhere else. */
  inMain.title = creating()
    ? creating() ?? ''
    : occupant
      ? `main is held by ${occupant.title || occupant.id.slice(0, 8)}${several ? ' · another is allowed' : ''}`
      : `New session in the main checkout · ${MOD_LABEL} Shift N`;
  // `void` is how this file says fire-and-forget out loud; the row lands on the
  // next snapshot either way.
  inMain.onclick = () => { if (main) void newSession(main.id, liveTarget(c)); };
  agentMenu(inMain, state, inMain.disabled || !main ? null : (a) => void newSession(main.id, liveTarget(c), a));
  row.appendChild(inMain);

  /* Hard right, so the row says one thing about the list above it rather than two:
     what you can add, and what it is holding back. Absent when there is no archive,
     which is the one case where the row has nothing to say on that side. */
  const fold = archivedToggle(c, archived, external);
  if (fold) row.appendChild(fold);

  return row;
}

/** One of the add row's two buttons: a drawn plus, what it makes, and its chord
 *  as key chips when it has one. A narrow rail drops the chips before the words. */
function addButton(/** @type {string} */ label, /** @type {string | null} */ chord) {
  const b = el('button', 'addbtn');
  b.append(icon('addic', 1.6, 'M8 3.5v9M3.5 8h9'), el('span', 'addlbl', label));
  if (chord) b.append(keyChips(chord));
  return b;
}

/** A menu row for starting on `a`, marking the one a plain press starts. */
/** The right-click on an add button: one item per agent, the default marked,
 *  each greyed when `start` is null. Only with more than one agent installed. */
function agentMenu(/** @type {HTMLButtonElement} */ btn, /** @type {import('../snapshot').Snapshot} */ state, /** @type {((a: import('../repo').Agent) => void) | null} */ start) {
  if (state.agents.length < 2) return;
  if (!btn.disabled) btn.title += ' · right-click to pick the agent';
  btn.oncontextmenu = (ev) => openMenu(ev, state.agents.map((a) => /** @type {import('./core.js').MenuItem} */ ([
    `new ${AGENT_LABEL[a]} session${a === state.default_agent ? ' · default' : ''}`,
    null,
    start && (() => start(a)),
  ])));
}

/** The checkout's target as it is now. `setCheckouts` replaces every target on
 *  each snapshot, and one captured by a node the rail kept holds a base and a
 *  token a daemon restart makes worthless. */
const liveTarget = (/** @type {import('./core.js').Target} */ c) => CHECKOUTS.find((x) => x.path === c.path) ?? c;

/** The four things both the header and the list read off one snapshot.
 *
 *  One reader, because they used to be two: the add row counted the archive and
 *  the box below it drew the rows, and two filters over one list are two things
 *  that can disagree about what is in it.
 *
 *  @param {import('./core.js').Target} c
 *  @param {import('../snapshot').Snapshot} state
 */
function checkoutFacts(c, state) {
  const main = mainWorkspace(state);
  const mainSessions = main ? sessionsOf(main.id, state) : [];
  /* Anything that is not main's belongs to a worktree — by session, not by
     workspace. A worktree Claude Code has not named yet has no workspace record at
     all, only a session pointing at the placeholder. */
  const treeSessions = state.sessions.filter((/** @type {import('../snapshot').SessionView} */ s) => s.workspace !== main?.id);
  return {
    main,
    mainSessions,
    treeSessions,
    mainActive: mainSessions.filter((/** @type {import('../snapshot').SessionView} */ s) => !isArchived(s)),
    treeActive: treeSessions.filter((/** @type {import('../snapshot').SessionView} */ s) => !isArchived(s)),
    archived: [...mainSessions, ...treeSessions].filter(isConversation),
    /* Conversations orchd never started, which the daemon finds by reading Claude
       Code's own transcript directory for each of this checkout's workspaces. In
       the same fold as the archive because "the conversation I had in this
       checkout" is one question, and which program started it is not part of it. */
    external: state.external || [],
  };
}

/** The archive's own control, which rides the header.
 *
 *  `null` when nothing is archived: a count of zero is not news, and the header is
 *  better off with the space.
 *
 *  **No count on it.** The number said nothing you act on, and the box it opens
 *  says it better — as `3 of 24`, against the query it is answering. What it cost
 *  was the widest label on a header that has to hold three of them.
 */
function archivedToggle(/** @type {import('./core.js').Target} */ c, /** @type {import('../snapshot').SessionView[]} */ sessions, /** @type {import('../snapshot').ExternalView[]} */ external) {
  /* Both counted, because both are behind this caret. A checkout whose only past
     conversations were started from a terminal has an archive worth opening, and
     counting the daemon's alone would leave it with no caret at all. */
  const total = sessions.length + external.length;
  if (!total) return null;
  const btn = el('button', 'arctoggle');
  btn.type = 'button';
  btn.title = `${total} past conversation${total === 1 ? '' : 's'} in this checkout · search them`;
  /* **An archive box**, beside Worktree and Main as icon buttons, and the box
     says what is behind it.
     The word stays `archived`: `stateLabel` in `core.js` prints it on past
     conversations, so a control called anything else would be the one place in the
     app using a second word for one state. */
  // Its own span so a narrow rail can drop the word and keep the box (`.arclbl`).
  btn.setAttribute('aria-label', 'Archived');
  btn.append(icon('addic', 1.5, 'M2.5 4.5h11v2h-11z', 'M3.5 6.5v6h9v-6', 'M6.5 9h3'), el('span', 'arclbl', 'Archived'));
  /* **It opens the search palette on Past, with nothing typed**: the archive is
     the palette browsing instead of searching. It folded a box of rows open in
     the rail, which pushed the projects under it down a screen. */
  btn.onclick = (/** @type {MouseEvent} */ ev) => {
    // The header it rides is the drag handle and folds on a double-click.
    ev.stopPropagation();
    openPalette(c, 'past', '');
  };
  return btn;
}

/** A past conversation: which worktree it was in, and how long ago.
 *
 *  No state word — `archived` is the state, and the section it sits in already
 *  says it. Clicking rebuilds what it needs and resumes it. */
function archivedRow(/** @type {import('../snapshot').SessionView} */ s) {
  const btn = el('button', 'sess arc');
  btn.setAttribute('aria-current', String(s.id === selected));
  // So a rename can find this row's name span again after any re-render.
  btn.dataset.id = s.id;

  const row = el('div', 'sess-row');
  row.appendChild(el('span', 'dot archived'));
  const arcName = railName(s, { id: s.workspace });
  row.appendChild(el('span', 'sess-name', arcName, arcName));
  const forked = forkBadge(s);
  if (forked) row.appendChild(forked);
  /* The PR this conversation was about, kept by the daemon after the PR merged —
     the number is how you find "the session that did #41" weeks later. */
  if (s.pr != null) row.appendChild(el('span', 'sess-pr', `#${s.pr}`, `PR #${s.pr}`));
  row.appendChild(clock('sess-id', s.created_ms, ' ago', '', s));
  btn.appendChild(row);

  if (!s.resumable) {
    // The transcript is readable, the conversation cannot be continued (§2).
    btn.appendChild(el('div', 'sess-sub', 'transcript only'));
  } else if (!snapshotFor(s.id).workspaces.some((w) => w.id === s.workspace)) {
    /* Its worktree is gone, which the snapshot says by omission: only teardown
       drops a workspace record, and the retention timer is what usually calls it.
       Worth a line, because "archived" alone would leave you to discover on the
       next resume that the directory is not there — and the point of the setting
       is that the row still works, so the row should say so. Main is never
       missing, so this can only read on a worktree. */
    btn.appendChild(el('div', 'sess-sub', 'tree removed · rebuilds on resume'));
  }
  btn.onclick = () => openArchived(s);
  btn.oncontextmenu = (ev) => openMenu(ev, archivedMenu(s));
  return btn;
}

/** A past conversation's right-click: on its rail row and on its palette row.
 *  @returns {import('./core.js').MenuItem[]} */
function archivedMenu(/** @type {import('../snapshot').SessionView} */ s) {
  return [
    // Worth more here than on a live row: the archive is the list you scan weeks
    // later, and two conversations Claude Code named the same thing are what you
    // are scanning past.
    ['rename', null, () => renameSession(s)],
    // Not gated on `resumable` the way opening it is: a fork cuts its own
    // worktree, so a conversation whose branch is gone can still be branched off.
    ['fork', null, s.can_fork && s.has_transcript && agentHere(s) ? () => forkSession(s) : null],
    ['copy', null, [
      copyRow('name', s.agent_name),
      copyRow('branch', sessionBranch(s)),
    ]],
    ['delete', 'bad', () => deleteSession(s)],
  ];
}

/** Whether this checkout can run the agent holding the conversation.
 *
 *  A resume, a fork and a restart all continue a conversation in its own agent,
 *  so each is greyed or refused here on the list the daemon refuses on
 *  (`Inner::installed`) — before a click that would open a pane and die. */
function agentHere(/** @type {import('../snapshot').SessionView} */ s) {
  return snapshotFor(s.id).agents.includes(s.agent);
}

/* Sessions a resume is on its way for. Kept until the snapshot shows them live,
   not until the request answers: in between, the pane would flash back to
   "sleeping" and a second press would start a second resume of one conversation. */
/** @type {Set<string>} */
const waking = new Set();

/** Whether a resume is on its way for this session; the pane says "Waking…". */
export const isWaking = (/** @type {string} */ id) => waking.has(id);

/** A press on a session row: select it, and wake it if it is asleep.
 *
 *  **A press, not a selection, wakes it.** Arrowing through the rail selects each
 *  row it passes, and waking every one of those would undo the sleep. A stopped
 *  row (killed from outside) is not woken here: its pane says why, and the usual
 *  why is memory, so the resume is left to its button. */
function pick(/** @type {import('../snapshot').SessionView} */ s) {
  // Before the selection, so the pane it draws already says "Waking…".
  if (s.asleep && isStopped(s)) void wake(s);
  setSelected(s.id);
}

/** Resume a sleeping or stopped session, once however often it is pressed. */
async function wake(/** @type {import('../snapshot').SessionView} */ s) {
  if (waking.has(s.id)) return;
  waking.add(s.id);
  // A refused resume leaves it stopped, so the mark goes and a press can try again;
  // a taken one keeps it until the rail sees the session live.
  if (!await openArchived(s)) waking.delete(s.id);
}

/** Continue a past conversation, rebuilding its worktree first if it is gone.
 *  Answers whether the daemon took the resume; a refusal has been toasted. */
async function openArchived(/** @type {import('../snapshot').SessionView} */ s) {
  if (!s.resumable) {
    toast('transcript only: the branch is gone and the commit is unreachable', true);
    return false;
  }
  if (!agentHere(s)) {
    toast(`${AGENT_LABEL[s.agent]} is not on this checkout's PATH`, true);
    return false;
  }
  /* A resumed session keeps its id, because `claude --resume <id>` continues that
     same conversation. So the dead terminal is still in `terms` under the key the
     new pty wants, and `openTerm` would hand back the corpse — you resume and stare
     at the old scrollback with a closed socket.

     **Closed before the request, not after it.** The snapshot that shows the
     session live can arrive before the answer does, and the pane opens a terminal
     the moment it sees that; a close after the answer then took away the fresh
     one, and the pane went black until you switched away and back. The corpse has
     no socket to lose, and the pane shows its card until the session is up. */
  Term.close(checkoutOf(s.id) ?? activeCheckout(), `session:${s.id}`);
  try {
    const r = await callFor(s.id, `/api/session/${s.id}/resume`);
    setPendingSelect(r.session);
    // The branch moved since the conversation happened, so the files it talks
    // about are not the files on disk. Worth saying, not worth refusing over.
    if (r.warning) toast(r.warning, true);
    return true;
  } catch (e) {
    toast(reason(e), true);
    return false;
  }
}

/** Take an outside conversation over: the daemon relaunches it under its own id.
 *
 *  Addressed to the checkout the row was drawn from rather than to
 *  `activeCheckout`, for the reason `callFor` gives: the rail draws every
 *  checkout, so "the one you are in" is the wrong target for anything on it.
 */
async function openExternal(/** @type {import('./core.js').Target} */ c, /** @type {import('../snapshot').ExternalView} */ x) {
  /* **A destructive ask, which is the only kind there is** — `confirmBox` carries
     that rule. Taking a conversation over appends to its transcript, the daemon
     cannot see a `claude` running in a terminal at all, and turns lost to two
     agents writing one file are not got back. The daemon refuses an unforced adopt
     of a live-looking one; this asks first so that refusal arrives as a question
     rather than as a toast you can do nothing about. */
  if (x.may_be_live && !await confirmBox(
    'This conversation was written to moments ago. If it is still open in a terminal, '
    + 'both agents will be appending to one transcript, and that is how turns go missing.',
    { ok: 'Take it over' },
  )) return;
  try {
    const r = await callOn(c, `/api/external/${x.id}/resume`, { force: x.may_be_live });
    /* The conversation keeps its id, so a terminal left over from an earlier life
       of this id — adopted, then deleted from the rail, then found again — is still
       in `terms` under the key the new pty wants, and `openTerm` would hand back
       the corpse. `openArchived` closes it for the same reason. */
    Term.close(c, `session:${r.session}`);
    setPendingSelect(r.session);
    // The tree has been checked out for something else since this conversation
    // last spoke. Worth saying, not worth refusing over.
    if (r.warning) toast(r.warning, true);
  } catch (e) {
    toast(reason(e), true);
  }
}

/** Two lines: dot + name, then state and duration. No dirty-file count — that
 *  lives in the right column, one click away (§9). */

/** What the row calls itself.
 *
 *  In order of how much it tells you: the PR a pass is working on, the
 *  name Claude Code gave the conversation, then the workspace it sits in. The
 *  workspace is last because it is the coarsest — a worktree holds one session at a
 *  time, so its name says where, not which conversation.
 *
 *  The placeholder workspace id is the daemon's own bookkeeping, so a worktree
 *  still being cut says what is happening instead. */
function railName(/** @type {import('../snapshot').SessionView} */ s, /** @type {{ id: string | null } | undefined} */ w) {
  if (pending(s)) return 'creating worktree';
  // A pass's workspace is `pr-10006`, which repeats the number it is about to
  // print and says nothing else. The PR's own title is already in the snapshot,
  // put there for the pane at the bottom of this rail.
  // A name you typed wins over the PR's title, and keeps the number in front: the
  // row below says only which pass it is, so the number is what says which PR.
  // It used to be ignored here, so a rename saved and the row never changed.
  // A review's PR is somebody else's, so it is not in `prs` and has no title to
  // borrow: the word says what the row is doing with the number.
  if (s.pass) {
    const pr = (snapshotFor(s.id).prs || []).find((p) => p.number === s.pass?.pr);
    const called = s.name || pr?.title;
    const label = s.pass.command === 'review' ? `Review #${s.pass.pr}` : `#${s.pass.pr}`;
    return called ? `${label} ${called}` : label;
  }
  return s.title || w?.id || '';
}

/** Marks a conversation that was cut from another one.
 *
 *  A fork keeps its parent's title, so two rows read identically and the only
 *  thing telling them apart is an eight-character id. This says which is the
 *  copy, and the title says what it is a copy of.
 *
 *  A drawn fork rather than the word: the word was a chip as wide as a short name,
 *  on a line where the name is what you scan. */
function forkBadge(/** @type {import('../snapshot').SessionView} */ s) {
  if (!s.forked_from) return null;
  const mark = icon('sess-fork', 1.4, 'M2.5 3a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0',
    'M10.5 3a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0', 'M6.5 13a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0',
    'M4 4.5v1a2 2 0 0 0 2 2h4a2 2 0 0 0 2-2v-1', 'M8 7.5v4');
  return mark;
}

/** The rule whose run started this session, or `null`. A rule keeps its last runs
 *  only, so a session can outlive the answer. */
function startedBy(/** @type {import('../snapshot').Snapshot} */ state, /** @type {SessionView} */ s) {
  const { runs, rules } = state.automations;
  const run = runs.find((r) => r.session === s.id);
  return rules.rules.find((r) => r.id === run?.rule) ?? null;
}

/** The top bar's automations button, as a mark: an automation started this session. */
const ruleMark = () => icon('sess-auto', 1.4, 'M9 1.8 3.4 9h4L6.8 14.2 12.6 7h-4z');

/** The stack mark: sheets, one per level, so the mark says where the branch sits
 *  in its stack: one for the base, two for the branch on it, three for anything
 *  higher. It was an up arrow, and git tools print "\u21912" for commits to push,
 *  so it read as "ahead". */
const LAYERS = [
  ['M8 4.5 14 7.5 8 10.5 2 7.5Z'],
  ['M8 2.5 14 5.5 8 8.5 2 5.5Z', 'M2 9 8 12 14 9'],
  ['M8 1.5 14 4.5 8 7.5 2 4.5Z', 'M2 8 8 11 14 8', 'M2 11.5 8 14.5 14 11.5'],
];

/** Whether a row gets the overlap mark: nothing, or which files another
 *  workspace in the same checkout also changed, and whether git cannot merge them.
 *  What the card shows is read again when it opens (`fillOverlapCard`); this is
 *  what the row draws, and so what its paint signature names.
 *
 *  Read from the row's own checkout's snapshot, not `snap`: the rail draws every
 *  open checkout, and the active one's workspaces are not this row's.
 *
 *  @param {import('../snapshot').Snapshot} state @param {string} workspace
 *  @returns {{ conflict: boolean, level: number } | null} */
function overlapMark(state, workspace) {
  const w = state.workspaces.find((x) => x.id === workspace);
  const list = w?.overlaps ?? [];
  const level = w?.stack_level ?? 0;
  // A conflict with upstream wears the same mark: it is the same question, asked
  // of the branch every PR lands on.
  const conflict = list.length > 0 || (w?.upstream_conflicts.length ?? 0) > 0;
  return conflict || level ? { conflict, level } : null;
}

/** What a row has running, by name, each once: two shells are one `shell`, since
 *  the row says *that* it runs and the drawer says how many.
 *
 *  Two sources. The workspace's drawer, read from the row's own checkout's
 *  snapshot like `overlapMark`, which every session in that workspace shares. Then
 *  the commands this session's agent left running in the background, which are its
 *  own, named by their program with the agent's description as the tooltip.
 *
 *  @param {import('../snapshot').Snapshot} state @param {import('../snapshot').SessionView} s
 *  @returns {{ name: string, title: string }[]} */
function runningOf(state, s) {
  const w = state.workspaces.find((x) => x.id === s.workspace);
  /** @type {Map<string, string>} */
  const seen = new Map();
  // A shell only while a command runs in it: open at its prompt, it does nothing.
  for (const p of (w?.processes ?? []).filter((x) => (x.kind.kind === 'shell' ? x.busy : isRunning(x)))) {
    const name = p.kind.kind === 'shell' ? 'shell' : p.name;
    if (!seen.has(name)) seen.set(name, `${name} is running in the drawer`);
  }
  for (const t of s.background) {
    if (!seen.has(t.program)) seen.set(t.program, t.description || `${t.program} is running in the background`);
  }
  return [...seen].map(([name, title]) => ({ name, title }));
}

/** One turn of the process arc, in ms; the CSS animation says the same. */
const ARC_TURN_MS = 12000;

/** A running process on the state line: a slow grey arc, its name in the row's card.
 *
 *  **The arc keeps its angle across a rebuild.** A row is rebuilt whenever what it
 *  draws changes, and a CSS animation restarts with the node, so every rebuild
 *  would snap the arc back to twelve o'clock. A negative delay taken from the wall
 *  clock puts it where it would have been had it never stopped. */
function processArc() {
  const mark = el('span', 'sess-proc');
  const arc = mark.appendChild(icon('sess-arc', 2.3, 'M8 2a6 6 0 1 1 0 12a6 6 0 1 1 0-12', 'M8 2a6 6 0 0 1 6 6'));
  arc.style.animationDelay = `-${Date.now() % ARC_TURN_MS}ms`;
  return mark;
}

const isRecorded = (/** @type {string} */ id) => Voice.recording()?.session === id;

/** The mark on the session being recorded, the mic the top bar draws. Beside the state word and never in
 *  its place: an agent can ask you something while you record. */
function recordMark() {
  const m = icon('sess-rec', 1.6, 'M8 1.75a2.25 2.25 0 0 1 2.25 2.25v3.5a2.25 2.25 0 0 1-4.5 0V4A2.25 2.25 0 0 1 8 1.75z', 'M3.5 7.5a4.5 4.5 0 0 0 9 0M8 12v2.25');
  m.setAttribute('role', 'img');
  m.setAttribute('aria-label', 'Recording');
  return m;
}

function sessionRow(/** @type {import('../snapshot').SessionView} */ s, /** @type {{ id: string | null } | undefined} */ w, /** @type {boolean} */ fromMain = false, /** @type {{ conflict: boolean, level: number } | null} */ overlap = null, /** @type {{ name: string, title: string }[]} */ running = [], byRule = false) {
  const btn = el('button', 'sess');
  /* **Current means "what the centre pane is showing", not "what is selected".**
     While you are watching a create, the pane is showing the create — the selection
     is still whatever session you came from, and marking that row as well would put
     two rows in one state. `startingShown` is false the moment you pick a session,
     so this reads as normal again immediately. */
  btn.setAttribute('aria-current', String(s.id === selected && !startingShown()));
  // So a rename can find this row's name span again after any re-render.
  btn.dataset.id = s.id;

  const row = el('div', 'sess-row');
  /* **The ring is a second class, not a colour.** `hasPr` is "does this session
     have a PR", which is true whatever the session is doing; `dotClass` is what it
     is doing. Stacking them is what lets you scan the rail for PRs at all — the
     ring used to be drawn only while the session was parked, so it disappeared the
     moment the agent started working. */
  row.appendChild(el('span', sessionDot(s)));
  const liveName = railName(s, w);
  row.appendChild(el('span', 'sess-name' + (pending(s) ? ' pending' : ''), liveName));
  const forked = forkBadge(s);
  if (forked) row.appendChild(forked).dataset.fact = s.id;
  if (byRule) row.appendChild(ruleMark()).dataset.fact = s.id;
  /* **Another session changed the same files.** On the row rather than the dot,
     which is already two facts (`docs/traps/ui.md`). Only a file git
     cannot merge gets one: the same file merging cleanly is nothing to act on.

     **Every mark opens one card, the row's** (`fillRowCard`), so none of them
     carries a `title`: a native tooltip on top of the card would be a second
     answer arriving a second later. `data-fact` is what the hover looks for. */
  /* **A stack is not a conflict**, so it wears its own mark: layers, for
     "built on another branch". Grey like the conflict mark: neither is a state. A row that
     is both gets both, the stack first: which branch it is built on can matter
     more than a conflict with a third one. */
  if (overlap?.level) {
    row.appendChild(icon('sess-overlap stack', 1.6, ...LAYERS[Math.min(overlap.level, 3) - 1])).dataset.fact = s.id;
  }
  if (overlap?.conflict) {
    row.appendChild(el('span', 'sess-overlap conflict', '\u21c4')).dataset.fact = s.id;
  }
  /* **Only the exception is marked.** This row is in the main checkout, which is
     the unusual one — nearly every session is a worktree session, so a tag on
     every row would be a column of one repeated word and would spend width the
     name needs. One letter, for the width; the card says what it stands for. */
  if (fromMain) row.appendChild(el('span', 'sess-main', 'M')).dataset.fact = s.id;
  /* **The creation age is in the card now, not on the row (#37).** Two clocks
     sat at opposite ends of one row — this one and the waiting duration below —
     three characters apart, and only one of them is a number you act on. This one
     also took the width the name was being clipped for, which is the wrong way
     round: the name is what you scan. The card says how long it waits, too, and
     neither is a `title` any more: the state word opens the card on every row. */
  btn.appendChild(row);

  /* **The state word is always last**, so it sits at the same right edge on every
     row and the eye can run down one column of them. What comes before it is marks
     with their words in tooltips. The pass (`fix-pr`, `handle-review`) is not on
     the row: the name already says which PR. */
  const sub = el('div', 'sess-sub');
  /* What runs for this row, so a dev server you forgot, or a release the agent left
     running, shows without opening the session. Grey and never red: a failing
     process opens the drawer by itself, and the row only says that something runs. */
  for (let i = 0; i < running.length; i++) sub.appendChild(processArc());
  /* The waiting duration is in the tooltip; the start clock stays on the row. The
     daemon cuts the worktree and runs the repo's create and link hooks before the
     agent says anything, which is ten seconds of nothing, and a number that moves
     is the difference between slow and hung. */
  if (s.state.state === 'starting') {
    sub.appendChild(clock('', s.created_ms, '', '', s));
  }
  /* **The whole right side opens the row's card**, not the word: a word's own box
     is a line of text in a taller row, and a hover just above or beside it did
     nothing. `.sess-sub` stretches to the row's height for this. */
  sub.dataset.fact = s.id;
  if (isRecorded(s.id)) sub.appendChild(recordMark());
  const word = sub.appendChild(el('span', 'sess-state ' + stateClass(s), stateLabel(s)));
  // A session that opened several PRs names the worst and counts the rest; the
  // pane header draws them all.
  if (wordsPr(s) && s.prs.length > 1) word.appendChild(el('span', 'sess-more', ` +${s.prs.length - 1}`));
  btn.appendChild(sub);

  // An agent editing outside its worktree is a prompt problem worth seeing,
  // not noise to swallow (§11).
  if (s.boundary_violations.length) {
    const warn = btn.appendChild(el('span', 'sess-warn',
      `${s.boundary_violations.length} blocked edit(s) outside the worktree`));
    warn.title = warn.textContent ?? '';
  }
  /* **Said on the row, because the restart is deferred.** A session queued
     mid-turn respawns the moment its turn ends, and without this the pane you are
     watching clears and reattaches for no reason you can see. A line of its own,
     like the blocked edits, so it never takes width from the name. */
  if (s.restart_queued) {
    const q = btn.appendChild(el('span', 'sess-note', 'restarts when idle'));
    q.title = `Respawns on the installed ${AGENT_LABEL[s.agent]} once this turn ends — cancel it from the menu`;
  }

  btn.appendChild(el('div', 'sess-pad'));
  /* Picked on pointerdown, not on click.
   *
   * A `click` is only dispatched when the press and the release land on the
   * *same* element, and this row is rebuilt whenever a snapshot arrives — which
   * is what selecting a session causes. Move between sessions at a normal pace
   * and about one pick in fifteen simply never happens: the render fell inside
   * the few tens of milliseconds the click was being made in, the row the mouse
   * went down on was gone by the time it came up, and nothing fired. No error,
   * no toast, just a row that did not take.
   *
   * Pointerdown cannot be caught out that way — it fires on the row that is
   * under the pointer at the time, before any of this can be replaced.
   *
   * The click handler stays because a keyboard activates a `<button>` without a
   * pointer ever going down. `picked` is module-level rather than per node, so
   * it survives the row being rebuilt between the two events; without that the
   * pair would select twice and the second one would re-announce the selection,
   * stealing focus back into a terminal you had just left. */
  btn.onpointerdown = (ev) => {
    if (ev.button !== 0) return;      // the secondary button opens the menu
    picked = s.id;
    pick(s);
  };
  btn.onclick = () => {
    if (picked === s.id) { picked = null; return; }
    pick(s);
  };
  /* Which way the branch moves, as one item with three answers. Asked of the
     snapshot's own main row rather than of `w`, which is a `{ id }` stub on a
     worktree row — `w.is_main` is `undefined` there, and relying on that being
     falsy would make this right by accident.

       on main                        → move out of main, into a tree of its own
       on a worktree, main is free    → move to main
       on a worktree, main holds work → swap with main

     Never two of them. A session is in main or it is not, so the other could only
     ever be dead, and a greyed "move out of main" on a worktree row reads as the
     app thinking that row is in main — the opposite of what the rail says two
     lines above it. */
  const state = snapshotFor(s.id);
  const mainWs = mainWorkspace(state);
  const inMain = s.workspace === mainWs?.id;
  const moveLabel = inMain
    ? 'move out of main'
    : mainHoldsWork(mainWs, state) ? 'swap with main' : 'move to main';
  // A worktree Claude Code has not named yet has no path to swap. The session
  // carries which checkout it is in, so a row in a checkout you are not looking
  // at still acts on its own daemon.
  const moveDo = !s.can_move ? null : inMain
    ? () => moveOutOfMain(s)
    : pending(s) ? null : () => swapWithMain(s.workspace, s);
  // The header's ✕ only ever closes the selected session, so closing any other
  // one meant switching to it first.
  btn.oncontextmenu = (ev) => openMenu(ev, [
    ['rename', null, () => renameSession(s)],
    // Only a worktree row has these; `fillSessions` works them out per build.
    ...groupMenu(s),
    // Nothing to branch off until the conversation has had a turn.
    ['fork', null, s.can_fork && s.has_transcript && agentHere(s) ? () => forkSession(s) : null],
    // The agent's own picker, reached rather than rebuilt — Claude Code's, the one
    // agent that has one the daemon can open. Greyed in the states
    // where the daemon refuses it — mid-turn an escape interrupts the turn, and at
    // a question or a permission prompt it answers instead of rewinding.
    ['rewind', null, isRewindable(s) ? () => rewindSession(s) : null],
    /* On the installed Claude Code, without quitting the app. One item that
       reads as what it will do: queued, it takes the restart back. Greyed on a
       closed row, where the thing you want is a resume. */
    s.restart_queued
      ? ['cancel the restart', null, () => restartSession(s, true)]
      : ['restart', null, s.alive && agentHere(s) ? () => restartSession(s, false) : null],
    // Greyed where the daemon refuses (`sleep::now`): only a session idle at
    // its prompt goes, so a turn or a question is never cut off from here.
    ['sleep', null, isSleepable(s) ? () => sleepSession(s) : null],
    ['copy', null, [
      copyRow('name', s.agent_name),
      copyRow('branch', sessionBranch(s)),
    ]],
    // The worktree, not the session: the row is the only place a worktree is
    // visible, so its workspace-level action lives here too.
    [moveLabel, null, moveDo],
    // A sleeping or stopped row closes too: into the archive, no longer owed a resume.
    ['close', 'bad', s.alive || isStopped(s) ? () => closeSession(s.id) : null],
    ['delete', 'bad', () => deleteSession(s)],
  ]);
  return btn;
}

/** A PR number as a person writes one: `123`, `#123`, or the PR's URL. The same
 *  three `orch pr` reads (`pr_number` in orch.rs). */
export function prNumber(/** @type {string} */ raw) {
  const text = raw.trim();
  const tail = text.includes('/pull/') ? (text.split('/pull/')[1] ?? '').split(/[/?#]/)[0] ?? '' : text;
  const n = Number(tail.replace(/^#/, ''));
  return Number.isInteger(n) && n > 0 ? n : null;
}

/** Add, take off or clear a session's PRs (`Inner::edit_session_prs`): the
 *  center pane header's chips, and `orch pr` from the agent. */
export async function editPrs(/** @type {import('../snapshot').SessionView} */ s,
  /** @type {{ add?: number[], remove?: number[], clear?: boolean }} */ edit) {
  try {
    await callFor(s.id, `/api/session/${s.id}/prs`, edit);
    toast(edit.clear ? 'pull requests unlinked'
      : edit.add ? `linked #${edit.add.join(', #')}` : `unlinked #${(edit.remove ?? []).join(', #')}`);
  } catch (e) {
    toast(reason(e), true);
  }
}

/* `copy name` copies the name the agent itself knows the session by, and not the
   row's label, which a rename in the rail can change without the agent hearing of
   it. For Claude Code it is what `SendMessage` takes, so pasting it into another
   session is how two agents find each other; the uuid stopped being an address
   once sessions were messaged by name. */

/** What the session's directory has checked out (#31).
 *
 *  **The workspace's branch, not the session's**, and they answer different
 *  questions: `SessionView.branch` is what the conversation is *about*, and this is
 *  what `git` in that directory would say now.
 *
 *  For a live session the two agree — `AppState::reconcile` re-stamps the session's
 *  field from its tree on every sweep, because an agent that checks out another
 *  branch really has changed what it is working on. It stops doing that once the
 *  session is archived, deliberately: the swap needs the difference between "this
 *  conversation was about that branch" and "that branch happens to be here now" to
 *  know which conversation travels. So an old row's field can name a branch its
 *  directory has not held for weeks, and what you paste into a terminal has to be
 *  the directory's.
 *
 *  `null` when the tree is gone, which is an archived session whose worktree was
 *  torn down: there is no directory to be on a branch.
 */
function sessionBranch(/** @type {import('../snapshot').SessionView} */ s) {
  return snapshotFor(s.id).workspaces.find((w) => w.id === s.workspace)?.branch || null;
}

/** Sessions whose prompt would take a double-escape as "rewind".
 *
 *  The picker opens at the prompt and nowhere else, so this is narrower than
 *  "waiting": mid-turn the escape interrupts the turn, and the two waiting states
 *  that expect an answer would take it as one — cancelling a question, declining a
 *  permission prompt. The daemon refuses the same three, so this only decides
 *  whether the item is offered, never whether it is safe. */
const isRewindable = (/** @type {import('../snapshot').SessionView} */ s) =>
  s.can_rewind
  && s.alive
  && s.state.state === 'your_turn'
  && s.state.reason !== 'asked_a_question'
  && s.state.reason !== 'needs_permission'
  // Nothing to rewind to: the picker would open with nothing in it.
  && s.has_transcript;

/** Open Claude Code's rewind picker in this session's terminal.
 *
 *  Selects first, because the picker draws in the pane and pressing this on a row
 *  you cannot see would put a modal somewhere out of sight. */
/** Respawn a session on the agent installed now, or take that back.
 *
 *  The daemon queues rather than restarts: a session mid-turn goes when its turn
 *  ends, so the toast says which of the two happened rather than "restarted". */
async function restartSession(/** @type {import('../snapshot').SessionView} */ s, /** @type {boolean} */ cancel) {
  // The session you restart is the one you want to watch come back, like rewind
  // below; a menu opened on another row left you looking at the old one.
  if (!cancel) setSelected(s.id);
  try {
    const r = await callFor(s.id, `/api/session/${s.id}/restart`, cancel ? { cancel: true } : {});
    if (cancel) toast('restart cancelled');
    else toast(r.now ? `restarting on the installed ${AGENT_LABEL[s.agent]}` : 'restarts when this turn ends');
  } catch (e) {
    toast(reason(e), true);
  }
}

/** At its prompt with a conversation to come back to, the half of the daemon's
 *  `sleepable` the snapshot carries. Background work it cannot see, so the
 *  route still refuses that one and the toast says why. */
const isSleepable = (/** @type {import('../snapshot').SessionView} */ s) =>
  s.alive && !s.asleep && !s.pass && !s.restart_queued && s.has_transcript
  && s.state.state === 'your_turn'
  && s.state.reason !== 'asked_a_question' && s.state.reason !== 'needs_permission';

async function sleepSession(/** @type {import('../snapshot').SessionView} */ s) {
  try {
    await callFor(s.id, `/api/session/${s.id}/sleep`);
    toast('asleep, a press on the row wakes it');
  } catch (e) {
    toast(reason(e), true);
  }
}

async function rewindSession(/** @type {import('../snapshot').SessionView} */ s) {
  setSelected(s.id);
  try {
    await callFor(s.id, `/api/session/${s.id}/rewind`);
    toast('opened the rewind picker — pick a point in the pane');
  } catch (e) {
    toast(reason(e), true);
  }
}

/** Whether main is holding work of its own, or just sitting on the base branch.
 *
 *  What the swap is *called* turns on this: with a branch of its own on each side
 *  the two trade places, and with only base in main your branch goes there and
 *  base comes back — which is a move, and saying "swap" for it describes an
 *  exchange nobody asked for. A *session* in main counts as work too: swapping
 *  then displaces that conversation into this worktree, which is an exchange
 *  however empty main's branch is.
 *
 *  The base branch comes off `upstream_ref` (`upstream/develop` → `develop`),
 *  which is the same split the daemon makes. `origin/HEAD` cannot be split that
 *  way — the daemon resolves it against the remote and the SPA cannot — so an
 *  unresolvable base answers "yes, it holds something", keeping the wording that
 *  is right either way.
 *
 *  Read off the whole branch *set*, not `branches[0]`: that set is built from a
 *  `HashSet`, so its order says nothing, and "the only thing main has is base" is
 *  a question about the set rather than about its first element. */
function mainHoldsWork(/** @type {import('../snapshot').WorkspaceView | undefined} */ main, state = snap) {
  /* A conversation in main is work, whatever branch main is on. Without this the
     item read the git side only: main sitting on its base with somebody working in
     it answered "nothing of its own", so the menu offered `move to main` and the
     confirm promised "main has nothing of its own checked out" — while a swap
     would have carried that person's conversation out into this worktree. Reported
     from a Mac: `move to main` on a row while a session was in main.

     The same rule the daemon uses for "is anyone in main" since it learned to
     allow more than one: any live session whose workspace is main, rather than the
     recorded claim, which can name none of them. */
  const busy = state.sessions.some(
    (x) => x.workspace === main?.id && x.alive && !isArchived(x));
  if (busy) return true;
  const leaf = (state.upstream_ref || '').split('/').pop();
  if (!leaf || leaf === 'HEAD') return true;
  // What main has checked out *now*. This used to ask `branches`, which accumulates
  // every branch a tree has ever held and is never pruned — so one visit from any
  // other branch made main look occupied for the rest of the daemon's life, and the
  // row went on offering a swap with a main sitting on its base.
  // Unknown before the first reconcile, and unknown is the cautious answer: a swap
  // refuses when there is nothing to exchange, a move would move onto a branch
  // somebody else holds.
  const on = main?.branch;
  return !on || on !== leaf;
}

/** Say which files stayed behind, because `stash create` cannot carry untracked ones.
 *
 *  Both moves leave them, and both used to say so in their own copy of this — the
 *  cap of four, the wording and the decision to draw it as an error toast written
 *  twice, eighty lines apart. The swap's copy was the only one for a while: the move
 *  said it in a confirm box, and when the box went the fact went with it.
 *
 *  @param {string} where the workspace they stayed in
 *  @param {string[] | undefined} left
 */
function untrackedToast(where, left) {
  if (!left || !left.length) return;
  toast(
    `left in ${where} (untracked, so not carried): ${left.slice(0, 4).join(', ')}`
    + (left.length > 4 ? ` and ${left.length - 4} more` : ''),
    true,
  );
}

/** Move a session out of main, into a worktree of its own.
 *
 *  The swap's missing direction: a swap needs a second branch to exchange, and
 *  this has none — you started something in main, it turned into real work, and
 *  main should be free again. The branch gets a tree named after it, uncommitted
 *  changes travel with it, main goes back to base, and the conversation follows
 *  keeping its id and its place in the rail.
 *
 *  **It used to ask, and no longer does.** Every file under main changes, which is
 *  loud rather than destructive: the branch is still the branch, the uncommitted
 *  changes travel with it, the conversation keeps its id, and moving it back is the
 *  menu item above. A box is for work that cannot be got back, and nothing here
 *  cannot. The untracked files that stay in main are named in a toast — they were
 *  computed and only logged until the box went, and the box was the only place the
 *  product ever said it. */
async function moveOutOfMain(/** @type {import('../snapshot').SessionView} */ s) {
  try {
    const r = await callFor(s.id, `/api/session/${s.id}/out-of-main`);
    // A relocated session keeps its id, so the dead terminal is still in `terms`
    // under the key the new pty wants — the same reason the swap and resume close it.
    // Every live session in main went, not only this one, and each left a dead one.
    for (const moved of r.moved_out ?? []) {
      if (moved.session) Term.close(checkoutOf(s.id) ?? activeCheckout(), `session:${moved.session}`);
    }
    if (r.session && r.session.session) setPendingSelect(r.session.session);
    toast(r.created
      ? `cut ${r.branch} in ${r.workspace}; main is still on ${r.main}`
      : `${r.branch} is in ${r.workspace}; main is on ${r.main}`);
    // What did not travel, named — see `untrackedToast`.
    untrackedToast('main', r.untracked_left);
    // The branch moved even if the conversation could not follow, so these are
    // second lines rather than errors over the top of a success.
    if (r.wip_error) toast(`the branch moved, but ${r.wip_error}`, true);
    if (r.session && r.session.error) toast(`the branch moved, but ${r.session.error}`, true);
    else if (r.session && r.session.degraded) {
      toast('the conversation would not resume there, so it was forked instead', true);
    }
  } catch (e) {
    toast(reason(e), true);
  }
}

/** Put this worktree's branch in main, and main's here.
 *
 *  Main is where the managed processes and the dev stack live, so work that needs
 *  them has to be *in* main. Both directories stay put — only what each has
 *  checked out is exchanged — and the conversations follow their branches in both
 *  directions, keeping their ids.
 *
 *  It does not ask — a swap is undone by swapping back. What protects it is the
 *  daemon: the swap lock here, and the refusals (mid-turn agent, dirty tree,
 *  stopped rebase) there. The body says why, and `confirmBox` carries the rule. */
/* A swap takes seconds — two checkouts change every file, and the conversations
   that follow the branches are killed and resumed — and until it lands the rail
   still shows the world as it was. That silence is what gets it pressed twice, and
   the second press is not a no-op: it swaps straight back. The daemon refuses a
   concurrent one outright; this says so without the round trip, and says the first
   is running rather than leaving you to guess. */
let swapInFlight = false;

/** @param {string} wsId
 *  @param {any} s the session whose row this was pressed from, which says which
 *                 checkout the workspace is in */
async function swapWithMain(wsId, s) {
  if (swapInFlight) return toast('a swap is already running — watch the rail', true);
  const state = snapshotFor(s.id);
  const holds = mainHoldsWork(mainWorkspace(state), state);
  /* **No confirm, for the reason `moveOutOfMain` gives.** A swap is reversible by
     swapping back: both branches keep their uncommitted work, both conversations
     keep their ids, and the toast below says where everything ended up. The thing
     that actually protects this is the daemon's `swapping` lock and its refusals —
     a second press while one is running is turned away here, and a mid-rebase tree
     or a mid-turn session is turned away there. */
  swapInFlight = true;
  /* Which of the two this is, said while it runs rather than asked before it. The
     menu item already reads `swap with main` or `move to main`; the toast has to
     agree with the one you pressed, or the only feedback a reversible move gives
     you is about a different verb. */
  toast(holds
    ? `swapping ${wsId} with main${inCheckout(s)}\u2026`
    : `moving ${wsId}'s branch to main${inCheckout(s)}\u2026`);
  try {
    // The row pressed is the session that goes into main, not whichever is newest.
    const r = await callFor(s.id, `/api/workspace/${encodeURIComponent(wsId)}/swap-main`, { session: s.id });
    // A relocated session keeps its id, so the dead terminal is still in `terms`
    // under the key the new pty wants and `openTerm` would hand back the corpse —
    // the same reason resume closes it. Both directions, since both were respawned,
    // and every session in each: main sends all of its live ones out.
    for (const dir of [...r.moved_in, ...r.moved_out]) {
      if (dir.session) Term.close(checkoutOf(s.id) ?? activeCheckout(), `session:${dir.session}`);
    }
    // Land in main, where the branch now is — the whole point of pressing this.
    if (r.select) setPendingSelect(r.select);
    toast(`main is on ${r.main}; ${wsId} is on ${r.worktree}${inCheckout(s)}`);
    // A session that could not follow undoes the whole swap and lands in the catch
    // below, so what is left to say about a move that worked is a fork: the id
    // changed, so there is a new row rather than the one you were looking at.
    for (const [dir, where] of [
      ...r.moved_in.map((/** @type {any} */ d) => [d, 'into main']),
      ...r.moved_out.map((/** @type {any} */ d) => [d, `into ${wsId}`]),
    ]) {
      if (dir.degraded) toast(`the conversation ${where} would not resume, so it was forked instead`, true);
    }
    // The other partial success: the branches exchanged but the banked work would
    // not re-apply. A second line for the same reason the relocation errors are —
    // the swap happened, and the message says where the work still is.
    if (r.wip_error) toast(`the branches swapped, but ${r.wip_error}`, true);
    // What did not travel, named — see `untrackedToast`.
    untrackedToast(wsId, r.untracked_left)
  } catch (e) {
    toast(reason(e), true);
  } finally {
    swapInFlight = false;
  }
}

/** Branch off a conversation: same context, new worktree, original untouched.
 *
 *  The new session appears under worktrees rather than next to its parent, which
 *  is the point — the two are no longer editing the same files.
 *
 *  No `closeTerm` unlike resume, which keeps the old id and would otherwise hand
 *  back the dead terminal. A fork has an id of its own and nothing to collide
 *  with. */
async function forkSession(/** @type {import('../snapshot').SessionView} */ s) {
  try {
    const r = await callFor(s.id, `/api/session/${s.id}/fork`);
    setPendingSelect(r.session);
    toast('forked');
    // The branch moved on since the conversation, same as resume: worth saying,
    // not worth refusing over.
    if (r.warning) toast(r.warning, true);
  } catch (e) {
    toast(reason(e), true);
  }
}

/** Name a session yourself, editing the rail row in place.
 *
 *  The input holds the name you gave it and shows the ai-title as a placeholder,
 *  so you can see what the row falls back to while you retype — the one thing the
 *  old `prompt()` box could not do. `Enter` commits, `Esc` cancels, and leaving
 *  the box commits too. Blank hands the row back to the ai-title.
 *
 *  The row is a `<button>`, so every event the input handles is stopped from
 *  bubbling: a click must not select the session, and a keystroke must not reach
 *  the app's keyboard map. */
function renameSession(/** @type {import('../snapshot').SessionView} */ s) {
  const rail = $('rail');
  const span = rail.querySelector(`[data-id="${s.id}"] .sess-name`);
  // The menu action can outlive the row it was opened on; if a re-render dropped
  // it, there is nothing to edit in place.
  if (!span) return;

  editingName = s.id;
  const input = document.createElement('input');
  input.className = 'sess-rename';
  /* **The row is `draggable` now, and a draggable ancestor eats a text selection.**
     Dragging across the word you are fixing starts the row drag instead of
     selecting: the input blurs, and blur commits — so a half-corrected name was
     saved and the rail reordered underneath it. `draggable=false` on the input
     is not enough in WebKit, which still drags the row, so the row stops being
     draggable until the rename ends. */
  input.draggable = false;
  const row = /** @type {HTMLElement | null} */ (span.closest('[draggable="true"]'));
  if (row) row.draggable = false;
  input.value = s.name || '';
  input.placeholder = s.title || '';
  span.replaceWith(input);
  input.focus();
  input.select();

  let done = false;
  const finish = async (/** @type {boolean} */ commit) => {
    if (done) return;             // blur fires alongside Enter; settle once.
    done = true;
    const given = input.value.trim();
    editingName = null;           // let the rail rebuild again before the await.
    /* The name goes back here, not only through the rebuild below. A rename that
       changed nothing — Escape, or Enter on the same name — changes no signature,
       so neither the rail nor the row redrew, and the input stayed with `done`
       set: Enter and Escape did nothing from then on. */
    input.replaceWith(span);
    if (row) row.draggable = true;
    if (commit && given !== (s.name || '')) {
      try {
        await callFor(s.id, `/api/session/${s.id}/rename`, { name: given });
      } catch (e) {
        toast(reason(e), true);
      }
    }
    renderRail();                 // put the row back, whichever way it ended.
  };

  input.onkeydown = (e) => {
    if (e.key === 'Enter') { e.preventDefault(); void finish(true); }
    else if (e.key === 'Escape') { e.preventDefault(); void finish(false); }
    e.stopPropagation();
  };
  input.onblur = () => finish(true);
  input.onclick = (e) => e.stopPropagation();
  input.onpointerdown = (e) => e.stopPropagation();
}

/** Forget a session: the row, the record, and the daemon's own copy of the
 *  transcript.
 *
 *  Confirmed, unlike closing, because closing is reversible in the way that
 *  matters — the conversation is still there to resume — and this is not. The
 *  wording says what survives, so "delete" does not have to be read as deleting
 *  the conversation itself. */
async function deleteSession(/** @type {import('../snapshot').SessionView} */ s) {
  const name = railName(s, { id: s.workspace });
  const ending = s.alive ? 'It is still running, so this ends it first. ' : '';
  if (!await confirmBox(`Delete "${name}"${inCheckout(s)}?\n\n${ending}The row and orchd's copy of the `
    + `transcript go for good. ${AGENT_LABEL[s.agent]}'s own transcript is left where it is.`,
  { ok: 'Delete' })) return;
  callFor(s.id, `/api/session/${s.id}/delete`)
    .then(() => toast('deleted'))
    .catch((e) => toast(e.message, true));
}

/** End a session: kills the pty, keeps the row and its scrollback (§2). */
function closeSession(/** @type {string} */ id) {
  // Claude takes several seconds to shut down and the row only turns `exited`
  // once the daemon sees it go, so without this the click reads as a no-op.
  callFor(id, `/api/session/${id}/kill`)
    .then(() => toast('closing session'))
    .catch((e) => toast(e.message, true));
}

/** Sessions a nudge would reach: parked at a prompt, and not mid-question.
 *
 *  Wider than `isWaiting`, on purpose. A session that has only just resumed is
 *  `ready`, which `wants_attention` excludes because an idle agent is not
 *  something to shout about — but it is exactly the one you want to send on. */
const isNudgeable = (/** @type {import('../snapshot').SessionView} */ s) =>
  // `ready` alone: resumed mid-conversation and not prompted since. A finished
  // turn is not paused mid-work, it is done, and telling it to continue would
  // invent the next thing for you.
  s.alive && s.state.state === 'your_turn' && s.state.reason === 'ready'
  // A session with no conversation behind it has nothing to continue, and would
  // read the word as its opening instruction. The daemon skips those too, so the
  // count here is what pressing the button actually does.
  && s.has_transcript
  // And the restart has to have taken something from it: the rest of a turn, or
  // the background shell a finished turn was waiting on. `ready` alone cannot
  // tell that from a conversation that was simply done, since they come back at
  // the same empty prompt.
  && (s.interrupted || s.shell_lost);

/** The ids the strip was closed on: ✕ holds until a session outside them is cut
 *  off. A set that only shrank is the same restart being worked through, as each
 *  session leaves it the moment Continue gets it going, and comparing the whole
 *  set brought the card back for every one of them. */
let nudgeDismissed = /** @type {Set<string>} */ (new Set());

/** Per checkout path, the ids the restart left owing a Continue; see `renderNudge`. */
const restartCut = new Map();

/** The pending `hidden` of a card that is folding away. */
let nudgeHiding = 0;

/** Fold the restart card in or out. It keeps its content while it leaves, so it
 *  is `inert` for that long: a second press on Continue would type it twice. */
function foldNudge(/** @type {boolean} */ open) {
  const bar = $('railnudge');
  const box = /** @type {HTMLElement} */ (bar.closest('.nudgebox'));
  if (open === !box.classList.contains('shut')) return;
  clearTimeout(nudgeHiding);
  bar.inert = !open;
  if (open) {
    bar.hidden = false;
    void box.offsetHeight; // the card lands shut first, so the opening has a start
  } else if (stillMotion()) {
    bar.hidden = true;
  } else {
    nudgeHiding = window.setTimeout(() => { bar.hidden = true; }, FOLD_MS + 40);
  }
  box.classList.toggle('shut', !open);
}

/** The strip above the sessions after a restart: how many it cut off mid-turn or
 *  took a background shell from, and one press to send them all on.
 *
 *  **It used to be a menu item, and a menu nobody could open.** It lived in the
 *  checkout header's right-click menu, and a single-checkout install draws no
 *  checkout header, so on a single-checkout install, which is every install
 *  today, the action could not be reached. A restart is exactly when you want it, and it is rare enough that a
 *  strip which is only there for that minute costs the rail nothing the rest of
 *  the time. Across every checkout, since the restart was the app's, not one
 *  project's. */
function renderNudge() {
  const bar = $('railnudge');
  /* **Once every session is back, not while they are coming back.** Auto-resume
     brings them back one at a time, and a card drawn on the first snapshot
     counted two, then four, then six, under your cursor. Any checkout still
     resuming, or with a session still starting, holds it. */
  const settling = CHECKOUTS.some((c) => {
    const s = snapshotOf(c.path);
    // A daemon that resumes is a restart, so its set is taken again once it settles.
    if (!s || s.resuming) restartCut.delete(c.path);
    return !s || s.resuming || s.sessions.some((x) => x.state.state === 'starting');
  });
  if (settling) {
    foldNudge(false);
    delete bar.dataset.ids;
    return;
  }
  /* **The restart's sessions, taken once per checkout when it first settles.** A
     sleep quits a cut-off turn too, and a wake brings it back at `ready` with
     `interrupted` still set, so counting live drew this card for every wake. The
     set only shrinks: a session that left it is not put back by the next wake. */
  const by = CHECKOUTS
    .map((c) => {
      const now = (snapshotOf(c.path)?.sessions ?? []).filter(isNudgeable).map((s) => s.id);
      const cut = restartCut.get(c.path) ?? new Set(now);
      for (const id of cut) if (!now.includes(id)) cut.delete(id);
      restartCut.set(c.path, cut);
      return { c, ids: [...cut] };
    })
    .filter((x) => x.ids.length);
  const ids = by.flatMap((x) => x.ids).sort().join(',');
  const want = by.some((x) => x.ids.some((id) => !nudgeDismissed.has(id)));
  if (!want) {
    foldNudge(false);
    delete bar.dataset.ids;
    return;
  }
  if (bar.dataset.ids === ids) return;
  bar.dataset.ids = ids;
  const n = ids.split(',').length;
  /* **A card that says what happened and why, with two answers.** It was one amber
     line, `2 cut off by the restart · Continue · ✕`, and the why lived in a
     tooltip nobody hovered: that the sessions were mid-turn is the whole reason
     Continue is safe to press. */
  const mark = icon('railnudge-ic', 1.5, 'M13.5 8a5.5 5.5 0 1 1-1.6-3.9', 'M13.5 2.5v3h-3');
  const say = el('span', 'railnudge-say', `${n} session${n === 1 ? '' : 's'} stopped by the restart`);
  const stopped = by.flatMap((x) => (snapshotOf(x.c.path)?.sessions ?? []).filter((s) => x.ids.includes(s.id)));
  const were = [
    stopped.some((s) => s.interrupted) && 'mid-turn',
    stopped.some((s) => !s.interrupted) && 'waiting on background work',
  ].filter(Boolean).join(' or ');
  const why = el('span', 'railnudge-why', `They were ${were}.`);
  const acts = el('span', 'railnudge-acts');
  const go = iconLabel('button', 'railnudge-go', 'Continue', 'M5 3.5l7 4.5-7 4.5z');
  go.title = 'Types "continue" into each of them, and names a monitor, agent, wake-up or '
    + 'background command the restart stopped so it is started again; a finished turn, a question and a '
    + 'permission prompt are left alone.';
  // The press is the answer, so the card goes with it: a session that does not
  // leave `ready` at once would otherwise hold it up beside a done Dismiss.
  go.onclick = async () => {
    nudgeDismissed = new Set(ids.split(','));
    renderNudge();
    for (const x of by) await nudgeAll(x.c);
  };
  const close = el('button', 'railnudge-x', 'Dismiss');
  close.title = 'Hide until a restart cuts other sessions off';
  close.onclick = () => { nudgeDismissed = new Set(ids.split(',')); renderNudge(); };
  acts.append(go, close);
  bar.replaceChildren(mark, say, why, acts);
  foldNudge(true);
}

/** Send on every session a restart left parked mid-turn, in one checkout. The
 *  restart card's Continue calls it once per checkout it counted.
 *
 *  `/api/sessions/nudge` is a daemon route and a daemon only knows its own
 *  sessions, so this is one call either way — `callOn` aims it.
 */
async function nudgeAll(/** @type {any} */ c) {
  try {
    const a = await callOn(c, '/api/sessions/nudge');
    const r = {
      nudged: a.nudged || [],
      held: a.held || [],
    };
    const n = (r.nudged || []).length;
    toast(n ? `nudged ${n}` : 'nothing to nudge');
    // Named, not silently skipped: a permission prompt or a question takes a
    // keystroke as its answer, so typing into one would be answering for you.
    const held = r.held || [];
    if (held.length) {
      toast(`${held.join(', ')} ${held.length === 1 ? 'is' : 'are'} waiting on an answer from you`, true);
    }
  } catch (e) {
    toast(reason(e), true);
  }
}

/* ---------------------------------------------------------------------------
 * The overlap card: who else changed this row's files
 * ------------------------------------------------------------------------- */

/* **A card on the ⇄ mark, because a title could not say enough.** The native
   tooltip arrived after a second, named workspaces rather than sessions, and could
   not say which file. The card lists each other session with its state, and the
   shared files under it; a session goes there, a file opens its diff here.

   **One card for every mark on a row** (`fillRowCard`): the M, a process, the
   layers, the ⇄ and a PR's state word each open the same list of what is true of
   the row, so there is one place to look rather than a tooltip per mark.

   **On `document.body`, not in the rail.** The rail rebuilds rows under the
   pointer, and a card inside one would go with it.

   **Asked by session id, never by element.** Opening is a delegated `pointerover`
   and closing a document `pointermove` that asks whether the pointer is on a mark
   *for the same session* or on the card. A mark rebuilt under a resting pointer is
   a different element, and an element test would read that as the pointer leaving.

   **Rebuilt only when what it says changed**, which is the guard against a
   snapshot replacing a button between its press and its release. */
const OV_OPEN_MS = 150;
const OV_CLOSE_MS = 200;
/** @type {HTMLElement | null} */
let ovCard = null;
/** What the card shows, as `<session>|row`, `<session>|stack` or
 *  `<session>|conflict`, or null when it is closed. A mark opens `row`; its
 *  Stacked and Conflicts lines turn the same card to the other two. */
/** @type {string | null} */
let ovFor = null;
let ovSig = '';
let ovOpenT = 0;
let ovCloseT = 0;

function overlapCard() {
  if (!ovCard) {
    ovCard = el('div', 'ovcard');
    ovCard.hidden = true;
    // A press here must not take the keyboard from the terminal it came from.
    ovCard.onmousedown = (ev) => ev.preventDefault();
    document.body.appendChild(ovCard);
  }
  return ovCard;
}

/** Show PR `n` on the forge, the way a `#n` link in a pane does, through the
 *  daemon of `sid`'s checkout. */
const showPr = (/** @type {string} */ sid, /** @type {number} */ n) =>
  void callFor(sid, '/api/open/ref', { ref: `#${n}` }).catch((/** @type {unknown} */ e) => toast(reason(e), true));

/** The session and the view of a card key. */
const keyParts = (/** @type {string} */ key) => {
  const [sid, kind] = key.split('|');
  return { sid, kind: kind === 'stack' || kind === 'conflict' ? kind : 'row' };
};

/** Fill the card for `key`, or say there is nothing to show. */
function fillOverlapCard(/** @type {string} */ key) {
  const { sid, kind } = keyParts(key);
  const state = snapshotFor(sid);
  const s = state.sessions.find((x) => x.id === sid);
  const mine = s ? state.workspaces.find((w) => w.id === s.workspace) : undefined;
  if (!s || !mine) return false;
  if (kind === 'row') return fillRowCard(state, s, mine);
  return kind === 'stack' ? fillStackCard(state, s, mine) : fillConflictCard(state, s, mine);
}

/** Turn the open card to another view of the same session, in place. */
function turnCard(/** @type {string} */ key) {
  ovFor = key;
  ovSig = '';
  if (!fillOverlapCard(key)) { closeOverlapCard(); return; }
  spotlight(key);
  clampOverlapCard();
}

/** The live sessions in workspace `ws`. */
const liveIn = (/** @type {import('../snapshot').Snapshot} */ state, /** @type {string} */ ws) =>
  state.sessions.filter((x) => x.workspace === ws && !isArchived(x));

/** The branches under `ws` and the ones built on it, from the snapshot's
 *  `stacked_on` links: `below` nearest first, `above` in the order they stack.
 *  @param {import('../snapshot').Snapshot} state @param {string} ws */
function stackChain(state, ws) {
  const byId = (/** @type {string} */ id) => state.workspaces.find((w) => w.id === id);
  const seen = new Set([ws]);
  /** @type {import('../snapshot').WorkspaceView[]} */
  const below = [];
  let link = byId(ws)?.stacked_on ?? null;
  while (link && !seen.has(link.on)) {
    seen.add(link.on);
    const w = byId(link.on);
    if (!w) break;
    below.push(w);
    link = w.stacked_on;
  }
  /** @type {import('../snapshot').WorkspaceView[]} */
  const above = [];
  let level = [ws];
  while (level.length) {
    const next = state.workspaces.filter((w) => w.stacked_on && level.includes(w.stacked_on.on) && !seen.has(w.id));
    for (const w of next) { seen.add(w.id); above.push(w); }
    level = next.map((w) => w.id);
  }
  return { below, above };
}

/** The frame every view shares, in three bands: the title with a count, one
 *  status line when there is one, then the list the caller adds. All drawn alike
 *  on purpose, so the views read as one card. */
function cardFrame(/** @type {string} */ title, /** @type {string} */ count, /** @type {string | null} */ status) {
  const card = overlapCard();
  card.replaceChildren();
  const head = card.appendChild(el('div', 'ovc-title'));
  head.append(el('b', '', title), el('span', 'ovc-meta', count));
  if (status) card.appendChild(el('div', 'ovc-sub', status));
  return card;
}

/** The action bar: buttons, not links, each saying on hover what it does.
 *  Nothing is drawn when there is nothing to do.
 *  @param {HTMLElement} card
 *  @param {[string, string, () => void | Promise<void>][]} actions label, tooltip, press */
function cardBar(card, actions) {
  if (!actions.length) return;
  const bar = card.appendChild(el('div', 'ovc-bar'));
  for (const [label, tip, press] of actions) {
    const b = bar.appendChild(el('button', 'ovc-do', label));
    b.type = 'button';
    b.title = tip;
    b.onclick = () => void press();
  }
}

const plural = (/** @type {number} */ k, /** @type {string} */ word) => `${k} ${word}${k === 1 ? '' : 's'}`;

/** How a branch stands on the one under it, in a few words. */
const stackLink = (/** @type {import('../snapshot').StackView | null} */ l) => !l ? ''
  : l.stale ? `older copy, ${plural(l.conflicts, 'file')} differ`
  : !l.behind ? 'up to date'
  : `${l.behind} behind${l.conflicts ? `, ${plural(l.conflicts, 'conflict')}` : ''}`;

/** How long ago `s` started and, when it waits on you, for how long. */
function sinceLine(/** @type {import('../snapshot').SessionView} */ s) {
  const waiting = isWaiting(s) && s.waiting_ms != null && !handedToPr(s);
  return `started ${ageLabel(s.created_ms)} ago` + (waiting ? ` · waiting ${ageLabel(s.waiting_ms)}` : '');
}

/** What a session asks you, whichever way it asked: Claude's own question, answered
 *  in its pane, or `orch ask`, answered in the box over it.
 *  @param {import('../snapshot').SessionView} s
 *  @returns {{ question: string, options: string[] }[]} */
const asksOf = (s) => s.asking ? s.asking.questions.map((q) => ({ question: q.question, options: q.options.map((o) => o.label) }))
  : s.interaction && s.interaction.answer == null
    ? [{ question: s.interaction.question, options: s.interaction.options.map((o) => o.label) }]
  : [];

/** The row's card: when it started and how long it waits, what it asks, then one line per fact
 *  its marks stand for, and only the ones that are true. Each line is the whole answer in a few words; the PR line opens the
 *  PR, the running line the session, and the Stacked and Conflicts lines turn the
 *  card to their own view, which keeps the ladder, the list and their buttons.
 *  @param {import('../snapshot').Snapshot} state
 *  @param {import('../snapshot').SessionView} s
 *  @param {import('../snapshot').WorkspaceView} mine */
function fillRowCard(state, s, mine) {
  const inMain = s.workspace === mainWorkspace(state)?.id;
  const handed = wordsPr(s);
  const running = runningOf(state, s);
  const rule = startedBy(state, s);
  const stack = mine.stacked_on;
  const { above } = stackChain(state, mine.id);
  const nameOf = (/** @type {string} */ ws) => {
    const who = liveIn(state, ws)[0];
    return who ? railName(who, { id: ws }) : (state.workspaces.find((w) => w.id === ws)?.branch ?? ws);
  };
  const lower = stack ? nameOf(stack.on) : '';
  const partners = [...new Set(mine.overlaps.map((o) => o.with))];
  const sides = [...partners.map(nameOf), ...(mine.upstream_conflicts.length ? [state.upstream_ref] : [])];
  const files = new Set([...mine.overlaps.map((o) => o.path), ...mine.upstream_conflicts]).size;
  const since = sinceLine(s);
  const asks = asksOf(s);
  const sig = paintSig(['row', railName(s, mine), stateLabel(s, true), stateClass(s), since, asks, inMain, running,
    !!s.forked_from, rule?.id, rule?.name, stack, lower, above.length, sides, files, isRecorded(s.id)]);
  if (sig === ovSig) return true;
  ovSig = sig;
  // The PR is said in full on its own line, so the title does not say it twice.
  const card = cardFrame(railName(s, mine), handed ? '' : stateLabel(s, true), since);
  /* To read, not to press: Claude's own question is answered by a key in its pane,
     and a button here would type one without seeing which menu is up. */
  for (const { question, options } of asks) {
    const ask = card.appendChild(el('div', 'ovc-ask'));
    ask.appendChild(el('p', '', question));
    if (options.length) {
      const list = ask.appendChild(el('ol', ''));
      for (const o of options) list.appendChild(el('li', '', o));
    }
  }
  const lines = card.appendChild(el('div', 'ovc-facts'));
  /** @param {Element} lead @param {string} text @param {string} right @param {(() => void) | null} press */
  const line = (lead, text, right, press, cls = '') => {
    const l = lines.appendChild(el(press ? 'button' : 'div', 'ovc-fact'));
    const ic = el('span', 'ovc-ic');
    ic.appendChild(lead);
    l.append(ic, el('span', 'ovc-name' + cls, text), el('span', 'ovc-state', right));
    if (press && l instanceof HTMLButtonElement) { l.type = 'button'; l.onclick = press; }
    return l;
  };
  if (isRecorded(s.id)) line(recordMark(), 'recording, stop it in the session\'s top bar', '', null);
  if (inMain) line(el('span', 'sess-main', 'M'), 'main checkout', '', null);
  const fork = forkBadge(s);
  if (fork) line(fork, 'a fork of another conversation', '', null);
  if (rule) {
    line(ruleMark(), rule.name, 'open', () => {
      const at = checkoutOf(s.id)?.path;
      closeOverlapCard();
      if (at) openRule(at, rule.id);
    });
  }
  if (handed) {
    line(el('span', 'ovc-ring'), stateLabel(s, true), 'open',
      () => { closeOverlapCard(); showPr(s.id, handed.number); }, ' sess-state ' + stateClass(s));
  }
  if (running.length) {
    line(processArc(), running.map((r) => r.name).join(', '), '',
      () => { closeOverlapCard(); setSelected(s.id); }).title = running.map((r) => r.title).join('\n');
  }
  if (stack || above.length) {
    line(icon('', 1.6, ...LAYERS[Math.min(mine.stack_level || 1, 3) - 1]),
      stack ? `on ${lower}` : `base for ${above.length === 1 ? '1 branch' : `${above.length} branches`}`,
      stackLink(stack), () => turnCard(`${s.id}|stack`));
  }
  if (sides.length) line(el('span', '', '\u21c4'), sides.join(', '), plural(files, 'file'), () => turnCard(`${s.id}|conflict`));
  return true;
}

/** The Stacked card: the whole stack as a ladder, bottom first in merge order,
 *  this branch lit, and the link that moved drawn dashed. */
function fillStackCard(
  /** @type {import('../snapshot').Snapshot} */ state,
  /** @type {import('../snapshot').SessionView} */ s,
  /** @type {import('../snapshot').WorkspaceView} */ mine,
) {
  const stack = mine.stacked_on;
  const { below, above } = stackChain(state, mine.id);
  // The base has nothing under it, and is a stack as long as something is on it.
  if (!stack && !above.length) return false;
  const prOf = (/** @type {string} */ ws) => state.prs.find((p) => p.workspace === ws)?.number ?? null;
  const rows = [...[...above].reverse(), mine, ...below];
  const sig = paintSig(['stack', rows.map((w) => [w.id, w.stacked_on, prOf(w.id), liveIn(state, w.id).map((x) => [x.id, railName(x, { id: w.id })])]), state.upstream_ref]);
  if (sig === ovSig) return true;
  ovSig = sig;
  const base = state.upstream_ref.replace(/^[^/]+\//, '');
  const lowerName = stack ? (state.workspaces.find((w) => w.id === stack.on)?.branch ?? stack.on) : '';
  /* The stack against the base: a question for the whole stack, settled from
     its bottom, so it is here and not a conflict with nothing behind it. */
  const against = stack ? stack.upstream : mine.upstream_conflicts.length;
  // The one thing that matters now, most pressing first.
  const status = stack?.stale ? `built on an older version of ${lowerName}, ${plural(stack.conflicts, 'file')} differ`
    : stack?.behind ? `${plural(stack.behind, 'new commit')} under it, ${stack.conflicts ? `${plural(stack.conflicts, 'file')} will conflict` : 'applies cleanly'}`
    : against ? `${base} moved on, ${plural(against, 'file')} will not merge`
    : 'up to date, merges bottom first';
  // A stack is two branches at least, so the word is always plural.
  const card = cardFrame('Stacked', `${rows.length} branches`, status);
  const ladder = card.appendChild(el('div', 'ovc-ladder'));
  for (const w of rows) {
    const who = liveIn(state, w.id)[0];
    const pr = prOf(w.id);
    const me = w.id === mine.id;
    const moved = !!(w.stacked_on?.behind || w.stacked_on?.stale);
    const r = ladder.appendChild(el('div', 'ovc-rung' + (me ? ' me' : '') + (moved ? ' dash' : '')));
    /* The name goes to the session, or to the PR when nobody works in the branch
       any more (a lower branch in review); the number always goes to the PR. */
    const name = r.appendChild(el('button', 'ovc-rname'));
    name.type = 'button';
    name.append(el('span', 'ovc-node' + (me ? ' fill' : '')), el('span', 'ovc-name', who ? railName(who, { id: w.id }) : w.id),
      el('span', 'ovc-state' + (moved ? ' behind' : ''), stackLink(w.stacked_on)));
    name.onclick = () => {
      closeOverlapCard();
      if (who) setSelected(who.id);
      else if (pr) showPr(s.id, pr);
    };
    if (pr) {
      const n = r.appendChild(el('button', 'ovc-prn', `#${pr}`));
      n.type = 'button';
      n.onclick = () => { closeOverlapCard(); showPr(s.id, pr); };
    }
  }
  const bottom = ladder.appendChild(el('div', 'ovc-rung'));
  const baseName = bottom.appendChild(el('span', 'ovc-rname'));
  baseName.append(el('span', 'ovc-node base'), el('span', 'ovc-name', state.upstream_ref),
    el('span', 'ovc-state' + (against ? ' warn' : ''), against ? plural(against, 'file') : ''));
  /* **Quiet unless you ask.** The agent hears it all before it pushes, orchd
     only replays a branch whose lower branch just grew, and the buttons here are
     yours for anything else. Nothing pops up for it. */
  const act = (/** @type {string} */ label, /** @type {string} */ route, /** @type {string} */ done,
    /** @type {string | null} */ ask = null) => async () => {
    closeOverlapCard();
    if (ask && !await confirmBox(ask, { ok: label, danger: false })) return;
    try {
      await callFor(s.id, route);
      toast(done);
    } catch (e) {
      toast(reason(e), true);
    }
  };
  /** @type {[string, string, () => Promise<void>][]} */
  const actions = [];
  /* A direction read from the branches' ages, not their history, is asked about
     before the rebase acts on it: upside down, it replays the wrong branch. */
  if (stack && (stack.behind || stack.stale)) {
    actions.push(['Restack',
      `Replay this branch's own commits onto the new head of ${lowerName}. A branch that is pushed goes up again with a lease. `
        + 'The agent is told how to do this when it pushes, so this is only for doing it now.',
      act('Restack', `/api/workspace/${encodeURIComponent(mine.id)}/restack`, 'restacked',
        stack.proved ? null
          : `Which of the two is built on the other is a guess from their ages here, not from their history. `
            + `Restack ${mine.branch ?? mine.id} onto ${lowerName}?`)]);
  }
  if (stack ? stack.base_behind : mine.behind) {
    actions.push([`Rebase onto ${base}`,
      `Rebase the whole stack onto ${state.upstream_ref}, the bottom branch first and each branch then onto the one under it.`,
      act(`Rebase onto ${base}`, `/api/workspace/${encodeURIComponent(mine.id)}/rebase-stack`, 'stack rebased')]);
  }
  cardBar(card, actions);
  return true;
}

/** The Conflicts card: who this branch will not merge with and in how many
 *  files, then when the agents hear about it. */
function fillConflictCard(
  /** @type {import('../snapshot').Snapshot} */ state,
  /** @type {import('../snapshot').SessionView} */ s,
  /** @type {import('../snapshot').WorkspaceView} */ mine,
) {
  const list = mine.overlaps;
  const upstream = mine.upstream_conflicts;
  if (!list.length && !upstream.length) return false;
  const partners = [...new Set(list.map((o) => o.with))];
  const theirs = partners.flatMap((ws) => (state.workspaces.find((w) => w.id === ws)?.overlaps ?? []).filter((o) => o.with === mine.id));
  const sig = paintSig(['conflict', list, upstream, theirs, s.inbox, state.upstream_ref, state.prs.map((p) => [p.workspace, p.number]),
    partners.map((ws) => liveIn(state, ws).map((x) => [x.id, railName(x, { id: ws }), sessionDot(x), x.inbox]))]);
  if (sig === ovSig) return true;
  ovSig = sig;

  /* **A message the daemon could not deliver is shown, not kept quiet.** It waits
     for the session's turn to end, and a turn that ended on an escape never says
     so; the person can see the prompt, so the person can send it. */
  const waiting = [s, ...partners.flatMap((ws) => liveIn(state, ws))].filter((x) => x.inbox);
  const queued = waiting.reduce((k, x) => k + x.inbox, 0);
  /* **When the agents hear it.** The note rides on each side's next push by
     itself; the button types it in at once, mid-turn or not. */
  const told = partners.length > 0 && list.every((o) => o.told) && theirs.every((o) => o.told);
  const status = (told ? 'each session has been told'
    : partners.length ? 'each session is told when it pushes' : 'this session is told when it pushes')
    + (queued ? ` · ${plural(queued, 'message')} waiting` : '');
  const n = new Set([...list.map((o) => o.path), ...upstream]).size;
  const card = cardFrame('Conflicts', plural(n, 'file'), status);

  /* **One row per other side**: the session, how many files, and its PR. The
     files themselves are in the agents' notes and in each side's changes pane;
     here the question is only with whom. */
  const prOf = (/** @type {string} */ ws) => state.prs.find((p) => p.workspace === ws)?.number ?? null;
  const rows = card.appendChild(el('div', 'ovc-grp'));
  for (const ws of partners) {
    const k = list.filter((o) => o.with === ws).length;
    const pr = prOf(ws);
    for (const x of liveIn(state, ws)) {
      const r = rows.appendChild(el('div', 'ovc-cfl'));
      const b = r.appendChild(el('button', 'ovc-who'));
      b.type = 'button';
      b.append(el('span', sessionDot(x)), el('span', 'ovc-name', railName(x, { id: ws })), el('span', 'ovc-state', plural(k, 'file')));
      b.onclick = () => { closeOverlapCard(); setSelected(x.id); };
      if (pr) {
        const p = r.appendChild(el('button', 'ovc-prn', `#${pr}`));
        p.type = 'button';
        p.onclick = () => { closeOverlapCard(); showPr(s.id, pr); };
      }
    }
  }
  if (upstream.length) {
    const r = rows.appendChild(el('div', 'ovc-cfl'));
    const u = r.appendChild(el('div', 'ovc-who'));
    u.append(el('span', 'ovc-node base'), el('span', 'ovc-name', state.upstream_ref), el('span', 'ovc-state', plural(upstream.length, 'file')));
  }

  /** @type {[string, string, () => Promise<void>][]} */
  const actions = [];
  if (!told) {
    actions.push([partners.length ? 'Tell them now' : 'Tell it now',
      `Type the note about these conflicts into ${partners.length ? 'each session' : 'this session'} now, mid-turn or not. `
        + 'Without it, each one hears about them when it pushes.',
      async () => {
        try {
          const r = await callFor(s.id, `/api/session/${s.id}/tell-overlaps`);
          toast(r?.told ? `told ${r.told === 1 ? 'it' : `${r.told} sessions`}` : 'there was nothing new to tell');
        } catch (e) {
          toast(reason(e), true);
        }
      }]);
  }
  if (queued) {
    actions.push(['Send waiting',
      `${plural(queued, 'message')} for ${waiting.map((x) => x === s ? 'this session' : railName(x, { id: x.workspace })).join(', ')} `
        + 'still wait: orchd types a message in when a turn ends, and a turn stopped with Escape never says it ended. This types them in now.',
      async () => {
        try {
          await Promise.all(waiting.map((x) => callFor(x.id, `/api/session/${x.id}/deliver-inbox`)));
          toast('sent');
        } catch (e) {
          toast(reason(e), true);
        }
      }]);
  }
  cardBar(card, actions);
  return true;
}

function openOverlapCard(/** @type {string} */ key) {
  ovOpenT = 0;
  const { sid } = keyParts(key);
  const mark = document.querySelector(`#rail .sess[data-id="${sid}"]`);
  if (!mark) return;
  clearTimeout(ovCloseT);
  // Zeroed too: a timer that looks armed is never armed again, and the card stayed.
  ovCloseT = 0;
  ovFor = key;
  ovSig = '';
  if (!fillOverlapCard(key)) { closeOverlapCard(); return; }
  const card = overlapCard();
  const was = card.hidden ? null : card.getBoundingClientRect().top;
  for (const a of card.getAnimations()) a.cancel();
  card.hidden = false;
  // Beside the row: the rail is the left edge, so it opens over the centre pane.
  const at = mark.getBoundingClientRect();
  card.style.left = `${at.right + 8}px`;
  card.style.top = `${at.top - 10}px`;
  clampOverlapCard();
  if (stillMotion()) return;
  // One card that goes from row to row, or a new one out of the row's mark.
  const top = card.getBoundingClientRect().top;
  card.style.transformOrigin = `0 ${at.top + at.height / 2 - top}px`;
  card.animate([was === null ? { opacity: 0, transform: 'scale(.96)' } : { transform: `translateY(${was - top}px)` },
    { opacity: 1, transform: 'none' }], { duration: 150, easing: EASE_OUT });
}

/** Keep the card inside the window, after it opens and after it grows. From its
 *  own style and not its box: a snapshot can grow it while it is still moving. */
function clampOverlapCard() {
  const card = overlapCard();
  const at = (/** @type {string} */ v, /** @type {number} */ room) => `${Math.max(6, Math.min(parseFloat(v), room - 6))}px`;
  card.style.left = at(card.style.left, window.innerWidth - card.offsetWidth);
  card.style.top = at(card.style.top, window.innerHeight - card.offsetHeight);
}

function closeOverlapCard() {
  clearTimeout(ovOpenT);
  clearTimeout(ovCloseT);
  ovOpenT = 0;
  ovCloseT = 0;
  ovFor = null;
  if (ovCard && !ovCard.hidden) {
    ovCard.hidden = true;
    leave(ovCard, { opacity: 0 }, 90);
  }
  spotlight(null);
}

/* **The spotlight: every other row steps back**, so the two sides of a conflict,
   or of a stack, are the only rows lit while the pointer is on the mark or its
   card. Classes on rows the rail already drew, set again after each rebuild by
   session id (`renderRail` calls this), because a rebuild under the pointer
   replaces the very rows it marked. */
/** @type {string | null} */
let spotFor = null;
function spotlight(/** @type {string | null} */ key) {
  spotFor = key;
  const rail = $('rail');
  const lit = new Set();
  if (key) {
    // Only the rows the card is about: the stack, the other sides of a conflict,
    // or on the row's own view both.
    const { sid, kind } = keyParts(key);
    const state = snapshotFor(sid);
    const s = state.sessions.find((x) => x.id === sid);
    const w = s && state.workspaces.find((x) => x.id === s.workspace);
    const chain = w && kind !== 'conflict' ? stackChain(state, w.id) : null;
    const other = new Set([
      ...(chain ? [...chain.below, ...chain.above].map((x) => x.id) : []),
      ...(kind !== 'stack' ? (w?.overlaps ?? []).map((o) => o.with) : []),
    ]);
    // A row's own card with nothing else to point at dims nothing.
    if (kind === 'row' && !other.size) key = null;
    else for (const x of state.sessions) if (x.id === sid || other.has(x.workspace)) lit.add(x.id);
  }
  rail.classList.toggle('ov-spot', !!key);
  for (const row of rail.querySelectorAll('.sess')) {
    row.classList.toggle('ov-lit', lit.has(/** @type {HTMLElement} */ (row).dataset.id ?? ''));
  }
}

/** The card key a mark under `t` opens (`<session>|row`), if `t` is on one. */
const markKey = (/** @type {EventTarget | null} */ t) => {
  const m = t instanceof Element ? /** @type {HTMLElement | null} */ (t.closest('#rail [data-fact]')) : null;
  return m?.dataset.fact ? `${m.dataset.fact}|row` : null;
};
/** Whether two card keys are about the same session, whatever their view. */
const sameSession = (/** @type {string | null} */ a, /** @type {string | null} */ b) =>
  a !== null && b !== null && keyParts(a).sid === keyParts(b).sid;

document.addEventListener('pointerover', (ev) => {
  const sid = markKey(ev.target);
  if (sid === null) return;
  // Back on a mark of the card that is open: it stays, on whichever view it is.
  if (sameSession(sid, ovFor)) { clearTimeout(ovCloseT); ovCloseT = 0; return; }
  // At once, not after the card's delay: the spotlight is the quick answer.
  if (spotFor !== sid) spotlight(sid);
  clearTimeout(ovOpenT);
  ovOpenT = setTimeout(() => openOverlapCard(sid), OV_OPEN_MS);
});
document.addEventListener('pointermove', (ev) => {
  if (ovFor === null && !ovOpenT) return;
  const sid = markKey(ev.target);
  // Left the mark before the card opened: it never opens, and the light goes.
  if (ovOpenT && sid === null) { clearTimeout(ovOpenT); ovOpenT = 0; if (ovFor === null) spotlight(null); }
  if (ovFor === null) return;
  const on = sameSession(sid, ovFor) || (ev.target instanceof Node && !!ovCard?.contains(ev.target));
  if (on) { clearTimeout(ovCloseT); ovCloseT = 0; } else if (!ovCloseT) ovCloseT = setTimeout(closeOverlapCard, OV_CLOSE_MS);
});
// The card is placed once, so a scroll that moves its mark closes it. Only one
// that holds the rail: a terminal scrolls on every line of output.
document.addEventListener('scroll', (ev) => {
  if (ovFor === null) return;
  const t = ev.target;
  if (t === document || (t instanceof Element && t.contains(document.getElementById('rail')))) closeOverlapCard();
}, true);
window.addEventListener('blur', () => { if (ovFor !== null || ovOpenT) closeOverlapCard(); });
document.addEventListener('keydown', (ev) => { if (ev.key === 'Escape' && ovFor !== null) closeOverlapCard(); }, true);

export { renderRail as render, railName as rowName, closeSession, wake as resume };
