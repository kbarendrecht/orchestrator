// The terminals: one xterm per session or process, attached to the daemon's pty
// over a websocket. The DOM renderer is deliberate under WebKitGTK, and only
// there — see the renderer comment below, and CLAUDE.md.

import { $, CHECKOUTS, CHROME, IS_MAC, callOn, copyRow, copyText, el, mark, note, openMenu, reason, reportBoot, selected, snapshotOf, terms, termKey, tabOver, toast, typingElsewhere } from './core.js';
import { appZoom, wheelScale } from './zoom.js';
import { fontStack, theme } from './theme.js';
import { termColours } from './palette.js';
import { branchy, continues, linksIn, settle } from './pathlink.js';


/** A client that watches without reshaping what it watches.
 *
 *  `mise run shot` loads this same SPA to photograph it, and fitting a terminal
 *  is what a browser at some other size does on the way — which resizes the pty
 *  of a session somebody is using. A screenshot has no business doing that, so it
 *  asks for `?observe`, and this stops the resize being sent. The pane still fits
 *  itself, so the picture is of a laid-out terminal; it just shows the geometry
 *  the real window chose. Never set in the desktop window. */
const OBSERVE = new URLSearchParams(location.search).has('observe');

/** The terminal's font in px: the theme's own, times the app zoom and nothing
 *  else. The interface size leaves it alone, so the chrome and the pane you stare
 *  at can be sized apart, and the px the settings pane shows is the px drawn at
 *  100%. xterm draws its own text, so the zoom is applied here rather than by CSS. */
const termFontSize = () => Math.round(theme.termSize * appZoom);

/** Told when a path printed in a terminal is clicked.
 *
 *  **Set from `app.js`, for the reason the modifier-click in the two viewers is
 *  wired there**: turning `src/main.rs:12` into an open file needs the snapshot
 *  to say which workspace and where its root is, and a terminal has no business
 *  knowing either. What belongs here is the half that is terminal knowledge — the
 *  buffer, the wrapping and the cells.
 *
 *  **`checkout` is the path, not the object.** `core.setCheckouts` replaces every
 *  `Target` on each snapshot, so a handler that closed over one is holding a dead
 *  `base` and a token that will be refused as soon as that checkout's daemon
 *  restarts — which is exactly why the pty socket re-looks-up by path in
 *  `address` rather than keeping the object it was opened with. This hands on the
 *  one field that does not change.
 *
 *  @type {((hit: { checkout: string, target: string,
 *            path: string, line: number, last: number, col: number,
 *            ev: MouseEvent }) => void) | null} */
let pathClick = null;
export function onPathClick(/** @type {NonNullable<typeof pathClick>} */ fn) {
  pathClick = fn;
}

/** Told when a path in a terminal is right-clicked, with the pointer event so a
 *  menu can be hung off it. Set from `app.js`, for the reason `onPathClick` is.
 *
 *  `checkout` is the path, for the reason `onPathClick` says.
 *
 *  @type {((hit: { checkout: string, target: string,
 *            path: string, line: number, last: number, col: number,
 *            ev: MouseEvent }) => void) | null} */
let pathMenu = null;
export function onPathMenu(/** @type {NonNullable<typeof pathMenu>} */ fn) {
  pathMenu = fn;
}

/** Told when a `! command` an agent printed is clicked (`pathlink.commandsIn`).
 *  Set from `app.js`, for the reason `onPathClick` is: which workspace's drawer
 *  gets the shell is a question about the snapshot, not the terminal. `into` is
 *  where it goes: the session that printed it (a click), or a new shell.
 *
 *  `slash` is a slash command (`/research`): typed as itself rather than as bash
 *  mode, and only ever into the session.
 *
 *  @type {((hit: { checkout: string, target: string, cmd: string, into: 'session' | 'shell', slash?: boolean }) => void) | null} */
let commandClick = null;
export function onCommandClick(/** @type {NonNullable<typeof commandClick>} */ fn) {
  commandClick = fn;
}

/** Asked which of a line's paths are files, before any of them is underlined.
 *  Set from `app.js`, for the reason `onPathClick` is: the answer is the
 *  workspace's file list, and a terminal does not know which workspace it is in.
 *  Unset, every path the matcher accepts is a link.
 *
 *  @type {((ask: { checkout: string, target: string, paths: string[] })
 *            => Promise<boolean[]>) | null} */
let pathCheck = null;
export function onPathCheck(/** @type {NonNullable<typeof pathCheck>} */ fn) {
  pathCheck = fn;
}

/** Asked what a hovered path opens, for the tooltip over its underline. Set from
 *  `app.js`, for the reason `onPathClick` is. `null` shows nothing.
 *
 *  @type {((hit: { checkout: string, target: string, path: string }) => string | null) | null} */
let pathHover = null;
export function onPathHover(/** @type {NonNullable<typeof pathHover>} */ fn) {
  pathHover = fn;
}

/** The one tooltip over a hovered path, made on first use.
 *
 *  **Drawn, not a `title`.** A native tooltip wants the pointer resting on one
 *  element for half a second, and the DOM renderer replaces the row under it on
 *  every line an agent prints.
 *
 *  @type {HTMLElement | null} */
let tip = null;
function showTip(/** @type {string} */ text, /** @type {MouseEvent} */ ev) {
  if (!tip) {
    tip = el('div', 'pathtip');
    document.body.append(tip);
  }
  tip.textContent = text;
  tip.hidden = false;
  // Below and right of the pointer, kept on screen at the right and bottom edges.
  const box = tip.getBoundingClientRect();
  tip.style.left = `${Math.max(4, Math.min(ev.clientX + 12, innerWidth - box.width - 4))}px`;
  tip.style.top = `${ev.clientY + 18 + box.height > innerHeight ? ev.clientY - box.height - 8 : ev.clientY + 18}px`;
}
const hideTip = () => { if (tip) tip.hidden = true; };

/** The path under a pointer, found by arithmetic rather than by the DOM.
 *
 *  **Cells, not text nodes.** The rows are text only under the DOM renderer; a
 *  WebGL pane is a canvas with nothing in it to hit-test, and the same right-click
 *  has to work in both. The cell size comes from the host box divided by the
 *  terminal's own rows and columns, which is what the wheel handler already does
 *  a few lines down.
 *
 *  @param {any} term
 *  @param {HTMLElement} host
 *  @param {MouseEvent} ev
 *  @param {boolean} agent whether Claude Code draws this pane, as [`logicalLine`] reads it */
function pathUnder(term, host, ev, agent) {
  const spot = cellUnder(term, host, ev, agent);
  if (!spot) return null;
  const { found, at } = spot;
  /* **The underlined paths, not the matcher's.** The menu has to decide here, in
     the event, whether to take it from the drawer's, and there is no time to ask
     the file list. The provider already asked it when the pointer came onto this
     line, so its answer is what the menu reads: the menu opens exactly where an
     underline is, a path's or a link's. */
  const shown = underlined.get(term);
  if (!shown || shown.from !== found.from || shown.text !== found.text) return null;
  for (const h of shown.hits) if (at >= h.start && at < h.end) return h;
  return null;
}

/** The logical line under a pointer, and the offset into it of the cell the
 *  pointer is on. `pathUnder`'s geometry, shared with the press `linkPaths`
 *  takes before the provider has answered.
 *
 *  @param {any} term
 *  @param {HTMLElement} host
 *  @param {MouseEvent} ev
 *  @param {boolean} agent */
function cellUnder(term, host, ev, agent) {
  /* The screen, not the host: a whole number of cells rarely fills the pane, and
     the few pixels left over would make every column past the first drift. */
  const screen = host.querySelector('.xterm-screen') ?? host;
  const box = screen.getBoundingClientRect();
  const cellH = box.height / term.rows;
  const cellW = box.width / term.cols;
  if (!(cellH > 0) || !(cellW > 0)) return null;
  const col = Math.floor((ev.clientX - box.left) / cellW);
  const row = Math.floor((ev.clientY - box.top) / cellH);
  if (col < 0 || col >= term.cols || row < 0 || row >= term.rows) return null;
  // `viewportY` is how far the buffer is scrolled, so this is the absolute line
  // the provider would be asked about, 1-based like everything else here.
  const y = term.buffer.active.viewportY + row + 1;
  const found = logicalLine(term, y, agent);
  if (!found) return null;
  /* The offset whose cell is the one under the pointer, looked up in the same map
     the links are drawn from — the arithmetic that used to do this drifted on
     every line with a wide character in it. */
  const at = found.map.findIndex((c) => c.y === y && c.x === col + 1);
  if (at < 0) return null;
  return { found, at };
}

/** How far the pointer may move between press and release and still be a click.
 *  A hand on a trackpad wanders a pixel or two on a click, and selecting even one
 *  character moves the pointer about a cell, which is wider than this at any
 *  usable font size. */
const DRAG_PX = 4;

/** The last answer each terminal's link provider gave, for the right-click.
 *  `from` and `text` say which logical line it was for; the text is compared too,
 *  because a full scrollback shifts every line's number under it.
 *
 *  @type {WeakMap<object, { from: number, text: string,
 *                           hits: ReturnType<typeof linksIn> }>} */
const underlined = new WeakMap();

/** Hand a URL to the daemon, which hands it to the platform browser.
 *
 *  **Not `window.open`, and not a `target="_blank"` anchor.** This page is a
 *  webview with no IPC and no shell behind it, so both of those go nowhere — the
 *  daemon is the local process that can spawn `open` or `xdg-open`, and
 *  `POST /api/open` is the route the review queue already uses. It accepts
 *  `http(s)` and nothing else, which is why `urlsIn` offers nothing else.
 *
 *  The refusal is said out loud rather than swallowed: a click that silently does
 *  nothing is the defect the review queue's own logging line was added for.
 */
function openUrl(/** @type {import('./core.js').Target} */ checkout, /** @type {string} */ url) {
  /* This pane's own checkout, not the selected one: a URL printed in a background
     checkout's terminal is that checkout's, and `call` would send it to whichever
     daemon the rail happens to be pointing at. */
  callOn(checkout, '/api/open', { url }).catch((e) => note(reason(e)));
}

/** Open a ref, `#36356` or `sc-54841`, where it lives. The daemon builds the URL
 *  (`/api/open/ref`): the forge's grammar and the repo's story link are both its
 *  to know, and the page only says which text was clicked. Aimed at this pane's
 *  checkout for the reason [`openUrl`] is. */
function openRef(/** @type {import('./core.js').Target} */ checkout, /** @type {string} */ ref) {
  callOn(checkout, '/api/open/ref', { ref }).catch((e) => note(reason(e)));
}

/** Open a sha on the forge, or a branch at its PR or on its remote. The daemon
 *  resolves both against git (`/api/open/commit`, `/api/open/branch`). Aimed at
 *  this pane's checkout for the reason [`openUrl`] is.
 *
 *  @param {import('./core.js').Target} checkout
 *  @param {{ name: string, sha: boolean }} h */
function openGit(checkout, h) {
  const done = h.sha
    ? callOn(checkout, '/api/open/commit', { sha: h.name })
    : callOn(checkout, '/api/open/branch', { name: h.name });
  done.catch((e) => note(reason(e)));
}

/** Which names git knows in `checkout`, for their underline. **Kept ten
 *  seconds**, because a sweep of the mouse asks every row it crosses, and a sha
 *  or a branch does not come and go the way a file an agent writes does. A
 *  failure is an answer of no, and not kept.
 *
 *  @param {import('./core.js').Target} checkout
 *  @param {string[]} names
 *  @returns {Promise<boolean[]>} */
function gitKnown(checkout, names) {
  const now = Date.now();
  const key = (/** @type {string} */ n) => `${checkout.path}\0${n}`;
  const fresh = (/** @type {string} */ n) => {
    const got = gitSeen.get(key(n));
    return got && now - got.at <= GIT_TTL ? got : null;
  };
  const ask = [...new Set(names.filter((n) => !fresh(n)))];
  const asked = ask.length
    ? callOn(checkout, '/api/git/known', { names: ask }).then((/** @type {boolean[]} */ ok) => {
      // A long session prints a lot of shas, and an old answer is cheap to ask again.
      if (gitSeen.size > 2_000) gitSeen.clear();
      ask.forEach((n, i) => gitSeen.set(key(n), { at: now, ok: !!ok[i] }));
    }, () => {})
    : Promise.resolve();
  return asked.then(() => names.map((n) => !!fresh(n)?.ok));
}
const GIT_TTL = 10_000;
/** @type {Map<string, { at: number, ok: boolean }>} */
const gitSeen = new Map();

/** Which `/names` the session can run, for their underline: a click types one
 *  into it, so only a name with a skill or command file behind it is a link.
 *  Kept as long as git's answers and for the same reason, and per session,
 *  because two sessions in two worktrees can have different skills.
 *
 *  @param {import('./core.js').Target} checkout
 *  @param {string} session
 *  @param {string[]} names
 *  @returns {Promise<boolean[]>} */
function commandsKnown(checkout, session, names) {
  const now = Date.now();
  const key = (/** @type {string} */ n) => `${checkout.path}\0${session}\0${n}`;
  const fresh = (/** @type {string} */ n) => {
    const got = commandSeen.get(key(n));
    return got && now - got.at <= GIT_TTL ? got : null;
  };
  const ask = [...new Set(names.filter((n) => !fresh(n)))];
  const asked = ask.length
    ? callOn(checkout, '/api/commands/known', { session, names: ask }).then((/** @type {boolean[]} */ ok) => {
      if (commandSeen.size > 2_000) commandSeen.clear();
      ask.forEach((n, i) => commandSeen.set(key(n), { at: now, ok: !!ok[i] }));
    }, () => {})
    : Promise.resolve();
  return asked.then(() => names.map((n) => !!fresh(n)?.ok));
}
/** @type {Map<string, { at: number, ok: boolean }>} */
const commandSeen = new Map();

/** Offer the paths and URLs in a row as links.
 *
 *  **A plain click follows them, and the underline follows the pointer**, which is
 *  what a link is everywhere else. It was behind the app's modifier first, on the
 *  argument that a terminal full of prose should not underline itself; the
 *  argument lost, because the whole point is to click what an agent just printed
 *  and holding a key to do it is the thing you forget. The modifier still works:
 *  it is the same link either way.
 *
 *  **xterm would report that click to the program as well**, and Claude Code
 *  answers it with a file pane of its own, so `linkPaths` keeps a click on a link
 *  from the program while it reports the mouse. Its comment has the how.
 *
 *  The guard against underlining a sentence is `pathlink.js` instead, and its
 *  refusals are most of what it does.
 *
 *  @param {any} term
 *  @param {import('./core.js').Target} checkout
 *  @param {string} target */
function linkPaths(term, checkout, target) {
  /* **Only the newest ask may answer.** xterm starts a fresh reply map when the
     pointer changes line, and a late callback writes into *that* one: line A's
     answer arriving after line B's replaced B's links, and B lost its underline.
     Read from `_askForLink` in the vendored build. So a superseded ask never calls
     back, and xterm has already stopped waiting for it. */
  let newest = 0;
  /* **A drag is a selection, not a click**, and xterm cannot tell them apart: it
     activates a link whenever the press and the release land on the same one,
     however far the pointer went in between (`_handleMouseUp` in the vendored
     build). So selecting a path to copy it opened it. Distance rather than
     `hasSelection()`, because in an agent pane the drag goes to Claude Code's
     mouse reporting and xterm never makes a selection at all. Capture, so this
     is recorded before xterm's own handler sees the press. */
  let down = { x: 0, y: 0 };
  const agent = target.startsWith('session:');
  /** What the matcher finds on a logical line, before anyone is asked whether it
   *  exists. One rule for the provider and for the press `claim` takes.
   *  @param {NonNullable<ReturnType<typeof logicalLine>>} line */
  const matched = ({ text, ink }) => {
    /* The story prefix is this pane's checkout's: two projects can track
       their work in two places, and a ref means what its own repo says. */
    const story = snapshotOf(checkout.path)?.story_prefix ?? null;
    // A slash command is a skill only to an agent, and a click has to be able to type it.
    return linksIn(text, { story, slash: agent && !!commandClick, spaced: !!pathCheck, ink: agent ? ink : [] })
      .filter((h) => (h.kind !== 'path' || pathClick) && (h.kind !== 'cmd' || commandClick));
  };
  /* **A click on a link is ours, and the program in the pty never sees it.**
     With mouse reporting on, xterm reports a click to the program *and* opens the
     link, so Claude Code opened its own file pane beside the conversation over
     every path we had just opened in ours. Both xterm listeners, the report on
     `term.element` and the linkifier on the screen inside it, sit below this
     capture listener, so stopping the press here stops both, and the release runs
     the link's own action instead. Only while reporting is on: without it xterm's
     linkifier already does exactly this, and it also owns the selection.
     The cost: a drag that *starts* on a link no longer reaches the program, so
     Claude Code selects nothing from there. */
  /** @type {((ev: MouseEvent) => void) | null} */
  let over = null;
  /** @type {((ev: MouseEvent) => void) | null} */
  let held = null;
  /* **In an agent pane, a row with a path on it is ours, underlined yet or not.**
     `over` is only set once the provider has answered, and that answer waits on
     the file list, so a press that beat it went to Claude Code, which opens a
     path it printed in a pane of its own. So the press asks the matcher itself,
     which needs no answer from anyone, and the release asks the file list.
     The whole row rather than the path's cells, because a click beside a path
     reached Claude Code too. A drawer shell keeps the link's cells only: there
     the program asking for the mouse is vim or htop, and a row is theirs.
     The cost: a click on such a row no longer expands or collapses anything in
     Claude Code, and a click on a path that turns out not to be a file does
     nothing at all.
     **A drag from a held press selects, and the selection is ours.** Holding the
     press kept a selection from ever starting on such a row, and in an agent pane
     those are the rows people copy from. Replaying the press to Claude Code would
     give the drag back, and it would also give Claude Code a press on a path it
     may answer with its own pane. So past `DRAG_PX` the drag draws an xterm
     selection itself (`term.select`, which works with reporting on), and the
     release copies it, as Claude Code does with a selection of its own. */
  const claim = (/** @type {MouseEvent} */ e) => {
    const spot = term.element && cellUnder(term, term.element, e, agent);
    if (!spot) return null;
    const paths = matched(spot.found).flatMap((h) => (h.kind === 'path' ? [h] : []));
    if (!paths.length) return null;
    // More than one where a path may have a space in it: the joined path and its piece.
    const under = paths.filter((h) => spot.at >= h.start && spot.at < h.end);
    return (/** @type {MouseEvent} */ ev) => {
      if (!under.length || !pathClick) return;
      if (Math.hypot(ev.clientX - down.x, ev.clientY - down.y) > DRAG_PX) return;
      const open = pathClick;
      const asked = pathCheck ? pathCheck({ checkout: checkout.path, target, paths: under.map((h) => h.path) }) : Promise.resolve([true]);
      void asked.then((ok) => {
        const there = (/** @type {typeof under[number]} */ h) => !!ok[under.indexOf(h)];
        const hit = settle(under, there).find(there);
        if (hit) open({ checkout: checkout.path, target, path: hit.path, line: hit.line, last: hit.last, col: hit.col, ev });
      }, () => {});
    };
  };
  /** The buffer cell a held press started on, once it has become a drag. */
  /** @type {{ x: number, y: number } | null} */
  let anchor = null;
  let dragging = false;
  /** The buffer cell under the pointer, clamped to the screen, 0-based. */
  const spotOf = (/** @type {MouseEvent} */ ev) => {
    const screen = term.element?.querySelector('.xterm-screen') ?? term.element;
    const box = screen?.getBoundingClientRect();
    if (!box || !(box.width > 0) || !(box.height > 0)) return null;
    const col = Math.floor((ev.clientX - box.left) / (box.width / term.cols));
    const row = Math.floor((ev.clientY - box.top) / (box.height / term.rows));
    return {
      x: Math.max(0, Math.min(term.cols, col)),
      y: term.buffer.active.viewportY + Math.max(0, Math.min(term.rows - 1, row)),
    };
  };
  const dragged = (/** @type {MouseEvent} */ ev) => {
    if (!held || !anchor) return;
    if (!dragging && Math.hypot(ev.clientX - down.x, ev.clientY - down.y) <= DRAG_PX) return;
    dragging = true;
    const to = spotOf(ev);
    if (!to) return;
    const [a, b] = to.y < anchor.y || (to.y === anchor.y && to.x < anchor.x) ? [to, anchor] : [anchor, to];
    term.select(a.x, a.y, (b.y - a.y) * term.cols + b.x - a.x);
  };
  /* On the window, so a drag released outside the pane still ends, and copies.
     Only while a press is held, so a closed pane leaves no listener behind. */
  const released = (/** @type {MouseEvent} */ e) => {
    if (!held) return unheld();
    const act = held;
    const drew = dragging;
    unheld();
    if (term.element?.contains(/** @type {Node} */ (e.target))) e.stopPropagation();
    if (!drew) { act(e); return; }
    const text = term.getSelection();
    if (text) void copyText(text).then((ok) => { if (ok) toast('copied the selection'); });
  };
  const unheld = () => {
    held = null;
    anchor = null;
    dragging = false;
    window.removeEventListener('mousemove', dragged, true);
    window.removeEventListener('mouseup', released, true);
  };
  term.element?.addEventListener('mousedown', (/** @type {MouseEvent} */ e) => {
    down = { x: e.clientX, y: e.clientY };
    unheld();
    if (e.button !== 0 || term.modes.mouseTrackingMode === 'none') return;
    const link = over;
    held = link ? (ev) => { if (over === link) link(ev); } : agent ? claim(e) : null;
    if (!held) return;
    term.clearSelection();
    anchor = spotOf(e);
    window.addEventListener('mousemove', dragged, true);
    window.addEventListener('mouseup', released, true);
    e.preventDefault();
    e.stopPropagation();
    term.focus();
  }, true);
  /* **An OSC 8 hyperlink is xterm's own link, and it never reaches the provider
     below.** xterm checks its built-in OSC 8 provider first, and with no
     `linkHandler` it opens the link with `confirm()` and `window.open()`, which
     both do nothing in this webview. Claude Code prints its links that way. */
  const openOsc = (/** @type {MouseEvent} */ ev, /** @type {string} */ uri) => {
    if (ev.button !== 0) return;
    if (Math.hypot(ev.clientX - down.x, ev.clientY - down.y) > DRAG_PX) return;
    ev.preventDefault();
    openUrl(checkout, uri);
  };
  term.options.linkHandler = {
    activate: openOsc,
    hover: (/** @type {MouseEvent} */ _ev, /** @type {string} */ uri) => {
      over = (ev) => openOsc(ev, uri);
    },
    leave: () => { over = null; },
  };
  term.registerLinkProvider({
    provideLinks(/** @type {number} */ y, /** @type {(l: any) => void} */ callback) {
      const ask = ++newest;
      const found = logicalLine(term, y, agent);
      if (!found) return callback(undefined);
      const { text, from, map } = found;
      /** @param {ReturnType<typeof linksIn>} hits */
      const answer = (hits) => {
        const links = hits.map((h) => {
          /** @param {MouseEvent} ev */
          const activate = (ev) => {
            hideTip();
            /* **The main button only.** xterm activates a link on mouse-up for any
               button, so a right-click ran the click's action under the menu it
               opened, and for a folder outside every workspace that is the file
               manager: a window per right-click, page-check's included. */
            if (ev.button !== 0) return;
            if (Math.hypot(ev.clientX - down.x, ev.clientY - down.y) > DRAG_PX) return;
            ev.preventDefault();
            if (h.kind === 'url') { openUrl(checkout, h.url); return; }
            if (h.kind === 'ref') { openRef(checkout, h.ref); return; }
            if (h.kind === 'git') { openGit(checkout, h); return; }
            if (h.kind === 'cmd') { commandClick?.({ checkout: checkout.path, target, cmd: h.cmd, into: 'session' }); return; }
            if (h.kind === 'slash') { commandClick?.({ checkout: checkout.path, target, cmd: `/${h.name}`, into: 'session', slash: true }); return; }
            pathClick?.({
              checkout: checkout.path, target, path: h.path, line: h.line, last: h.last, col: h.col, ev,
            });
          };
          return {
            text: h.kind === 'url' ? h.url : h.kind === 'ref' ? h.ref : h.kind === 'git' ? h.name
              : h.kind === 'cmd' ? h.cmd : h.kind === 'slash' ? `/${h.name}` : h.path,
            // `end` is the last cell rather than one past it, which is xterm's own
            // convention — read from the OSC-8 provider in the vendored build.
            range: { start: cell(h.start, map, from), end: cell(h.end - 1, map, from) },
            hover: (/** @type {MouseEvent} */ ev) => {
              over = activate;
              const said = h.kind === 'path' ? pathHover?.({ checkout: checkout.path, target, path: h.path })
                // What the click does, which is `onCommandClick`'s choice in app.js.
                : h.kind === 'cmd' ? (target.startsWith('session:') ? 'run it in this session'
                  : 'type it into a new shell in the drawer')
                  : h.kind === 'slash' ? 'run it in this session' : null;
              if (said) showTip(said, ev);
            },
            leave: () => {
              if (over === activate) over = null;
              hideTip();
            },
            activate,
          };
        });
        underlined.set(term, { from, text, hits });
        callback(links.length ? links : undefined);
      };
      /* A path needs somewhere to open, and that is wired at boot; a URL needs only
         the daemon. So the gate is per hit rather than over the whole provider —
         it used to return nothing at all, which would now cost the URLs too. */
      const hits = matched(found);
      /* A bare host is asked about as a file too, and a file of that name wins:
         `notes.io` in the workspace is the file, not a website. */
      const asked = hits.filter((h) => h.kind === 'path' || (h.kind === 'url' && h.bare && pathClick));
      /* **Then git, for what is left**: a sha, and a slash name the file list
         refused, which may be `origin/x`. Each is a link only where git has it. */
      /* **Last, the slash commands**: each is a link only where the session has a
         file for it, so `/research` underlines in a repo that has that skill and
         `/thingy` never does. */
      const viaSlash = (/** @type {typeof hits} */ list) => {
        const names = list.filter((h) => h.kind === 'slash');
        if (!names.length) return answer(list);
        void commandsKnown(checkout, target.slice('session:'.length), names.map((h) => h.name)).then((known) => {
          if (ask === newest) answer(list.filter((h) => h.kind !== 'slash' || known[names.indexOf(h)]));
        });
      };
      const viaGit = (/** @type {typeof hits} */ list) => {
        const names = list.filter((h) => h.kind === 'git');
        if (!names.length) return viaSlash(list);
        void gitKnown(checkout, names.map((h) => h.name)).then((known) => {
          if (ask === newest) viaSlash(list.filter((h) => h.kind !== 'git' || known[names.indexOf(h)]));
        });
      };
      if (!asked.length || !pathCheck) return viaGit(hits);
      const named = (/** @type {typeof hits[number]} */ h) => (h.kind === 'path' ? h.path : text.slice(h.start, h.end));
      void pathCheck({ checkout: checkout.path, target, paths: asked.map(named) })
        .then((ok) => {
          if (ask !== newest) return;
          viaGit(settle(hits, (h) => !!ok[asked.indexOf(h)]).flatMap((h) => {
            const i = asked.indexOf(h);
            if (i < 0) return [h];
            if (h.kind === 'path') {
              if (ok[i]) return [h];
              return branchy(h) ? [{ kind: /** @type {const} */ ('git'), start: h.start, end: h.end, name: h.path, sha: false }] : [];
            }
            return ok[i] ? [{ kind: /** @type {const} */ ('path'), start: h.start, end: h.end, path: named(h), line: 0, last: 0, col: 0 }] : [h];
          }));
        }, () => {
          // No list to ask is no promise to make: the URLs and refs still stand.
          if (ask === newest) viaGit(hits.filter((h) => h.kind !== 'path'));
        });
    },
  });
}

/** An offset into a logical line, as the cell xterm names it: both 1-based, and
 *  `y` counted over the whole buffer rather than the viewport.
 *
 *  **Read from the map the line was built with, never divided out of it.** A
 *  string index is not a column: `translateToString` emits one string per cell
 *  but a cell can be two columns wide (`漢`, `✅`) or carry a combining mark that
 *  is several code units in one column, so `at % cols` drifts for every line with
 *  one in it — and an agent's output is full of them. The drift moved both the
 *  underline and the click target.
 *
 *  @param {number} at
 *  @param {{ x: number, y: number }[]} map
 *  @param {number} from */
function cell(at, map, from) {
  const found = map[Math.max(0, Math.min(at, map.length - 1))];
  return found ?? { x: 1, y: from };
}

/** The whole line row `y` belongs to, rejoined across the wraps.
 *
 *  **A path is one string and a terminal row is a fixed width**, so a path that
 *  reached the right edge is two rows and matches nothing on either. Walking back
 *  to the row that started it and forward through the continuations is what makes
 *  it one string again.
 *
 *  **In an agent pane a real line break can be a wrap too**, because Claude Code
 *  draws its rows itself and never sets `isWrapped` ([`continues`] has the
 *  recording). Those rows are joined without their indent. Agent panes only: a
 *  shell wraps with `isWrapped`, and a row in one that happens to end at the edge
 *  would be joined to the next command's output for nothing.
 *
 *  Every row contributes its cells untrimmed, so an offset into the joined text
 *  maps straight back to a row and a column through `map`. Trimming would be
 *  tidier and would put the underline in the wrong place.
 *
 *  @param {any} term
 *  @param {number} y 1-based, over the whole buffer, which is what a provider is
 *         handed
 *  @param {boolean} agent whether Claude Code draws this pane */
function logicalLine(term, y, agent) {
  const buf = term.buffer.active;
  /** How many leading cells of row `r` to drop to join it to the row above, or -1
   *  when it starts a line of its own. */
  const joins = (/** @type {number} */ r) => {
    const line = buf.getLine(r - 1);
    if (!line || r <= 1) return -1;
    if (line.isWrapped) return 0;
    const above = agent ? buf.getLine(r - 2) : null;
    return above ? continues(above.translateToString(false), line.translateToString(false)) : -1;
  };
  let from = y;
  while (joins(from) >= 0) from--;
  let text = '';
  /** Where each character of `text` sits, 1-based, so an offset never has to be
   *  divided back into a row and a column. */
  const map = [];
  /** Each character's own colour, null for the default: how inline code still
   *  shows once Claude Code has drawn its backticks away (`commandsIn`).
   *  @type {(number | null)[]} */
  const ink = [];
  const cellOf = buf.getNullCell ? buf.getNullCell() : null;
  for (let row = from; ; row++) {
    const line = buf.getLine(row - 1);
    const skip = row > from ? joins(row) : 0;
    if (!line || skip < 0) break;
    /* Cell by cell, because the column is the thing being recorded. A cell of
       width 0 is the second half of a wide character and carries no string of its
       own; a cell whose string is several code units contributes several offsets
       at the one column. */
    for (let x = skip; x < line.length; x++) {
      const c = cellOf ? line.getCell(x, cellOf) : line.getCell(x);
      const got = c ?? cellOf;
      const chars = got ? got.getChars() : '';
      const width = got ? got.getWidth() : 1;
      if (width === 0) continue;
      const piece = chars || ' ';
      // The mode with it, because palette colour 5 and rgb 0,0,5 are both 5.
      const colour = !got || got.isFgDefault() ? null : got.getFgColorMode() + got.getFgColor();
      text += piece;
      for (let k = 0; k < piece.length; k++) { map.push({ x: x + 1, y: row }); ink.push(colour); }
    }
    /* A row the next one joins by a real line break gives back its margin, or the
       one blank cell the prompt echo stops short of the edge by splits the word.
       A word wrap stops two or more cells short, and keeps one: that space was
       between two words. */
    if (!buf.getLine(row)?.isWrapped && joins(row + 1) >= 0) {
      let blanks = 0;
      let gap = null;
      while (text.endsWith(' ') && map.at(-1)?.y === row) { text = text.slice(0, -1); gap = map.pop(); ink.pop(); blanks++; }
      // The space takes the colour before it, or a command would end at the wrap.
      if (blanks > 1 && gap) { text += ' '; map.push(gap); ink.push(ink.at(-1) ?? null); }
    }
  }
  return text.trim() ? { text, from, map, ink } : null;
}

/** Attach to a pty, replaying the daemon's buffer first.
 *
 *  @param {import('./core.js').Target} checkout which daemon holds the pty
 *  @param {string} target the wire target, as that daemon names it
 *  @param {HTMLElement} parent
 */
function openTerm(checkout, target, parent) {
  const key = termKey(checkout, target);
  if (terms.has(key)) return terms.get(key);

  const host = el('div', 'termhost');
  parent.appendChild(host);

  /* Whether an agent is on the other end of this pty, which decides one binding
     below. The daemon's own naming answers it: sessions are keyed by id, every
     process and shell by its workspace. */
  const agentPane = target.startsWith('session:');

  const term = new Terminal({
    theme: termColours(theme, theme.term),
    // The theme's, not a literal: the terminal is the pane you read most, so a
    // font choice that skipped it would be a choice about labels.
    fontFamily: fontStack('mono'),
    fontSize: termFontSize(),
    lineHeight: 1.25,
    cursorBlink: true,
    /* Sized to what the daemon can actually replay, not to the largest number
     * that felt generous. Two reasons, both measured:
     *
     * xterm keeps every line as a `Uint32Array` of `cols * 3` words, so depth
     * costs real memory — at 40x140, a fully-scrolled terminal held +36.7 MB of
     * process RSS at 10000 lines against +13.3 MB at 2000. That is ~23 MB per
     * terminal, and buffers are held whether or not the terminal paints, so a
     * drawer full of parked sessions paid it too.
     *
     * And the depth beyond this was never durable: `BUFFER_BYTES` (`pty.rs`) is
     * a 512KB ring, which is ~3600 lines of dense 140-column output, so anything
     * deeper vanished at the next reload while still costing memory in the
     * meantime. Keeping the two in the same range makes scrollback survive a
     * reattach instead of silently shortening. Raise both or neither. */
    scrollback: 2000,
    allowProposedApi: true,
  });
  const fit = new FitAddon.FitAddon();
  term.loadAddon(fit);
  widen(term);
  term.open(host);
  /* **The right-click menu is the app's, not the machine's.** A path is the one
     thing in a terminal with more than one obvious thing to do to it, and the
     menu is where "open the folder" lives — which a click cannot offer without
     guessing which of the two you meant. Nothing under the pointer means the
     event is left alone, so a right-click on ordinary output still does whatever
     it did before. */
  host.addEventListener('contextmenu', (ev) => {
    const e = /** @type {MouseEvent} */ (ev);
    if (!pathMenu) return;
    const found = pathUnder(term, host, e, agentPane);
    if (!found) return;
    e.preventDefault();
    /* A link has two things to do to it, and the second is why this menu exists:
       copying a URL out of an agent pane otherwise means selecting it, and there
       the drag goes to Claude Code's mouse reporting instead. */
    if (found.kind === 'url') {
      e.stopPropagation();
      const url = found.url;
      openMenu(e, [
        ['Open link', null, () => openUrl(checkout, url)],
        copyRow('Copy link', url),
      ]);
      return;
    }
    if (found.kind === 'ref') {
      e.stopPropagation();
      const ref = found.ref;
      openMenu(e, [
        [`Open ${ref}`, null, () => openRef(checkout, ref)],
        copyRow(`Copy ${ref}`, ref),
      ]);
      return;
    }
    if (found.kind === 'cmd') {
      e.stopPropagation();
      const cmd = found.cmd;
      openMenu(e, [
        ['Run it in the session', null, commandClick && target.startsWith('session:')
          ? () => commandClick?.({ checkout: checkout.path, target, cmd, into: 'session' }) : null],
        ['Type it into a new shell', null, commandClick ? () => commandClick?.({ checkout: checkout.path, target, cmd, into: 'shell' }) : null],
        copyRow('Copy command', cmd),
      ]);
      return;
    }
    if (found.kind === 'slash') {
      e.stopPropagation();
      const cmd = `/${found.name}`;
      openMenu(e, [
        ['Run it in the session', null, commandClick
          ? () => commandClick?.({ checkout: checkout.path, target, cmd, into: 'session', slash: true }) : null],
        copyRow('Copy command', cmd),
      ]);
      return;
    }
    if (found.kind === 'git') {
      e.stopPropagation();
      const { name } = found;
      openMenu(e, [
        [`Open ${name}`, null, () => openGit(checkout, found)],
        copyRow(`Copy ${name}`, name),
      ]);
      return;
    }
    /* **And stopped, which `preventDefault` alone does not do.** The drawer hangs
       its own menu off the pane — "send the last lines to the session" — and it is
       an ancestor, so without this the event bubbles on and that menu replaces
       this one a moment after it opens. */
    e.stopPropagation();
    pathMenu({
      checkout: checkout.path, target, path: found.path,
      line: found.line, last: found.last, col: found.col, ev: e,
    });
  });
  /* **xterm paints its own frame black, and the theme only reaches the cells.**
     `web/vendor/xterm.css` sets `.xterm` and `.xterm-viewport` to `#000`, while
     the renderer draws `theme.background` onto the cells — so a board whose ground
     is `#101010` shows pure black in the margin the host is inset by and in the
     few pixels a whole number of cells leaves over. Against the drawer's panel
     that frame reads as grey padding, which is how it was reported. Cleared, so
     the one background in the pane is the host's, which is the theme's.
     In CSS this would be a rule for a class nothing in the page produces, and
     `check-dead-css` refuses those — rightly, since it cannot tell that one from
     a typo. */
  for (const own of [term.element, host.querySelector('.xterm-viewport')]) {
    if (own) /** @type {HTMLElement} */ (own).style.backgroundColor = 'transparent';
  }
  linkPaths(term, checkout, target);

  // Declared before the key and wheel handlers below so they can send through
  // `entry.sock`, which `connect` replaces on a reconnect. Closing over the socket
  // directly is what pinned them to the first, dead one (#7).
  /* `checkout` and `key` are built in rather than assigned after: they are the
     two fields every reconnect reads, and an entry without them is not usable. */
  /** @type {import('./core.js').TermEntry} */
  const entry = { term, fit, host, checkout, key, pending: [], pendingBytes: 0, queued: [], queuedBytes: 0 };

  /* The pty-status pill: `connecting…` until the socket is up, `starting…` until
     there is something readable on the pane, `reconnecting…` if an open socket
     later drops. Built here so it exists before the socket does.

     `somethingOnScreen` is the test, and the bar is deliberately that high: bytes
     arriving is not the pane saying anything.

     **It used to come down when the socket opened**, which is a local connection
     and therefore instant — while the thing you are waiting for is the agent,
     which on a resume is several seconds of Claude Code booting. So the pill
     flashed and the pane then sat empty with a blinking cursor, saying nothing,
     for exactly the wait it was built to explain. */
  const badge = el('div', 'term-badge');
  badge.appendChild(el('span', 'conn-dot'));
  badge.appendChild(el('span', 'term-badge-t'));
  host.appendChild(badge);
  entry.badge = badge;
  setBadge(entry, 'connecting');

  /* Copy and paste, in whichever spelling the platform uses: ⌘C/⌘V on a Mac,
   * Ctrl+Shift+C/V elsewhere — the terminal convention, because plain Ctrl+C has
   * to go on reaching the pty, where interrupting is what it means. xterm passes
   * every keystroke through, so without this the copy shortcut arrived at the
   * agent as a control code and the selection stayed where it was.
   *
   * On a Mac ⌘ needs no Shift precisely because it never reaches the pty, so
   * there is no interrupt to protect it from.
   *
   * Returning false tells xterm not to handle the event itself. */
  term.attachCustomKeyEventHandler((/** @type {KeyboardEvent} */ e) => {
    if (e.type !== 'keydown') return true;
    /* **Shift+Enter is a newline, and a terminal cannot say so by itself.** Enter
       and Shift+Enter both leave xterm as a bare CR — measured here with `cat -v`,
       which showed no escape at all — so Claude Code has nothing to tell them
       apart by and submits the prompt instead of breaking the line. Its own
       `/terminal-setup` fixes this in iTerm2 and VS Code by binding the chord to
       ESC then CR; this is the same binding, made here so it works out of the box
       and needs no setup command run against a terminal the user does not own.

       Shift alone: with Ctrl, ⌘ or Alt held it is a different chord and belongs to
       whoever claims it. The newline goes through `sendInput`, so a socket down
       for a reconnect banks it rather than dropping it like the old direct send.

       **Agent panes only, and that is not caution — a shell needs the opposite.**
       Measured in a drawer shell: with the escape sent, the line is still
       submitted and the ESC arrives *inside the command*, so `cat -v` read `A^[`
       where the user typed `A`. Nothing in a terminal can tell what is running in
       it, but the daemon's own key can: a session is `session:<id>`, a shell or a
       managed process is `<workspace>:…`. */
    if (agentPane && e.key === 'Enter' && e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
      // Both, and the second is not belt and braces: returning false keeps xterm
      // from handling the key, but the browser still delivers it to the hidden
      // textarea, which sends a CR of its own. Measured — the pty received
      // `1b 0d` followed by `0d`, so the agent saw the newline *and* the submit.
      e.preventDefault();
      sendInput(entry, new TextEncoder().encode('\x1b\r'));
      return false;
    }
    const combo = IS_MAC ? e.metaKey && !e.ctrlKey : e.ctrlKey && e.shiftKey;
    if (!combo) return true;
    const key = e.key.toLowerCase();
    if (key === 'c') {
      const text = term.getSelection();
      if (text) void copyText(text);
      return false;
    }
    // Paste is deliberately *not* claimed here. Both spellings already reach
    // xterm's textarea as a native `paste` event, so the text lands either way —
    // and reading the clipboard ourselves needs a permission the webview does not
    // grant, which meant every paste worked and then toasted "this window is not
    // allowed to read the clipboard" on top of it.
    return true;
  });
  /* **No WebGL under WebKitGTK, and that is the whole of the rule.** Its WebGL
   * renderer garbles glyphs there: text arrives as noise and comes back only when
   * a scroll or a selection forces a full redraw, which is the canvas being
   * composited wrong rather than the buffer being wrong. Repainting after every
   * refit and dropping the addon on context loss both failed to fix it, so the
   * canvas goes and the DOM renderer draws real text, which cannot garble.
   *
   * Two engines get the fast path back:
   *
   * - **A browser tab** (`chrome === 'none'`), which is Chromium or Firefox.
   * - **macOS**, which is WKWebView and not WebKitGTK. The condition used to be
   *   `chrome` alone, so a Mac took the DOM renderer on the strength of a bug
   *   measured on Linux — and paid for it, because the DOM renderer's cost is
   *   visible cells times paint rate, a Retina panel composites four times the
   *   pixels, and Claude Code repaints its whole TUI frame per keystroke. That is
   *   the reported typing lag.
   *
   * **The macOS experiment was settled, and WKWebView does garble** (#8): on a
   * Retina Mac the agent pane's glyphs turn to noise, cell by cell, and the
   * trigger is a *second* terminal writing while the pane repaints — a drawer
   * shell running `git status` was enough. Worse than the WebKitGTK case, because
   * a scroll does not clean it up: the repaint comes from the same corrupted
   * atlas.
   *
   * **So macOS gets WebGL for the agent pane only.** That is the narrower of the
   * two fixes the report offered, and it is narrower in the direction that
   * matters: dropping `IS_MAC` outright would bring back the typing lag the flag
   * exists to avoid, on the very pane you type into. Keeping one live context per
   * window instead removes the trigger — a single terminal never garbled — and
   * `CLAUDE.md` already named "a context to the visible terminal only" as the
   * answer for a neighbouring case.
   *
   * A **browser tab keeps WebGL for every terminal**, deliberately: Chromium and
   * Firefox have no such fault, and a drawer shell streaming a build log is
   * exactly where the canvas earns its keep. The cost of the macOS rule is that
   * such a shell falls back to the DOM renderer there, which is the trade the
   * corruption forces.
   *
   * Not the *scrolling* complaint, which was the other suspect this was held
   * against: that turned out to be xterm damping sub-50px wheel deltas, measured
   * separately, and no renderer would have changed it. */
  const webglWanted = CHROME === 'none' || (IS_MAC && agentPane);
  // Named for the log line below: a bug report could not say which renderer it was
  // on, and on a packaged app there is no console to ask.
  const engine = CHROME === 'none' ? 'browser' : IS_MAC ? 'wkwebview' : 'webkitgtk';
  let renderer = 'dom';
  if (webglWanted) {
    try {
      const webgl = new WebglAddon.WebglAddon();
      // A lost context leaves the canvas frozen on whatever it last painted, and
      // nothing in xterm notices. Dropping the addon puts the DOM renderer back.
      webgl.onContextLoss?.(() => {
        note(`${target}: webgl context lost, falling back to the dom renderer`);
        webgl.dispose();
        repaintAll();
      });
      term.loadAddon(webgl);
      renderer = 'webgl';
    } catch (e) {
      // Software rendering is slower but correct; not worth failing over.
      note(`${target}: webgl refused (${reason(e)}), using the dom renderer`);
    }
  }
  note(`${target} renderer=${renderer} engine=${engine}`);

  /* **A slow trackpad drag scrolls an agent pane in jerks, and xterm's own wheel
   * maths is why.** With mouse reporting on — Claude Code sets `?1000h`,
   * `?1002h`, `?1003h`, `?1006h` and never leaves the normal screen — every
   * wheel event goes down the mouse-report path, and `consumeWheelEvent` does two
   * things to it:
   *
   *   `Math.abs(deltaY) < 50 && (r *= .3)`   — sub-50px events cut to 30%
   *   only whole lines pass; the rest is banked
   *
   * A mouse wheel reports line-mode deltas or pixel deltas over 100 and never
   * enters that branch. **A macOS trackpad reports small pixel deltas and always
   * does.** Measured against this same vendored build: at 1px per event, 5 of 300
   * reached the agent and 295 were dropped; the cliff sits exactly on the 50px
   * constant. A real slow drag has a 13px median, so every event of it is damped,
   * ~4.6 events per line moved. That is the pane sitting still and then jumping.
   *
   * The same path also sends exactly **one report per event** whatever the delta,
   * throwing away the line count it just computed — so a fast drag under-scrolls
   * per pixel of travel. Both defects are in the one place, so both are fixed
   * here: accumulate the real pixel deltas, undamped, and emit one report per
   * whole line, **one report per frame** — see `drainWheel`, which is where the
   * second half of that was measured and is the reason this is not a loop.
   *
   * `scrollSensitivity` is not the fix and is worth naming as a dead end: it
   * multiplies *before* the threshold test and the test reads the raw `deltaY`,
   * so a value that cancels the damping for a trackpad makes a mouse three times
   * too fast.
   *
   * **Agent panes only**, the same rule Shift+Enter above follows and for the
   * same reason: this writes a mouse report in the SGR encoding, which is right
   * because the agent asked for `?1006h`, and would be wrong for some other
   * program that enabled reporting in the default encoding. A drawer shell keeps
   * xterm's own behaviour. Two more ways out, both deliberate: `deltaMode !== 0`
   * is a line- or page-mode device, which was never damped, and `shiftKey` is
   * xterm's documented escape to the scrollback — `consumeWheelEvent` returns 0
   * on Shift, so that keeps working and is worth knowing about. */
  let wheelLines = 0;
  /** Whole lines owed to the agent, signed: negative is up, the sign the pixel
   *  delta already carries. Drained by `drainWheel`, one report per frame. */
  let owed = 0;
  /** The cell the last wheel event was over, carried so a paced report names the
   *  pane the pointer is actually on rather than the one it started on. */
  let owedCol = 1;
  let owedRow = 1;
  /** The pending `requestAnimationFrame`, 0 when nothing is scheduled. */
  let draining = 0;

  function drainWheel() {
    draining = 0;
    if (!owed) return;
    // 64 is wheel up, 65 is wheel down — the same codes xterm's own encoder
    // emits, in the same `ESC [ < btn ; col ; row M` shape.
    const button = owed < 0 ? 64 : 65;
    owed -= owed < 0 ? -1 : 1;
    // A wheel report is transient state, not typing: dropping it while the socket
    // is down is right, so this does not bank the way `sendInput` does.
    if (entry.sock && entry.sock.readyState === WebSocket.OPEN) {
      entry.sock.send(new TextEncoder().encode(`\x1b[<${button};${owedCol};${owedRow}M`));
    }
    // A frame is the pacing, because a frame is what the agent renders on and
    // what a real wheel's own events are spaced by.
    if (owed) draining = requestAnimationFrame(drainWheel);
  }

  term.attachCustomWheelEventHandler((/** @type {WheelEvent} */ ev) => {
    if (!agentPane || ev.shiftKey || ev.deltaMode !== 0) return true;
    // `modes` is public API. `any`/`drag` is `?1003h`/`?1002h`, which is what an
    // agent TUI sets; anything less capable is left alone rather than guessed at,
    // and `none` means xterm is about to scroll its own buffer, which is correct.
    const tracking = term.modes?.mouseTrackingMode;
    if (tracking !== 'any' && tracking !== 'drag') return true;

    const box = host.getBoundingClientRect();
    const cell = box.height / term.rows;
    if (!(cell > 0)) return true;
    /* **The scale goes on the pixel delta, before it becomes lines.** Which is the
       one thing `scrollSensitivity` gets wrong (see the dead end named above): it
       multiplies before a threshold test that reads the *raw* delta, so a value
       that suits a mouse breaks a trackpad. Here there is no threshold left to
       fool — the damping is gone — so a plain multiplier is honest, and at the
       default of 1 this line is what it always was.
       Why anyone would change it: macOS reports an accelerated wheel notch as a
       ~180px delta with `deltaMode === 0`, so it never takes the line-mode escape
       above, and at a ~15px cell that is about twelve lines for one notch.
       **A wheel's events only**, told apart by xterm's own 50px line: a trackpad
       drag is 1 to 13px an event, and scaling those too made a slow drag at the
       30% default bank for dozens of events before a single line moved. */
    const scale = Math.abs(ev.deltaY) >= 50 ? wheelScale : 1;
    wheelLines += (ev.deltaY * scale) / cell;
    // `trunc`, so the sign is kept and the remainder is banked rather than
    // rounded away. Banking is what makes a slow drag move at all: 0.7 of a line
    // is not nothing, it is the next event's head start.
    const lines = Math.trunc(wheelLines);
    // Nothing whole yet, but the event is ours: `false` stops xterm applying its
    // own damped version on top of what we have banked.
    if (!lines) return false;
    wheelLines -= lines;

    /* The cell under the pointer, 1-based, which is what the SGR form wants.
     * Derived from the host box rather than asked of xterm, which keeps its own
     * padding-aware version private. Close enough by construction: the agent uses
     * the report to decide *which pane* the wheel is over, and a cell either way
     * inside the right pane changes nothing. */
    const col = Math.min(term.cols, Math.max(1,
      Math.floor((ev.clientX - box.left) / (box.width / term.cols)) + 1));
    const row = Math.min(term.rows, Math.max(1,
      Math.floor((ev.clientY - box.top) / cell) + 1));
    /* **The owed lines are paced, never written as one burst**, and that is the
     * whole of the "scrolling is too slow" report (#42). Measured against Claude
     * Code itself, driving a real pty with a loaded transcript and reading the
     * screen back: two reports in **one write** move 4 rows, the same two spaced
     * a frame apart move **10**, and spaced 100ms apart they move 6. So the agent
     * coalesces what arrives together — a burst is the *worst* way to spend the
     * reports, and it was what this handler did. One macOS notch is a ~180px
     * delta, which is ~9 lines, which went out as nine reports in one `send` and
     * arrived as about eleven rows instead of forty-five.
     *
     * So the lines are owed rather than sent, and one report leaves per frame.
     * The first leaves now, so a single notch has no added latency. */
    owedCol = col;
    owedRow = row;
    // A reversal is a correction, not a queue to finish: whatever is still owed
    // in the old direction would scroll against the hand that just turned round.
    if (owed && (owed < 0) !== (lines < 0)) owed = 0;
    // A fling can bank a lot of lines. Capped at a page, because past that the
    // pane keeps travelling after the hand has stopped, and nobody asked to go
    // further than one screen for one gesture.
    owed = Math.max(-term.rows, Math.min(term.rows, owed + lines));
    if (!draining) drainWheel();
    return false;
  });

  term.onData((/** @type {string} */ d) => sendInput(entry, new TextEncoder().encode(d)));

  /* **The checkout is taken here, at open, and never read from a global again.**
     `connect` is also the reconnect path, so a socket that read "the checkout you
     are in now" would re-aim itself at whichever checkout you happened to be
     looking at when the network blipped — and never heal, because nothing
     re-opens a terminal that is working.
     That freezes *which* checkout, which is right. It must not freeze **where**
     that checkout is — see `address` below. */
  terms.set(key, entry);
  connect(entry, target);
  return entry;
}

/** Where this entry's checkout is *now*, rather than where it was when it opened.
 *
 *  **A checkout's identity is its path; its address is not.** A daemon that dies
 *  and starts again keeps the path and gets a **new port and a new token** — so a
 *  reconnect built from the row captured at open dials a port nothing is listening
 *  on, every backoff, for the life of the page. The pane then says `reconnecting…`
 *  for ever while the rail draws that checkout as live, and only clicking a
 *  different session heals it, because that opens a fresh entry.
 *
 *  `app.js`'s `connect` already carries this fix for the events socket, with the
 *  same reasoning and the same symptom; the pty socket was missed. Found by
 *  recording `tools/demo.mjs --revive`, which kills a checkout's daemon and waits
 *  for the board to come back.
 *
 *  Falls back to the captured row when the path is gone from `CHECKOUTS` — a
 *  checkout that was closed has nothing to re-aim at, and the socket is about to
 *  be disposed anyway.
 */
function address(/** @type {import('./core.js').TermEntry} */ entry) {
  return CHECKOUTS.find((c) => c.path === entry.checkout.path) ?? entry.checkout;
}

/** Open (or reopen) the pty socket for an entry, replaying the daemon buffer.
 *
 *  Split out of `openTerm` so a dropped socket can be replaced in place. The pty
 *  survives on the daemon — `ws.rs` detaches the client, never the process — and a
 *  reattach costs one ring-buffer replay and lands the pane where it was. Without
 *  a reconnect a closed socket stayed closed, and every keystroke took the false
 *  branch and vanished while the cursor kept blinking on xterm's own buffer (#7). */
function connect(/** @type {import('./core.js').TermEntry} */ entry, /** @type {string} */ target) {
  const { wsBase, token } = address(entry);
  const sock = new WebSocket(
    `${wsBase}/ws/pty?token=${encodeURIComponent(token)}&target=${encodeURIComponent(target)}`
  );
  sock.binaryType = 'arraybuffer';
  entry.sock = sock;

  sock.onopen = () => {
    // Back to healthy: clear the backoff and the "reconnecting" mark, then flush
    // anything typed while the socket was down.
    entry.backoff = 0;
    entry.exited = false;
    setBadge(entry, 'starting');
    // A reattach replays the *whole* ring buffer, exactly as a first attach does —
    // but this terminal already holds the previous buffer, so writing the replay on
    // top would show the scrollback twice. Clear it before the replay lands, so a
    // reconnect reconstructs the pane rather than doubling it. Not on the first
    // open: xterm is empty there, and resetting before the snapshot arrives would
    // flash. Consumed by `writeChunk` at the first write or queue-flush after this.
    if (entry.everOpened) entry.needsReset = true;
    entry.everOpened = true;
    // The centre pane's two halves, and they fail separately: `attach` is the
    // pty being there at all, `paint` is the daemon's replay arriving. A gap
    // between them is the ring buffer being written into a DOM renderer; a long
    // `attach` is the session not having been spawned yet.
    mark('attach');
    // A fresh socket knows nothing about the size, whatever the last one was told.
    entry.sent = null;
    entry.box = null;
    resize(entry);
    flushInput(entry);
    // A session you just created is selected before there is anything to type
    // into, so the focus `select` asked for landed on nothing. Take it once the
    // pty is actually attached, but only if this is still the session you are
    // in, or a slow one would steal the keyboard back later — and never out of a
    // box you are typing in, which is how a rename in the rail lost the keyboard
    // mid-word and committed what had been typed so far.
    if (selected && terms.get(termKey(entry.checkout, `session:${selected}`)) === entry
        && !typingElsewhere() && !tabOver()) {
      try {
        entry.term.focus();
      } catch (e) { /* disposed while the socket was opening */ }
    }
  };
  sock.onmessage = (ev) => {
    const chunk = typeof ev.data === 'string' ? ev.data : new Uint8Array(ev.data);
    /* A terminal nobody is looking at is not written to, it is queued. `hidden`
       is `display:none`, which parks the *renderer* — it does not stop `write`,
       and on WebKit parsing into an unpainted buffer is worse than into a painted
       one: measured at 8 terminals of 140x40, seven hidden cost 172-188 ms a frame
       against 37-41 with all eight visible. That is the late echo when you type,
       because the keystroke's round trip waits behind the main thread.

       The socket stays open, so nothing is renegotiated and the pty is never
       detached; only the parse moves to the moment the pane is looked at. */
    if (entry.host.hidden) return queueChunk(entry, chunk);
    writeChunk(entry, chunk);
    mark('paint');
    reportBoot();
  };
  sock.onclose = (/** @type {CloseEvent} */ ev) => {
    // A deliberate teardown, or a session that has left the snapshot: `closeTerm`
    // disposes the entry, so reconnecting here would race it into reattaching a pty
    // that is gone — `resolve` would 404 and this would just flap.
    if (entry.closed || terms.get(entry.key) !== entry) return;
    /* **The process ended, so there is nothing to reattach to** (#32). Typing
       `exit` in a shell closed the socket like any other drop, and the pane then
       retried for the life of the page — every attempt against a pty the daemon had
       already reaped. `ws.rs` says which of the two happened, with a close code in
       the application range, and only that code stops the backoff: a blip, a sleep
       and a daemon restart all still heal themselves, which is what #7 needs.

       The scrollback stays. The shell's last words are usually why you are looking
       at it, and the drawer keeps the tab with its exit code beside them. */
    if (ev.code === PTY_EXITED) {
      entry.exited = true;
      setBadge(entry, 'exited');
      return;
    }
    // Mark the pane so a deaf terminal is not silent, then reconnect with backoff
    // the way the events socket does. The replay makes a reattach indistinguishable
    // from a first attach, so the pane heals itself on wake from sleep or a blip.
    setBadge(entry, 'reconnecting');
    const wait = Math.min(600 * 2 ** (entry.backoff || 0), 10000);
    entry.backoff = (entry.backoff || 0) + 1;
    entry.reconnectTimer = setTimeout(() => {
      entry.reconnectTimer = undefined;
      if (!entry.closed && terms.get(entry.key) === entry) connect(entry, target);
    }, wait);
  };
}

/** The close code `ws.rs` sends when the pty's process ended, not the connection.
 *
 *  Kept in step with `PTY_EXITED` in `crates/orchd-serve/src/ws.rs`. Two copies of
 *  one number, and the e2e flow drives a real shell to `exit` and asserts the code
 *  it receives — so the pair cannot drift without a red run.
 */
const PTY_EXITED = 4000;

/** How much typed input to bank while the pty socket is down, before dropping it.
 *
 *  A dropped keystroke under a blinking cursor is the worst of the outcomes in #7:
 *  the pane looks alive and silently eats what you type. Banking is bounded by
 *  human typing speed in the reconnect window, which is tiny — but a paste can be
 *  large, so cap it and let the `.detached` mark stand rather than grow forever. */
const INPUT_BUDGET = 1 << 16; // 64 KB

/** Show the pane's pty status, or hide it once the pty is live.
 *
 *  `'starting'` before the first attach, `'reconnecting'` after an open socket
 *  drops, `null` when it is carrying output. One pill for both, the connbar's, so
 *  a pane that is not live never reads as one that is. */
const BADGE = {
  // Not "closed": the pane still holds everything the process printed, and the
  // word people look for after typing `exit` is the one the shell itself uses.
  exited: 'exited',
  connecting: 'connecting…',
  starting: 'starting…',
  reconnecting: 'reconnecting…',
};

function setBadge(/** @type {import('./core.js').TermEntry} */ entry, /** @type {'connecting' | 'starting' | 'reconnecting' | 'exited' | null} */ state) {
  const b = entry.badge;
  if (!b) return;
  /* **Nothing to blink at while nothing is attached.** A cursor on an empty pane
     reads as a live prompt ignoring what you type, which is the opposite of what
     it is. Hidden through the theme rather than a CSS rule, because the DOM and
     the WebGL renderer draw the cursor in different places and the option is the
     one lever that reaches both. **The picked scheme, not a palette of its own**:
     this used to set a fixed one, so the first attach put every terminal back on
     the default colours whatever settings said. */
  const colours = termColours(theme, theme.term);
  entry.term.options.theme = state ? { ...colours, cursor: colours.background } : colours;
  if (!state) { b.hidden = true; return; }
  /* Middle of the pane while it is empty, corner once there is scrollback under
     it. `connecting` and `starting` are both "nothing here yet"; `reconnecting`
     and `exited` are both "this text is no longer live", and covering that text to
     say so would be taking away the thing being talked about. */
  b.classList.toggle('mid', state !== 'reconnecting' && state !== 'exited');
  const t = b.querySelector('.term-badge-t');
  if (t) t.textContent = (state && BADGE[state]) || BADGE.connecting;
  b.hidden = false;
}

/** Send a keystroke, or bank it if the socket is down so nothing is lost silently. */
function sendInput(/** @type {import('./core.js').TermEntry} */ entry, /** @type {Uint8Array} */ bytes) {
  if (entry.sock && entry.sock.readyState === WebSocket.OPEN) {
    entry.sock.send(bytes);
    return;
  }
  // Over budget: drop, and leave the mark up — a truncated command replayed is
  // worse than one the user retypes against a pane that says it was not live.
  if (entry.pendingBytes + bytes.byteLength > INPUT_BUDGET) return;
  entry.pending.push(bytes);
  entry.pendingBytes += bytes.byteLength;
}

/** Replay everything typed while the socket was down, in order. */
function flushInput(/** @type {import('./core.js').TermEntry} */ entry) {
  const pending = entry.pending;
  entry.pending = [];
  entry.pendingBytes = 0;
  if (!pending?.length || entry.sock?.readyState !== WebSocket.OPEN) return;
  for (const b of pending) entry.sock.send(b);
}

/** How much a hidden terminal may bank before the oldest of it is dropped.
 *
 *  Generous, because dropping is a real loss: unlike a reattach, nothing replays
 *  this. Bounded, because a build watcher left hidden overnight would otherwise
 *  hold everything it ever printed. Beyond this xterm would have thrown it away
 *  anyway — `scrollback: 2000` at 140 columns is about 280 KB of text — so the
 *  cap only discards what the terminal itself would not have kept.
 */
const HIDDEN_BUDGET = 1 << 20;

/** Bank a chunk for a terminal that is not being looked at. */
function queueChunk(/** @type {import('./core.js').TermEntry} */ entry, /** @type {string | Uint8Array} */ chunk) {
  if (!entry.queued) { entry.queued = []; entry.queuedBytes = 0; }
  entry.queued.push(chunk);
  entry.queuedBytes += typeof chunk === 'string' ? chunk.length : chunk.byteLength;
  while (entry.queuedBytes > HIDDEN_BUDGET && entry.queued.length > 1) {
    const old = entry.queued.shift();
    if (old === undefined) break;
    entry.queuedBytes -= typeof old === 'string' ? old.length : old.byteLength;
  }
}

/** Write what arrived while this terminal was hidden, in the order it arrived. */
function flushQueued(/** @type {import('./core.js').TermEntry} */ entry) {
  if (!entry.queued?.length) return;
  const queued = entry.queued;
  entry.queued = [];
  entry.queuedBytes = 0;
  for (const chunk of queued) writeChunk(entry, chunk);
}

/** Write a chunk, first clearing the terminal once if a reconnect is about to
 *  replay the whole buffer on top of the old one. Both the live and the
 *  hidden-then-flushed paths go through here so the reset happens exactly once,
 *  before the replay, whichever arrives first. */
function writeChunk(/** @type {import('./core.js').TermEntry} */ entry, /** @type {string | Uint8Array} */ chunk) {
  if (entry.needsReset) { entry.needsReset = false; entry.term.reset(); }
  /* The callback, not the call: xterm parses asynchronously, so the buffer holds
     nothing yet on the line after `write`. */
  entry.term.write(chunk, () => {
    if (entry.closed || !entry.badge || entry.badge.hidden) return;
    if (somethingOnScreen(entry.term)) setBadge(entry, null);
  });
}

/** Is there anything readable on the pane, as opposed to bytes having arrived?
 *
 *  **The pill used to come down on the first message**, which is the same mistake
 *  as taking it down when the socket opened, one layer in: a resuming agent's
 *  first bytes are terminal setup — alt screen, clear, cursor moves — and they
 *  land in milliseconds, seconds before Claude Code draws anything. So the pill
 *  flashed and the pane sat blank for exactly the wait it exists to explain.
 *
 *  The viewport rather than the whole buffer, because that is what the pane shows,
 *  and only while the pill is up, so the cost is bounded to the wait itself. */
function somethingOnScreen(/** @type {any} */ term) {
  const buf = term.buffer.active;
  for (let i = 0; i < term.rows; i++) {
    const line = buf.getLine(buf.viewportY + i);
    if (line && line.translateToString(true).trim()) return true;
  }
  return false;
}

/* `force` re-states the geometry even when nothing here has moved.
 *
 * **A pty has one size and any number of clients, so the last one to speak wins
 * and the others are never told.** `mise run shot` drives the real SPA in a
 * headless browser, so a screenshot fitted a live session to a 1440x900 viewport
 * and left it there: the agent pane in the window went on painting at about half
 * its width and height, with nothing in the app aware of it. The caches below are
 * what made it permanent — the host box had not moved and the geometry matched
 * what this client last sent, so every later refit returned at the first line.
 *
 * There is no message that says "somebody else resized this", and adding one
 * would make the losers fight over the size. So the rule is instead: the client
 * you are looking at re-states its own geometry when you come back to it (window
 * focus, and switching to the pane). A same-size resize is a no-op in the daemon
 * — `PtyHandle::resize` says why — so re-stating costs nothing when nothing
 * drifted. */
function resize(/** @type {import('./core.js').TermEntry} */ entry, /** @type {boolean | undefined} */ force) {
  if (!entry || entry.host.hidden) return;
  // Nothing moved, nothing to do. Without this a repeated observation refits at
  // the same size, and a box whose width lands between two whole cells can flip
  // the answer back and forth — which reads as the terminal resizing itself.
  const box = entry.host.getBoundingClientRect();
  const seen = `${Math.round(box.width)}x${Math.round(box.height)}`;
  if (entry.box === seen && !force) return;
  // A host that is visible but not laid out yet measures as nothing, and fitting
  // to that hands the pty a couple of columns. The TUI on the other end redraws
  // itself to fit and its previous frame is gone, so the pane comes back shrunk
  // and full of the wreckage of the old one. There is no useful terminal this
  // small, so wait for a real box instead.
  if (box.width < 80 || box.height < 40) return;
  entry.box = seen;
  try {
    entry.fit.fit();
  } catch (e) {
    return;
  }
  // The canvas was just resized under the renderer. On WebKitGTK that is where
  // the glyphs come back as garbage that a scroll or a selection cleans up: the
  // buffer is right and the paint is not, so ask for the paint.
  repaint(entry);
  const { rows, cols } = entry.term;
  // Only tell the pty when the geometry actually moved. That makes a refit
  // idempotent, which is what lets the observer below fire as often as it likes
  // instead of costing a resize message per frame of a drag.
  if (entry.sent && entry.sent.rows === rows && entry.sent.cols === cols && !force) return;
  entry.sent = { rows, cols };
  // An observer never reshapes the session it is watching: see `OBSERVE`.
  if (OBSERVE) return;
  if (entry.sock?.readyState === WebSocket.OPEN) {
    entry.sock.send(JSON.stringify({ type: 'resize', rows, cols }));
  }
}

/** Redraw a terminal from its buffer, glyph atlas and all.
 *
 *  Dropping the atlas is the half that matters after a resize or a spell hidden:
 *  it is the piece that survives the canvas being sized to something else, and
 *  it is what the leftover garbage is made of. */
function repaint(/** @type {import('./core.js').TermEntry} */ entry) {
  requestAnimationFrame(() => {
    try {
      entry.term.clearTextureAtlas?.();
      entry.term.refresh(0, Math.max(0, entry.term.rows - 1));
    } catch (e) { /* a disposed terminal has nothing to refresh */ }
  });
}

/** Reattach a pane whose process ended, now that its session runs again (#35).
 *
 *  **A restart keeps the id**, so the new pty answers to the key the old one had,
 *  and a pane that stopped at `exited` would otherwise sit on the old scrollback
 *  while the new `claude --resume` ran with nothing showing it. The daemon cannot
 *  do this on its own: when the old process ends the new one is usually not
 *  spawned yet, so the socket cannot tell a respawn from a real exit. The snapshot
 *  can, a moment later — `alive` is the pty the record holds *now*.
 *
 *  In place rather than closed and reopened: the entry keeps its host and its
 *  place in the drawer, and the reattach replays over a reset like any other. */
function reviveTerm(/** @type {import('../serve').Checkout} */ checkout, /** @type {string} */ target) {
  const entry = terms.get(termKey(checkout, target));
  if (!entry || entry.closed) return;
  // Or waiting out the backoff, which can be ten seconds after the pty is back.
  if (!entry.exited && !entry.reconnectTimer) return;
  clearTimeout(entry.reconnectTimer);
  entry.reconnectTimer = undefined;
  entry.exited = false;
  setBadge(entry, 'reconnecting');
  connect(entry, target);
}

function closeTerm(/** @type {import('../serve').Checkout} */ checkout, /** @type {string} */ target) {
  const entry = terms.get(termKey(checkout, target));
  if (!entry) return;
  // Mark it torn down before closing, so the socket's `onclose` does not read a
  // deliberate close as a drop and schedule a reconnect against a gone pty.
  entry.closed = true;
  if (entry.reconnectTimer) clearTimeout(entry.reconnectTimer);
  try { entry.sock?.close(); } catch (e) { /* already gone */ }
  entry.host.remove();
  terms.delete(entry.key);
  /* **Two frames late, because xterm 6 throws otherwise.** A focused terminal
     always has a refresh queued (the cursor blinks), and disposing under it makes
     the viewport's sync read a renderer that is gone. Closing from the keyboard
     (⌘W) is exactly a close with the terminal focused.

     **And every terminal left is repainted after it.** WebGL terminals share one
     glyph atlas, and disposing one left the others drawing from a dropped one:
     closing a drawer tab (the restart button does) garbled the agent pane until
     something resized it. That is every terminal in a browser tab, and the
     macOS agent pane in the app. */
  requestAnimationFrame(() => requestAnimationFrame(() => {
    entry.term.dispose();
    repaintAll();
  }));
}

/** Repaint every terminal, after a WebGL renderer was dropped: they share one
 *  glyph atlas, and the ones left drew from the dropped one. */
function repaintAll() {
  for (const e of terms.values()) repaint(e);
}

/** Tab switch replays the daemon buffer; it never respawns (§9).
 *
 *  @param {import('./core.js').Target | null} checkout
 *  @param {string | null} target
 *  @param {HTMLElement} parent
 */
function showTerm(checkout, target, parent) {
  const key = checkout && target ? termKey(checkout, target) : null;
  const entry = checkout && target ? openTerm(checkout, target, parent) : null;
  for (const [held, e] of terms) {
    if (e.host.parentElement !== parent) continue;
    e.host.hidden = held !== key;
    // Everything that arrived while it was away, before the repaint below asks
    // xterm what it holds.
    if (!e.host.hidden) flushQueued(e);
  }
  // Only the centre pane owns the empty state. Without this guard, every
  // drawer render un-hides it and "No session selected" sits on top of a
  // perfectly working terminal.
  if (parent === $('termwrap')) $('termempty').hidden = !!key;
  if (entry) {
    requestAnimationFrame(() => {
      // Forced: switching to a pane is one of the two moments this client takes
      // the geometry back off whoever changed it last.
      resize(entry, true);
      // A hidden xterm has no dimensions, so its renderer parks; coming back
      // does not always repaint what is already in the buffer, which is the
      // black pane you get from switching sessions quickly. Ask for the redraw
      // rather than hope for one.
      repaint(entry);
    });
  }
  return entry;
}

/** Re-fit every attached terminal. Lives with the terminals rather than with the
 *  zoom control, which is what stopped the two depending on each other. */
function refit(/** @type {boolean | undefined} */ force) {
  for (const entry of terms.values()) resize(entry, force);
}

/** Repaint every terminal in the theme's colours, font and size.
 *
 *  **`refit(true)`, and the `true` is the whole point.** `resize` returns early
 *  when the host's box has not moved, and a font change does not move it — the
 *  host is `position:absolute;inset:0`. So an unforced refit is a no-op, the cell
 *  metrics change, and the pty is told a column count that no longer matches what
 *  is drawn. The branch this comes from called the unforced one under a comment
 *  describing exactly that bug.
 */
function applyTermTheme() {
  const px = termFontSize();
  const colours = termColours(theme, theme.term);
  const family = fontStack('mono');
  for (const entry of terms.values()) {
    entry.term.options.theme = colours;
    entry.term.options.fontFamily = family;
    entry.term.options.fontSize = px;
  }
  refit(true);
}

/** What a pane is showing, as text somebody could read: the selection if there is
 *  one, else the last `lines` non-empty rows.
 *
 *  **Read out of xterm rather than out of the daemon's ring buffer**, for two
 *  reasons that point the same way. The useful payload is usually a *selection*,
 *  and only the pane knows what you highlighted. And xterm has already parsed the
 *  stream, so what it holds is text — no escape sequences, no half-written line,
 *  no cursor moves to strip.
 *
 *  `null` when the pane is not attached or holds nothing. Blank rows are dropped
 *  from the tail because a watcher that has been idle leaves the screen padded,
 *  and 50 rows of nothing is not what you meant to send.
 */
function readTerm(/** @type {import('../serve').Checkout} */ checkout, /** @type {string} */ target, lines = 50) {
  const entry = terms.get(termKey(checkout, target));
  if (!entry) return null;
  const picked = entry.term.getSelection();
  if (picked && picked.trim()) return picked.replace(/\s+$/, '');
  const buf = entry.term.buffer.active;
  const out = [];
  // Backwards from the last row, so the *end* of the output is what survives the
  // bound — a build error is at the bottom.
  for (let y = buf.length - 1; y >= 0 && out.length < lines; y--) {
    const row = buf.getLine(y);
    if (!row) continue;
    const text = row.translateToString(true).replace(/\s+$/, '');
    if (!text && !out.length) continue;   // trailing blanks, not content
    out.push(text);
  }
  const text = out.reverse().join('\n').replace(/^\n+|\n+$/g, '');
  return text || null;
}

/** Whether this pane has a selection, which is what the menu's wording turns on. */
function hasSelection(/** @type {import('../serve').Checkout} */ checkout, /** @type {string} */ target) {
  const entry = terms.get(termKey(checkout, target));
  return !!entry && !!entry.term.getSelection().trim();
}

/** Give the keyboard to the selected session's terminal, when it has one. */
/** Count each character's cells the way the agents in it do.
 *
 *  **xterm's own table is Unicode 6, where `❓` is one cell.** Claude Code lays its
 *  screen out with `string-width` and Codex with ratatui's `unicode-width`, and both
 *  say two, as does every terminal people resume these sessions in. So each redraw
 *  of a line that starts with one landed a cell off from where xterm had the line,
 *  and left a stray character behind (#65). The graphemes addon is the only one of
 *  xterm's that also counts an emoji plus its selector (`➡️`) as two, which both
 *  agents do; it is marked experimental, and `page-check` asserts the widths it
 *  gives, so an upgrade that changes them fails there rather than in a pane.
 *
 *  Exported for that check. A refusal leaves xterm's own table, which is worse
 *  and still works.
 *
 *  @param {any} term */
export function widen(term) {
  try {
    term.loadAddon(new UnicodeGraphemesAddon.UnicodeGraphemesAddon());
  } catch (e) {
    note(`unicode widths refused (${reason(e)}), using xterm's own`);
  }
}

export function focusSelected(/** @type {import('../serve').Checkout} */ checkout) {
  const tab = tabOver();
  if (tab) {
    tab.focus({ preventScroll: true });
    return;
  }
  const entry = selected ? terms.get(termKey(checkout, `session:${selected}`)) : null;
  if (!entry || entry.closed) return;
  try {
    entry.term.focus();
  } catch (e) { /* disposed meanwhile */ }
}

/** Type text into a pane as one paste, the way a terminal takes a dropped file.
 *  False when the pane is not open. */
function pasteInto(/** @type {import('../serve').Checkout} */ checkout, /** @type {string} */ target, /** @type {string} */ text) {
  const entry = terms.get(termKey(checkout, target));
  if (!entry || entry.closed) return false;
  entry.term.paste(text);
  entry.term.focus();
  return true;
}

export {
  pasteInto, showTerm as show, closeTerm as close, reviveTerm as revive, refit, applyTermTheme, readTerm,
  hasSelection,
};
