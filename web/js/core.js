// The primitives every part of the SPA needs: the daemon's token, the two fetch
// wrappers, the DOM shorthands, and the snapshot itself.
//
// Extracted first because a module can only import from another module — a leaf
// like the review queue cannot be pulled out until the trunk it reaches for is
// importable. Everything here was already shared; the difference is that reaching
// for it now has to be written down.
//
// **It imports nothing of the SPA's**, and that is what a floor means: every pane
// imports this, so anything here that only two panes want is a pane's worth of
// code every pane pays for. The theme went out for exactly that reason.

/** @type {import("../snapshot").Snapshot} */
export let snap = /** @type {any} */ ({ workspaces: [], sessions: [] });

/* When the snapshot the current numbers came from landed. Durations are computed
 * server-side as the snapshot is built, so rendering them raw freezes the clock
 * between events: a session waiting on a permission prompt sat at "0s" until
 * something unrelated pushed a snapshot, then jumped to "1m". The rail redraws
 * every second; this is what makes those seconds mean anything. */
let snapAt = Date.now();

/** Every checkout's latest snapshot, keyed on its path.
 *
 *  The rail reads all of them; every other pane reads [`snap`], which is whichever
 *  one belongs to the checkout you are in. Private, because a reader that reached
 *  in here by path would be the second way of asking "which checkout" — and
 *  [`active`] is the first.
 *
 *  @type {Map<string, import("../snapshot").Snapshot>}
 */
const snaps = new Map();

/** One checkout's snapshot, for the rail, which composes all of them.
 *
 *  @param {string} path
 */
export function snapshotOf(path) {
  return snaps.get(path) ?? null;
}

/** What a checkout works on, as the lines a tooltip shows.
 *
 *  **The repository moved out of the top bar and onto the rail**, where the thing it
 *  describes already has a row. The strip used to carry it because it used to be a
 *  switcher; once the rail listed every open project, the line was a second copy of
 *  a name the rail was already showing, sitting where the app's own mark belongs.
 *
 *  Upstream and fork are both named rather than collapsed: PRs are opened against
 *  upstream while branches live on the fork, so one path cannot stand for the pair.
 *  The checkout's own path is last, because it is the answer to a different question
 *  — which folder — and that is the one this used to answer alone.
 *
 *  @param {Target} c
 */
export function repoSummary(c) {
  const repos = snapshotOf(c.path)?.repos;
  const lines = [];
  if (repos?.upstream) lines.push(repos.upstream);
  // Only when it is a different repository. A checkout with no fork layout reports
  // the same name twice, and "example/app / fork example/app" reads as a fork of
  // itself rather than as the ordinary case it is.
  if (repos?.fork && repos.fork !== repos.upstream) lines.push(`fork ${repos.fork}`);
  if (c.path) lines.push(c.path);
  return lines.join('\n');
}

/** Take a new snapshot for one checkout.
 *
 *  **The only writer of `snap`**, together with [`adopt`] which it calls: `snap`
 *  and the clock it is measured against have to move together or every duration
 *  freezes, and a second writer is how they come apart.
 *
 *  `snap` is a live binding — importers see this assignment without re-importing,
 *  which is what lets a hundred readers keep saying `snap.x`.
 *
 *  @param {Target} checkout
 *  @param {import("../snapshot").Snapshot} next
 */
export function receive(checkout, next) {
  const now = Date.now();
  arrived.set(next, now);
  for (const s of next.sessions ?? []) arrived.set(s, now);
  snaps.set(checkout.path, next);
  adopt();
  if (landing?.path === checkout.path && hasSession(landing.path, landing.id)) landing.done();
}

/* **When each snapshot landed, and each session row with it.** The rail draws
   every checkout's sessions, each snapshot arriving on its own socket, and one
   `snapAt` for all of them read a quiet checkout's waiting time against the
   arrival of a busy one: activating a row rebuilt it, and its clock jumped. */
/** @type {WeakMap<object, number>} */
const arrived = new WeakMap();

/** Point `snap` at the active checkout's snapshot.
 *
 *  Called whenever either half could have moved: a snapshot landed, or the
 *  selection moved to another checkout. Private, because every caller is in here:
 *  an exported one would be a second way to move `snap`, which is the thing this
 *  function exists to prevent. Idempotent, and cheap — a map read and two
 *  assignments.
 */
function adopt() {
  const next = snaps.get(activeCheckout().path);
  if (!next) return;
  snap = next;
  snapAt = arrived.get(next) ?? Date.now();
}

const sinceSnap = (/** @type {number | null | undefined} */ ms, /** @type {object | undefined} */ from) =>
  (ms == null ? null : ms + (Date.now() - ((from && arrived.get(from)) ?? snapAt)));

/** A live age, formatted — the same number [`clock`] would tick, said once.
 *
 *  For a tooltip rather than a row: the creation age left the rail (#37) because
 *  two clocks on one row is one too many, and this is where it went. Not ticked,
 *  because nothing re-renders a tooltip while it is open — and the rail rebuilds
 *  often enough that the string is never far off.
 */
export const ageLabel = (/** @type {number | null | undefined} */ ms) => duration(sinceSnap(ms));

/** The PR whose head ref this workspace holds, if any. */
export function prForWorkspace(/** @type {string | null} */ wsId) {
  return (snap.prs || []).find((p) => p.workspace === wsId) || null;
}

/* Which session the centre pane is showing. Owned here because the rail picks it
 * and the terminals and the render both react — leaving the state in `app.js`
 * meant the rail had to reach back into the module that renders it. */
/** @type {string | null} */
export let selected = null;

/** @type {((id: string | null, auto: boolean) => void)[]} */
const selectionListeners = [];
export function onSelection(/** @type {(id: string | null, auto: boolean) => void} */ fn) { selectionListeners.push(fn); }

/* The sessions you were on, for the mouse's back and forward buttons. Ids only:
   a session that ended since is skipped when the walk reaches it, rather than
   pruned on every snapshot. */
const TRAIL_MAX = 50;
/** @type {{ back: string[], forward: string[] }} */
const trail = { back: [], forward: [] };
/** @type {string | null} */
let lastShown = null;
/** Set while a step is selecting, so the step does not push itself. */
let walking = false;

/** Pick a session. What *happens* next is whoever registered's business.
 *
 *  `auto` marks the pick the app made for you, which is what the snapshot does
 *  when the session you were on ends. A listener that reads that as a gesture is
 *  reacting to a session finishing, so anything standing down on "you went
 *  somewhere else" has to be able to tell the two apart. */
export function setSelected(/** @type {string | null} */ id, auto = false) {
  // Picking a session while a worktree is being cut is not cancelling the cut; it
  // is saying the pane is about something else now. `auto` is excluded because the
  // pick the app makes for you when a session ends is not that statement.
  if (id && !auto) {
    startingWatched = false;
    // Another session is a different place to be; the one you were on is not.
    if (id !== selected) startingFollow = false;
  }
  /* The way back. Every move counts, the app's own picks too: a session you just
     created lands as an `auto` pick, and back from it should be where you were.
     Measured against the last session shown rather than `selected`, so passing
     through nothing (a session ending) still leaves the one before on the trail. */
  if (id && lastShown && id !== lastShown && !walking) {
    trail.back.push(lastShown);
    if (trail.back.length > TRAIL_MAX) trail.back.shift();
    trail.forward.length = 0;
  }
  if (id) lastShown = id;
  selected = id;
  // Picking a session is also saying which checkout you are in, which is what
  // holds the pane still when that session ends.
  if (id) lastCheckout = checkoutOf(id)?.path ?? lastCheckout;
  // The checkout is derived from this, so `snap` moves with it — before the
  // listeners run, since every one of them reads the snapshot to decide what the
  // new selection means.
  adopt();
  for (const fn of selectionListeners) fn(id, auto);
}

/** Step back (`-1`) or forward (`1`) through the sessions you were on.
 *
 *  Skips a session that is gone or archived, which the snapshot handler would
 *  drop straight after selecting it. False when there was nowhere to go. */
export function walkSessions(/** @type {-1 | 1} */ step) {
  const [from, to] = step < 0 ? [trail.back, trail.forward] : [trail.forward, trail.back];
  const live = (/** @type {string} */ id) => everySession().some((r) => r.session.id === id && !isArchived(r.session));
  let next = from.pop();
  while (next !== undefined && (next === lastShown || !live(next))) next = from.pop();
  if (next === undefined) return false;
  if (lastShown) to.push(lastShown);
  walking = true;
  try {
    setSelected(next);
  } finally {
    walking = false;
  }
  return true;
}

/** One checkout: what the host said about it, and how to reach its daemon.
 *
 *  The host's own `Checkout` plus the two strings a fetch needs. Named rather
 *  than three loose globals because there is one of these per checkout, and every
 *  call has to say which one it is for — `call` and `get` are the shorthand for
 *  "the active one" and nothing else may assume there is only one.
 *
 *  @typedef {import("../serve").Checkout & { base: string, wsBase: string }} Target
 */

/** Anything a fetch can be aimed at: a checkout's daemon, or the host.
 *
 *  Narrower than [`Target`] on purpose. The host is not a checkout — it has no
 *  path, no repository and no daemon — so typing it as one would be a lie the
 *  checker then enforces everywhere.
 *
 *  @typedef {{ base: string, token: string }} Endpoint
 */

/** Where a checkout's daemon answers.
 *
 *  `base` is empty for a daemon on the page's own origin, not `location.origin`,
 *  so its fetches stay relative and a request cannot be sent to a spelling of this
 *  origin the guard would refuse: `api::guard` matches the `Host` header against
 *  `127.0.0.1:<port>` or `localhost:<port>` exactly, and those two are not
 *  interchangeable. That is the solo `orchd` case, where one process serves the
 *  page and manages the checkout.
 *
 *  A different port is the host-and-child shape: the page comes from the host and
 *  every call is aimed at the daemon that manages *that* checkout. The Host header
 *  then names the child's port, which is what the child's guard wants, and the
 *  Origin is the host's — the one extra string the child accepts, handed to it on
 *  its argv.
 *
 *  @param {import("../serve").Checkout} c
 *  @returns {Target}
 */
function reachable(c) {
  const sameOrigin = String(c.port) === location.port;
  const authority = sameOrigin ? location.host : `127.0.0.1:${c.port}`;
  return { ...c, base: sameOrigin ? '' : `http://${authority}`, wsBase: `ws://${authority}` };
}

/** Every open checkout, as the host substituted them into the page.
 *
 *  Substituted rather than fetched, because a page cannot ask for a token it has
 *  not been given — the same reason `GET /` has never been token-gated.
 *
 *  **A `let`, because the set changes while the page is open.** An add, a close
 *  and a daemon that died are all the host telling the page something the
 *  substitution could not know, and a page that reloaded to learn it would take
 *  every terminal down with it.
 *
 *  @type {Target[]}
 */
export let CHECKOUTS = (window.__ORCH__.checkouts ?? []).map(reachable);

/** Replace the checkout list with what the host now says.
 *
 *  One writer, so a row and the socket aimed at it cannot disagree. The caller
 *  reconciles the sockets; this only moves the list.
 *
 *  @param {import("../serve").Checkout[]} next
 */
export function setCheckouts(next) {
  CHECKOUTS = next.map(reachable);
}

/** The fallback target for a page served with no checkout list.
 *
 *  One entry on this origin with the page's own token, which is the host's — the
 *  same value a solo `orchd` gives both. A review-overlay preview page was the
 *  first such page; it went with the overlay, and the fallback stays because an
 *  empty list must still resolve to somewhere.
 *
 *  @type {Target}
 */
const PAGE_ONLY = {
  path: '', name: '', port: Number(location.port) || 0, live: true, repo: null, clash: null, band: null, colour: null, icon: null, image: null, image_file: null, icon_file: null,
  base: '', wsBase: `ws://${location.host}`, token: window.__ORCH__.token,
};

/** The host, which is whatever served this page.
 *
 * **Not a checkout, and that is the distinction.** A daemon manages one checkout;
 * the host owns the window and knows which checkouts are open. So `/api/window/*`
 * and `/api/host/*` belong here and everything else belongs to a checkout.
 *
 * Always relative, because the page came from here. The token is the page's own —
 * `CHECKOUTS[0].token` is a *child's*, and a child's guard would refuse it.
 *
 * This existing is a bug fix, not a tidy-up: `call` aims at [`LOCAL`], so under the
 * app every titlebar button reached the child daemon, whose catch-all answers
 * `200 {}`. Minimise, maximise, close, drag, resize and restart all silently did
 * nothing, and nothing failed. That is the exact trap `CLAUDE.md` names — a
 * misrouted call reads as an empty daemon.
 *
 *  @type {Endpoint & { wsBase: string }}
 */
export const HOST = {
  base: '',
  wsBase: `ws://${location.host}`,
  token: window.__ORCH__.token,
};

/** POST to the host. */
export const callHost = (/** @type {string} */ path, /** @type {any} */ body) => callOn(HOST, path, body);

/** GET from the host. */
export const getHost = (/** @type {string} */ path) => getOn(HOST, path);

/** The checkout everything that is not the rail follows.
 *
 *  **Derived from the selection, never written.** A session belongs to a workspace
 *  belongs to a checkout, so which checkout you are in is a *fact about what you
 *  have selected* — a second variable saying so is a second source of truth, and
 *  the one that goes stale is whichever the next reader forgets to update. With
 *  nothing selected it is the first checkout, which is the only checkout on a
 *  single-checkout install.
 *
 *  @returns {Target}
 */
export function activeCheckout() {
  return (selected && checkoutOf(selected))
    || CHECKOUTS.find((c) => c.path === lastCheckout)
    || CHECKOUTS[0]
    || PAGE_ONLY;
}

/* Where you were, for when nothing is selected.
 *
 * **A fallback, not a second answer.** A selection always outranks it, and it is
 * only ever written to the checkout of the session you just selected — so it is
 * "the checkout you were last in" rather than a variable anyone sets to mean
 * something else. Without it, stepping into a checkout with no sessions puts you
 * back in the first one, because the derivation has nothing to derive from. */
/** @type {string | null} */
let lastCheckout = null;

/* Compact rail rows: 28px rather than 34, as a class on the root so the rail's
 * CSS is the whole of it and nothing re-renders. This browser's, like the badges. */
const COMPACT_KEY = 'orch.compactRail';
document.documentElement.classList.toggle('rail-compact', (() => {
  try {
    return localStorage.getItem(COMPACT_KEY) === '1';
  } catch (e) {
    return false;
  }
})());
export const railCompact = () => document.documentElement.classList.contains('rail-compact');
export function setRailCompact(/** @type {boolean} */ on) {
  document.documentElement.classList.toggle('rail-compact', on);
  try {
    if (on) localStorage.setItem(COMPACT_KEY, '1');
    else localStorage.removeItem(COMPACT_KEY);
  } catch (e) { /* kept for this page only */ }
}

/** Go to a checkout, carrying a selection with you.
 *
 *  **"Activate that checkout" has to mean "select something in it"**, because the
 *  checkout is derived from the selection and nothing else. Landing on the newest
 *  live session, then the newest conversation, then nothing — and the remembered
 *  path is what holds you there in the last case, where there is nothing to
 *  derive from.
 *
 *  @param {Target} c
 *  @returns {boolean} whether anything was selected
 */
export function enterCheckout(c) {
  // Before the selection moves, so a checkout with nothing in it still becomes
  // the one you are in.
  lastCheckout = c.path;
  const sessions = (snaps.get(c.path)?.sessions ?? []).slice().sort(byNewest);
  const landing = sessions.find((s) => !isArchived(s)) || sessions[0];
  setSelected(landing ? landing.id : null);
  return !!landing;
}

/** Every checkout's sessions, as `{ checkout, session }` pairs.
 *
 *  **What "everything running" means once there is more than one checkout.**
 *  `MOD+Space` and `Ctrl+Tab` both answer questions about attention, and attention
 *  does not stop at the checkout you happen to be looking at. The rail's own rows
 *  are per checkout and these two are not, which is deliberate: since the
 *  attention bar went, they are the only things that cross.
 *
 *  @returns {{ checkout: Target, session: any }[]}
 */
export function everySession() {
  return CHECKOUTS.flatMap((c) =>
    (snaps.get(c.path)?.sessions ?? []).map((session) => ({ checkout: c, session })));
}

/** Which checkout holds a session, by searching every snapshot.
 *
 *  By search rather than by a map kept beside the sessions, because the snapshots
 *  are the only record of what exists and a second index is a second thing to
 *  invalidate. There are at most a handful of checkouts and the rail already walks
 *  all of them every second.
 *
 *  @param {string} id
 *  @returns {Target | null}
 */
export function checkoutOf(id) {
  for (const c of CHECKOUTS) {
    if ((snaps.get(c.path)?.sessions ?? []).some((s) => s.id === id)) return c;
  }
  return null;
}

/* ---------------------------------------------------------------------------
 * Boot timing
 * ------------------------------------------------------------------------- */

/* How long the window took to become a usable board, reported to the daemon so
 * it lands in the log with the daemon's own phases.
 *
 * Here because the client half of a slow start is not measurable from Rust: the
 * daemon can say when it served the page and when it sent the first snapshot,
 * and nothing on that side can say when the vendored scripts finished parsing or
 * when the terminal first painted. Reported rather than logged to the console,
 * because the app people are complaining about runs in a webview with no console
 * anybody is going to open.
 *
 * Measured from `timeOrigin`, so `scripts` includes the page fetch and the three
 * classic vendor scripts (xterm, the fit addon, prism) that block this module. */
/** @type {Record<string, number>} */
const marks = {};

/** Record a boot milestone, the first time it happens.
 *
 *  First only: `attach` and `paint` repeat every time a session is switched, and
 *  a later one is not boot. */
export function mark(/** @type {string} */ what) {
  if (marks[what] == null) marks[what] = Math.round(performance.now());
}
mark('scripts');

let reported = false;
/** @type {ReturnType<typeof setTimeout> | null} */
let reportTimer = null;

/** Send the marks once, a moment after the last one that is going to arrive.
 *
 *  Debounced rather than fired on a particular mark, because which mark is last
 *  depends on the board: a cold start with no session never paints a terminal at
 *  all, and waiting for one would mean never reporting on exactly the start that
 *  is worth reporting. */
/** Put one line in the daemon's log, from the page.
 *
 *  For facts a bug report needs and cannot otherwise reach: which renderer a
 *  terminal opened with, which engine it is on, whether a WebGL context was lost.
 *  `orchd.log` is the daemon's own log and a packaged app has no console, so
 *  without this the answer to "which renderer were you on" is a screen recording.
 *
 *  Best effort and never awaited — a log line must not be able to fail anything. */
export function note(/** @type {string} */ text) {
  call('/api/client/note', { note: text }).catch(() => {});
}

export function reportBoot() {
  if (reported) return;
  clearTimeout(reportTimer ?? undefined);
  reportTimer = setTimeout(() => {
    reported = true;
    // Failure is silence. This is a diagnostic, and a toast about it would be
    // the app complaining to the user on the user's behalf.
    call('/api/client/timing', { marks }).catch(() => {});
  }, 1500);
}

/** The element with this id, which the page is expected to have.
 *
 *  **It throws rather than returning `null`**, and that is what lets the other
 *  161 call sites read `.hidden` and `.replaceChildren()` without a guard each.
 *  Every id `$` is asked for is in `index.html`, which is `include_str!`d into
 *  the same binary as this file — so a miss is not a condition to handle, it is
 *  the page and the code having gone out of step, and the throw says so at the
 *  call instead of surfacing three lines later as "cannot read properties of
 *  null". Under `strictNullChecks` the alternative was 300 guards that can never
 *  run. */
/** What went wrong, as a sentence, from whatever was thrown.
 *
 *  `catch (e)` hands you `unknown`, and that is not pedantry: a `throw 'nope'`,
 *  a `DOMException` or a rejected fetch with no `message` all reach these
 *  handlers, and `e.message` on one of them puts the word "undefined" in a
 *  toast. One helper, so the 46 catch blocks that all said `e.message` say the
 *  same thing and say it correctly.
 *
 *  @param {unknown} e
 */
export const reason = (e) => (e instanceof Error ? e.message : String(e));

export const $ = (/** @type {string} */ id) => {
  const found = document.getElementById(id);
  if (!found) throw new Error(`no element #${id} — index.html and the code disagree`);
  return found;
};

/** `$` for a form control, where the caller wants `.value` or `.disabled`.
 *
 *  `getElementById` can only promise `HTMLElement`, so every read of `.value`
 *  through `$` is a type error even when the id certainly names an `<input>`.
 *  Deliberately untyped rather than a union of input/button/select: TypeScript
 *  reduces that intersection to `never`, and a union only offers what all three
 *  share. So this is one named escape hatch for controls — `$` stays typed, and
 *  everything fetched through it keeps being checked. */
export const ctl = (/** @type {string} */ id) => /** @type {any} */ (document.getElementById(id));

/** A URL fit to put in an `href`, or `#`.
 *
 *  **Every one of these comes from outside.** A PR's URL and a release's come from
 *  GitHub, a review row's from `reviews_command` — a command the repo configures,
 *  so its output is whatever that prints — and a story's from an agent whose own
 *  input is third-party review comments. Four `href =` sites took the string as it
 *  arrived, and `javascript:` in one of them is a script running with the page's
 *  token, on a click that looks like a link.
 *
 *  `http` and `https` only, judged by parsing rather than by prefix: `URL` resolves
 *  the scheme the way the browser will, so ` javascript:…`, `JavaScript:…` and a
 *  `data:` URL are refused by one rule. A relative URL has no scheme of its own and
 *  resolves against this page, which is where it belongs.
 *
 *  `#` rather than no anchor, because the row is still the row: it reads and copies
 *  the same, and only the navigation is refused.
 *
 *  @param {string | null | undefined} url
 */
export function safeHref(url) {
  if (!url) return '#';
  try {
    const parsed = new URL(url, location.href);
    return parsed.protocol === 'https:' || parsed.protocol === 'http:' ? parsed.href : '#';
  } catch {
    return '#';
  }
}

/** `document.createElement` with the three things every call here sets.
 *
 *  Generic on the tag so `el('input')` is an `HTMLInputElement` and its `.value`
 *  type-checks: a plain `HTMLElement` return would send every form control in the
 *  app through `ctl`, which is the deliberate `any` and should stay rare.
 *
 *  @template {keyof HTMLElementTagNameMap} K
 *  @param {K} tag
 *  @param {string | null} [cls]
 *  @param {string} [text]
 *  @param {string} [title]
 *  @returns {HTMLElementTagNameMap[K]}
 */
export function el(tag, cls, text, title) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  // A truncated label is unreadable past the ellipsis, so pass the full text as
  // `title` and the native tooltip reveals the clipped tail on hover.
  if (title !== undefined) n.title = title;
  return n;
}

/** An inline SVG icon, built as nodes rather than written as markup.
 *
 *  **Node by node so the SPA has no `innerHTML` at all.** Both icons here used
 *  to be a string of markup, which is harmless — the string is a literal — but it
 *  left the page with a live HTML sink for the next person to reach for, on a page
 *  that renders PR titles, review-thread bodies and diff text from GitHub and
 *  carries the app token on `window.__ORCH__`. There is no Content-Security-Policy
 *  behind it either: the window loads the daemon over `http://127.0.0.1`, which is
 *  a *remote* origin to Tauri, so `app.security.csp` never applies to this page.
 *  Zero sinks is the cheaper property to hold, and `no-restricted-syntax` holds it.
 *
 *  `1em`, so the caller's own font-size sets the size.
 *
 *  @param {string} cls class for the wrapping span
 *  @param {number} strokeWidth
 *  @param {...string} ds one `path` per `d`
 *  @returns {HTMLSpanElement}
 */
export function icon(cls, strokeWidth, ...ds) {
  const ns = 'http://www.w3.org/2000/svg';
  const span = el('span', cls);
  const svg = document.createElementNS(ns, 'svg');
  for (const [k, v] of [
    ['viewBox', '0 0 16 16'], ['width', '1em'], ['height', '1em'], ['fill', 'none'],
    ['stroke', 'currentColor'], ['stroke-width', String(strokeWidth)],
    ['stroke-linecap', 'round'], ['stroke-linejoin', 'round'], ['aria-hidden', 'true'],
  ]) svg.setAttribute(k, v);
  for (const d of ds) {
    const path = document.createElementNS(ns, 'path');
    path.setAttribute('d', d);
    svg.append(path);
  }
  span.append(svg);
  return span;
}

/** A verb with its icon: the board's raised button, an icon before the word.
 *  One builder for Fix and Handle, Session, Rebase and Abort, and Continue, so the
 *  icon class the CSS colours is spelled in one place.
 *
 *  @template {'button' | 'span'} T
 *  @param {T} tag a span for a verb that is running, which is a link, not a press
 *  @param {string} cls
 *  @param {string} label
 *  @param {...string} ds the icon's paths, none for a word alone
 *  @returns {HTMLElementTagNameMap[T]} */
export function iconLabel(tag, cls, label, ...ds) {
  const b = /** @type {HTMLElementTagNameMap[T]} */ (el(tag, cls));
  if (tag === 'button') b.setAttribute('type', 'button');
  if (ds.length) b.appendChild(icon('practic', 1.4, ...ds));
  /* The word in a span of its own, so a narrow pane can drop it and keep the
     icon (`.ilbl` in the CSS), and named on the button so it still has one then. */
  b.appendChild(el('span', 'ilbl', label));
  b.setAttribute('aria-label', label);
  return b;
}

/** The chevron a collapsible header rotates — drawn rather than typed so it
 *  matches the gear and refresh and cannot fall out of the font. `1em`, so each
 *  header's own font-size still sets its size, and the `[aria-expanded]` rotate
 *  rule turns the SVG exactly as it turned the glyph. */
export function caret() {
  return icon('caretr', 1.6, 'M6 4l4 4-4 4');
}

/** A duration that keeps moving, without the tree being rebuilt to move it.
 *
 *  The base value is kept on the node, so [`tick`] can recompute it against the
 *  same `sinceSnap` clock a second later. That is the whole mechanism, and it
 *  exists because the alternative was calling `renderRail` on a timer: a rebuild
 *  destroys the node under your pointer, `:hover` is not re-targeted until the
 *  mouse moves, and a native `title` tooltip needs the pointer resting on one
 *  element for about half a second — which a 1 Hz rebuild never leaves it.
 *  Rebuilding was never slow (0.46 ms for a 430-node rail); it was simply the
 *  wrong verb for "one more second has passed".
 *
 *  Here rather than in the rail because `tick` was always document-wide, and the
 *  second pane to want a moving duration wrote its own instead: the review
 *  queue's "· 3s ago" was re-rendered by the rebuild this change is removing, so
 *  once the pane stopped rebuilding the clock stopped with it.
 */
export function clock(/** @type {string} */ cls, /** @type {number | null | undefined} */ ms, suffix = '', prefix = '', /** @type {object | undefined} */ from = undefined) {
  // An absent base renders empty and is left un-marked. `Number('')` is 0, so a
  // null written into the dataset would come back as a clock counting up from the
  // epoch of nothing — a "0s" that grows where there had been no text at all.
  if (ms == null) return el('span', cls, '');
  /* **The instant it started, not its age when the snapshot was taken.**
     `sinceSnap` measures from the *newest* snapshot's arrival, so a node built
     from an older one reads its own age against a clock that has since been
     reset, and every push that does not rebuild the node walks the number
     backwards: measured at 55s, then 53s five seconds later. Invisible while
     every push rebuilt the rail, and the first thing the render guards exposed.
     An absolute instant does not care how often a snapshot lands. */
  // `ms` is non-null here — the guard above returned — so the fallback never runs.
  // `from` is the session the number belongs to, when it is not `snap`'s own.
  const started = Date.now() - (sinceSnap(ms, from) ?? 0);
  const span = el('span', cls, prefix + duration(Date.now() - started) + suffix);
  span.dataset.clock = String(started);
  if (suffix) span.dataset.clockSuffix = suffix;
  if (prefix) span.dataset.clockPrefix = prefix;
  return span;
}

/** Advance every duration on the page. The timer calls this, not render. */
export function tick() {
  for (const node of document.querySelectorAll('[data-clock]')) {
    const el_ = /** @type {HTMLElement} */ (node);
    const started = Number(el_.dataset.clock);
    if (!Number.isFinite(started)) continue;
    el_.textContent = (el_.dataset.clockPrefix || '')
      + duration(Date.now() - started)
      + (el_.dataset.clockSuffix || '');
  }
}

/* ---------------------------------------------------------------------------
 * Motion
 *
 * **Every animation here is the Web Animations API on a node that already holds
 * its final state**, never a class that must be taken off again. A pane that is
 * rebuilt mid-animation then shows the end state rather than a half-applied
 * class, and an animation the engine drops costs a frame of motion, not a row
 * stuck at height zero. Each one checks `stillMotion` and does nothing under it.
 * ------------------------------------------------------------------------- */

/** Whether the person asked for less motion. Read per call: the setting can
 *  change while the app runs. */
export const stillMotion = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

export const EASE_OUT = 'cubic-bezier(.2,.8,.2,1)';
const SPRING = 'cubic-bezier(.34,1.4,.64,1)';

/** A block's place in the flow, and nothing: the two ends `growIn` and `foldOut`
 *  run between. **`min-height` and the parent's gap are in it**, because a
 *  `.sess` row has a min-height that holds `height:0` open, and a flex column's
 *  gap would make the last 8px jump. The gap is taken back on whichever side the
 *  block has a neighbour.
 *  @param {HTMLElement} node @param {Keyframe} [from] */
function flowEnds(node, from = {}) {
  const cs = getComputedStyle(node);
  const up = node.parentElement ? getComputedStyle(node.parentElement) : null;
  const gap = up && /flex|grid/.test(up.display) ? parseFloat(up.rowGap) || 0 : 0;
  const lead = node.previousElementSibling ? gap : 0;
  const trail = !lead && node.nextElementSibling ? gap : 0;
  /** @type {Keyframe} */
  const full = {
    height: `${node.getBoundingClientRect().height}px`, minHeight: cs.minHeight,
    paddingTop: cs.paddingTop, paddingBottom: cs.paddingBottom,
    marginTop: cs.marginTop, marginBottom: cs.marginBottom, opacity: 1,
  };
  /** @type {Keyframe} */
  const none = {
    height: '0px', minHeight: '0px', paddingTop: '0px', paddingBottom: '0px',
    marginTop: `${parseFloat(cs.marginTop) - lead}px`, marginBottom: `${parseFloat(cs.marginBottom) - trail}px`,
    opacity: 0, ...from,
  };
  // `from` holds a transform or a filter, and both end at `none`.
  for (const k of Object.keys(from)) full[k] = 'none';
  return { full, none };
}

/** The opening each block is in the middle of, so a row rebuilt while it opens can
 *  go on from there instead of snapping to its full height.
 *  @type {WeakMap<Element, Animation>} */
const opening = new WeakMap();

/** Open a block that was just inserted from nothing to its own height.
 *  @param {HTMLElement} node @param {number} [ms] @param {Keyframe} [from]
 *  @param {number} [at] how far into the opening to start, in ms */
export function growIn(node, ms = 220, from = {}, at = 0) {
  if (stillMotion() || !node.isConnected) return;
  const { full, none } = flowEnds(node, from);
  node.style.overflow = 'hidden';
  const run = node.animate([none, full], { duration: ms, easing: EASE_OUT });
  run.currentTime = at;
  opening.set(node, run);
  run.finished.catch(() => {}).finally(() => { opening.delete(node); node.style.overflow = ''; });
}

/** Fold a block away and then remove it. **It is `inert` from the first frame**:
 *  a row on its way out must not take a click meant for the row sliding up
 *  under the pointer. `.leaving` is how `reconcile` knows to step over it.
 *  @param {HTMLElement} node @param {number} [ms] */
export function foldOut(node, ms = 180) {
  if (stillMotion() || !node.isConnected || !node.getClientRects().length) {
    node.remove();
    return;
  }
  const { full, none } = flowEnds(node);
  node.classList.add('leaving');
  node.inert = true;
  node.style.overflow = 'hidden';
  node.animate([full, none], { duration: ms, easing: 'ease-in', fill: 'forwards' })
    .finished.catch(() => {}).finally(() => node.remove());
}

/** The most cells `moveLines` moves; a longer fold of code just opens. Three to a
 *  line in the split view, so about sixty lines there. */
const LINES_MAX = 180;

/** Open lines of code from nothing, or shut them, all as one block.
 *
 *  Its own function beside `growIn` because a fold is many rows: every height is
 *  read before the first one is written, or each read costs a layout.
 *  Shut lines stay shut, for the caller to draw again. `lead` is the height of a bar
 *  the first line took the place of, so what is below does not hop up first.
 *  @param {HTMLElement[]} cells @param {boolean} open @param {number} [lead]
 *  @returns {Promise<void>} */
export async function moveLines(cells, open, lead = 0) {
  if (stillMotion() || !cells.length || cells.length > LINES_MAX) return;
  const tall = cells.map((c) => c.getBoundingClientRect().height);
  const first = cells[0]?.getBoundingClientRect().top;
  const leads = cells.map((c) => c.getBoundingClientRect().top === first);
  await Promise.all(cells.map((c, i) => {
    const none = { height: `${leads[i] ? lead : 0}px`, opacity: 0 };
    const full = { height: `${tall[i]}px`, opacity: 1 };
    c.style.overflow = 'hidden';
    const run = c.animate(open ? [none, full] : [full, none],
      { duration: 200, easing: open ? EASE_OUT : 'ease-in', fill: open ? 'none' : 'forwards' });
    return run.finished.catch(() => {}).finally(() => { if (open) c.style.overflow = ''; });
  }));
}

/** The fold each bottom pane is in the middle of. @type {WeakMap<HTMLElement, Animation>} */
const paneFolds = new WeakMap();

/** Fold or open a bottom pane of a side column, by its own height.
 *
 *  `draw` puts it in its new state, and the rows of a pane that shuts have to stay
 *  in it until `done`: `.folding` is what still shows them. What is taller than the
 *  window moves by a window at most: past that nobody sees it, and a long file would
 *  cross the screen in its first frame.
 *  @param {HTMLElement} block @param {() => void} draw @param {() => void} [done] */
export function foldPane(block, draw, done) {
  const tall = () => Math.min(block.getBoundingClientRect().height, window.innerHeight);
  const from = tall();
  paneFolds.get(block)?.cancel();
  block.classList.remove('folding');
  draw();
  const to = tall();
  if (stillMotion() || Math.abs(to - from) < 1) {
    paneFolds.delete(block);
    done?.();
    return;
  }
  block.classList.add('folding');
  const run = block.animate([{ height: `${from}px` }, { height: `${to}px` }], { duration: 200, easing: EASE_OUT });
  paneFolds.set(block, run);
  turnCaret(block, to > from);
  run.finished.catch(() => {}).finally(() => {
    if (paneFolds.get(block) !== run) return;
    paneFolds.delete(block);
    block.classList.remove('folding');
    done?.();
  });
}

/** Turn a caret whose head was built again in its new state, where the stylesheet's
 *  own transition has nothing to start from. @param {HTMLElement} box @param {boolean} open */
export function turnCaret(box, open) {
  if (stillMotion()) return;
  const at = (/** @type {boolean} */ o) => ({ transform: `rotate(${o ? 90 : 0}deg)` });
  box.querySelector('.caretr')?.animate([at(!open), at(open)], { duration: 160, easing: EASE_OUT });
}

/** How a sheet goes: the way `sheetpop` brought it. */
const SHEET_AWAY = { opacity: 0, transform: 'translateY(-6px) scale(.98)' };

/** Fade out something that was just hidden.
 *
 *  **It is hidden already, by its own attribute or class**, so every reader of that
 *  and every key press has moved on; `.goes` only keeps it painted, and takes no
 *  press. Not a copy, as a menu's fade is: a copied sheet loses what was typed and
 *  scrolled in it. Anything that shows it again meanwhile ends the fade, which is
 *  watched for here rather than asked of every opener.
 *
 *  **Call it before the keyboard goes back.** `focus()` lays the page out, and a
 *  sheet laid out as hidden has lost its scroll. The blur is for a sheet with
 *  nowhere to hand the keyboard: still painted, it would go on taking keys.
 *  @param {HTMLElement} node @param {Keyframe} [to] @param {number} [ms] @param {Keyframe} [from] */
export function leave(node, to = SHEET_AWAY, ms = 110, from = {}) {
  if (stillMotion()) return;
  node.classList.add('goes');
  if (node.contains(document.activeElement)) /** @type {HTMLElement} */ (document.activeElement).blur();
  const run = node.animate([from, to], { duration: ms, easing: 'ease-in', fill: 'forwards' });
  const shown = () => (node.classList.contains('overlay') ? node.classList.contains('on') : !node.hidden);
  const back = new MutationObserver(() => { if (shown()) run.cancel(); });
  back.observe(node, { attributes: true, attributeFilter: ['hidden', 'class'] });
  run.finished.catch(() => {}).finally(() => {
    back.disconnect();
    node.classList.remove('goes');
    run.cancel();
  });
}

/** Show or hide a block that others stand under, by its own height.
 *
 *  `hidden` is right from the first frame, as in `leave`. A block that is not on
 *  the screen, in a tab nobody opened, just changes.
 *  @param {HTMLElement} node @param {boolean} on @param {number} [ms] */
export function unfold(node, on, ms = 170) {
  if (node.hidden === !on) return;
  // Pressed again half way: from the state it has, not the height it is passing.
  for (const a of node.getAnimations()) a.cancel();
  if (on) {
    node.hidden = false;
    if (node.getClientRects().length) growIn(node, ms);
    return;
  }
  const seen = !stillMotion() && node.getClientRects().length > 0;
  const { full, none } = seen ? flowEnds(node) : { full: {}, none: {} };
  if (seen) node.style.setProperty('--goes', getComputedStyle(node).display);
  node.hidden = true;
  if (seen) leave(node, { ...none, overflow: 'hidden' }, ms * .75, { ...full, overflow: 'hidden' });
}

/** Bring in a page that took another's place, from the side it lies on: `by` px,
 *  positive from the right, and 0 to fade in where it stands.
 *  @param {HTMLElement} box @param {number} by */
export function turnIn(box, by) {
  if (stillMotion()) return;
  for (const a of box.getAnimations()) if (a.id === 'turn') a.cancel();
  box.animate([{ opacity: 0, transform: by ? `translateX(${by}px)` : 'none' }, { opacity: 1, transform: 'none' }],
    { id: 'turn', duration: 220, easing: EASE_OUT });
}

/** Fade from one of two stacked nodes to the other. `now` shows already and `old` does
 *  not, by `visibility`, so whichever stands on top is the one that fades: fading both
 *  would let the ground shine through half way, and hide what stayed the same.
 *  @param {Element | null | undefined} old @param {Element | null | undefined} now */
export function swapIn(old, now) {
  if (!old || !now || old === now || stillMotion()) return;
  for (const n of [old, now]) for (const a of n.getAnimations()) if (a.id === 'swap') a.cancel();
  const over = !!(old.compareDocumentPosition(now) & Node.DOCUMENT_POSITION_FOLLOWING);
  const run = { id: 'swap', duration: 160, easing: 'ease-out' };
  if (over) now.animate([{ opacity: 0 }, { opacity: 1 }], run);
  old.animate([{ visibility: 'visible', opacity: 1 }, { visibility: 'visible', opacity: over ? 1 : 0 }], run);
}

/** Take down a panel that hangs under its button, fading. **It has another class from
 *  the first frame**, so nothing finds it as the open one. @param {HTMLElement} panel */
export function dropPanel(panel) {
  if (stillMotion() || !panel.isConnected) return panel.remove();
  panel.className = 'notelist-away';
  panel.inert = true;
  panel.animate([{ opacity: 1 }, { opacity: 0, transform: 'translateY(-4px) scale(.98)' }], { duration: 110, easing: 'ease-in', fill: 'forwards' })
    .finished.catch(() => {}).finally(() => panel.remove());
}

/** The highlight of a segmented control or a list's cursor, slid from where it was
 *  to `to`.
 *
 *  A copy of the highlight rather than one persistent pill, because two of the
 *  three controls rebuild their buttons on change (`grill.renderTabs`) and a
 *  pill would be one more child every rebuild has to know about. The copy takes
 *  `to`'s own fill and shadow, so it needs no colour of its own, and `to` shows
 *  none while it runs (`.slid`). The box is `isolation:isolate` in the
 *  stylesheet, which is what lets the copy sit under the labels at `z-index:-1`.
 *  @param {HTMLElement} box @param {DOMRect | null | undefined} from @param {HTMLElement | null | undefined} to @param {number} [ms] */
export function slideMark(box, from, to, ms = 200) {
  if (!from || !to || stillMotion() || !to.isConnected) return;
  const at = to.getBoundingClientRect();
  if (!from.width || !at.width || (Math.abs(at.left - from.left) < 1 && Math.abs(at.top - from.top) < 1
    && Math.abs(at.width - from.width) < 1)) return;
  for (const old of box.querySelectorAll(':scope > .slidemark')) old.remove();
  const b = box.getBoundingClientRect();
  const cs = getComputedStyle(to);
  const mark = el('span', 'slidemark');
  Object.assign(mark.style, {
    left: `${at.left - b.left - box.clientLeft + box.scrollLeft}px`,
    top: `${at.top - b.top - box.clientTop + box.scrollTop}px`,
    width: `${at.width}px`, height: `${at.height}px`,
    background: cs.backgroundColor, boxShadow: cs.boxShadow, borderRadius: cs.borderRadius,
    // The palette's cursor is its left edge as much as its fill.
    borderLeft: cs.borderLeft,
  });
  box.appendChild(mark);
  to.classList.add('slid');
  mark.animate([
    { transform: `translate(${from.left - at.left}px, ${from.top - at.top}px)`, width: `${from.width}px` },
    { transform: 'none', width: `${at.width}px` },
  ], { duration: ms, easing: EASE_OUT }).finished.catch(() => {}).finally(() => {
    mark.remove();
    to.classList.remove('slid');
  });
}

/** Where a list's cursor is drawn now, for `slideMark` to start from: the copy on
 *  its way when a held arrow key moves it again, else the row itself.
 *  @param {HTMLElement} box @param {string} sel */
export const markAt = (box, sel) =>
  (box.querySelector(':scope > .slidemark') ?? box.querySelector(sel))?.getBoundingClientRect() ?? null;

/** Whether a `settle` is drawing, which is one move and not rows that open and fold. */
let settling = false;

/** Draw a list in its new order, and glide every row from where it was.
 *
 *  **By key and not by node**: the order is in each rail row's signature, so a
 *  drop rebuilds all of them and the node that was measured is gone. `lead` is the
 *  row you let go of; it is under the pointer already, so it settles in place
 *  rather than flying in from where the drag began.
 *  @param {() => [unknown, HTMLElement][]} find @param {() => void} draw @param {unknown} lead */
export function settle(find, draw, lead) {
  if (stillMotion()) return draw();
  const was = new Map(find().map(([k, n]) => [k, n.getBoundingClientRect().top]));
  settling = true;
  try { draw(); } finally { settling = false; }
  const rows = find();
  for (const [, n] of rows) for (const a of n.getAnimations()) if (a.id === 'settle') a.cancel();
  // Every place is read before the first row moves, or each read costs a layout.
  const now = rows.map(([, n]) => n.getBoundingClientRect().top);
  rows.forEach(([k, n], i) => {
    const from = was.get(k);
    const by = from === undefined ? 0 : from - /** @type {number} */ (now[i]);
    if (k !== lead && Math.abs(by) < 1) return;
    n.animate([{ transform: k === lead ? 'scale(1.03)' : `translateY(${by}px)` }, { transform: 'none' }],
      { id: 'settle', duration: 260, easing: EASE_OUT });
  });
}

/** How long a line you jumped to stays lit, the length of `landed` in app.css. */
const LANDED_MS = 900;

/** Light the line a jump landed on, once. `at` is when it landed, so a row that is
 *  drawn again meanwhile goes on from there instead of starting over.
 *  @param {HTMLElement} row @param {number} [at] */
export function landOn(row, at = performance.now()) {
  const past = performance.now() - at;
  if (past >= LANDED_MS || stillMotion()) return;
  row.classList.remove('landed');
  void row.offsetWidth; // the same line again starts again
  row.style.setProperty('--landed', `${-past}ms`);
  row.classList.add('landed');
  row.addEventListener('animationend', () => row.classList.remove('landed'), { once: true });
}

/** A wait shorter than this was never seen, so its list just appears. */
const SEEN_MS = 200;

/** Whether `box` has been showing a spinner long enough to be seen. Asked before
 *  the list is drawn over it. @param {HTMLElement} box */
export function waited(box) {
  const spin = /** @type {HTMLElement | null} */ (box.querySelector('.qspin'));
  return !!spin && performance.now() - Number(spin.dataset.since) > SEEN_MS;
}

/** Bring in a list that was waited for, from the top. Only the first rows: what is
 *  below them is off the screen, or arrives with the last of them.
 *  @param {HTMLElement} box */
export function arrive(box) {
  if (stillMotion()) return;
  [...box.children].slice(0, 14).forEach((n, i) => n.animate(
    [{ opacity: 0, transform: 'translateY(4px)' }, { opacity: 1, transform: 'none' }],
    { duration: 180, delay: i * 25, easing: EASE_OUT, fill: 'backwards' }));
}

/** A spinner that knows when it appeared, for `waited`. */
function spinner() {
  const spin = el('span', 'qspin');
  spin.dataset.since = String(performance.now());
  return spin;
}

/** The last number each counter showed, by what it counts, so a change rolls and
 *  a counter that now counts something else does not. */
const counted = new Map();

/** Write `n` into `node`, rolling the digits that changed.
 *
 *  **One span per digit, so `textContent` is still the number**: e2e and the
 *  paint checks read these counters as text, and a drum of ten digits per place
 *  would read as `0123456789`. A changed digit comes in from below when the count
 *  grows and from above when it shrinks. `key` names what is counted — the same
 *  node can count another workspace's files a moment later, and that is a
 *  different number, not a change. `zero` is the word a counter shows for none.
 *  @param {HTMLElement} node @param {number} n @param {string} key @param {string} [zero] */
export function rollCount(node, n, key, zero = undefined) {
  const was = counted.get(key);
  counted.set(key, n);
  if (!n && zero !== undefined) {
    node.textContent = zero;
    return node;
  }
  const text = String(n);
  node.replaceChildren(...[...text].map((d) => el('span', 'dg', d)));
  node.classList.add('rolls');
  if (was === undefined || was === n || stillMotion()) return node;
  const old = String(was);
  // Out of the zero word every digit is new, `0` included.
  const fromWord = !was && zero !== undefined;
  [...node.children].forEach((d, i) => {
    const j = old.length - text.length + i;
    if (!fromWord && j >= 0 && old[j] === text[i]) return;
    d.animate([
      { transform: `translateY(${n > was ? 100 : -100}%)`, opacity: 0 },
      { transform: 'none', opacity: 1 },
    ], { duration: 380, easing: SPRING });
  });
  return node;
}

/** What a refused field's hint said before the refusal took it over. */
const hintWas = new WeakMap();

/** A field that cannot be submitted as it is: it shakes, turns red, and `hint`
 *  says why, until the next keystroke in it.
 *
 *  It replaces a toast saying the same thing, which reported the refusal at the
 *  bottom of the window, away from the field the fix goes into.
 *  @param {HTMLElement} field @param {string} why @param {HTMLElement} hint */
export function refuse(field, why, hint) {
  if (!field.classList.contains('refused')) hintWas.set(hint, hint.textContent);
  field.classList.add('refused');
  hint.textContent = why;
  hint.classList.add('bad');
  field.focus();
  if (!stillMotion()) {
    field.animate([
      { transform: 'none' }, { transform: 'translateX(-6px)' }, { transform: 'translateX(5px)' },
      { transform: 'translateX(-3px)' }, { transform: 'translateX(2px)' }, { transform: 'none' },
    ], { duration: 360, easing: 'cubic-bezier(.36,.07,.19,.97)' });
  }
  field.addEventListener('input', () => {
    field.classList.remove('refused');
    hint.classList.remove('bad');
    hint.textContent = hintWas.get(hint) ?? '';
  }, { once: true });
}

/* One row per message, stacked newest at the bottom. Every row leaves on its own;
 * an error stays longest, because a refusal names a branch, a pid or a path you
 * may need to copy — and a second error must no longer erase the first the way
 * the single slot did. */
const MAX_TOASTS = 5;
const RECEIPT_MS = 2600;
/* An action is the undo for what the message reports, so it outlives a plain
   receipt: 2.6s is long enough to read "reverted" and not to reach the button. */
const ACTION_MS = 8000;
const ERROR_MS = 10_000;
const toastTimers = new WeakMap();

/** Whatever had the keyboard when an error row took it, to give back afterwards. */
/** @type {HTMLElement | null} */
let toastReturn = null;

/** In use: the pointer is in the row, or it holds a selection nobody has copied.
 *  A refusal can take longer to read, aim at and drag across than its clock
 *  allows, so the row does not leave while you are working in it. */
function toastHeld(/** @type {HTMLElement} */ row) {
  if (row.matches(':hover')) return true;
  const sel = window.getSelection();
  return !!sel && !sel.isCollapsed && !!sel.anchorNode && row.contains(sel.anchorNode);
}

function dismissToast(/** @type {HTMLElement} */ row) {
  if (row.classList.contains('leaving')) return;
  clearTimeout(toastTimers.get(row));
  toastTimers.delete(row);
  /* Hand the keyboard back to the exact element the row took it from — the
     specific terminal, centre or drawer, not "a" terminal — or the next
     keystroke lands nowhere. */
  if (document.activeElement === row && toastReturn && document.contains(toastReturn)) {
    try {
      toastReturn.focus();
    } catch (e) { /* disposed while the toast was up */ }
    toastReturn = null;
  }
  foldOut(row);
}

/** A row's dismissal clock, restarted while the row is held. */
function armToast(/** @type {HTMLElement} */ row, /** @type {number} */ ms) {
  clearTimeout(toastTimers.get(row));
  // Re-checked on a short beat, not on pointerleave: a selection left alone has
  // to keep the text up too, and there is no event for "still selected".
  toastTimers.set(row, setTimeout(() => {
    if (toastHeld(row)) return armToast(row, 1200);
    dismissToast(row);
  }, ms));
}

export function toast(
  /** @type {string} */ message,
  /** @type {boolean | undefined} */ bad,
  /** @type {{ label: string, run: () => void | Promise<void> } | undefined} */ action = undefined,
) {
  const stack = $('toaststack');
  const row = el('div', 'toast on' + (bad ? ' bad' : '') + (action ? ' acts' : ''));
  if (bad) row.appendChild(icon('toast-ic', 1.5, 'M8 1.8a6.2 6.2 0 1 0 0 12.4a6.2 6.2 0 1 0 0-12.4', 'M8 4.9v3.6M8 11h.01'));
  row.appendChild(el('span', 'toast-msg', message));
  if (action) {
    const b = el('button', 'toast-act', action.label);
    b.onclick = () => { dismissToast(row); void action.run(); };
    row.appendChild(b);
  }
  if (bad) {
    // An error is copyable, and the ✕ closes it before its clock does.
    row.tabIndex = -1;
    const x = icon('toast-x', 1.5, 'M4 4l8 8M12 4l-8 8');
    x.setAttribute('role', 'button');
    x.title = 'Dismiss';
    x.onclick = () => dismissToast(row);
    row.appendChild(x);
    /* Take focus on pointerdown, or the copy never happens: with a terminal
       focused, Ctrl+C is an interrupt on its way to the pty, not a copy. The ✕ is
       exempt, so dismissing does not first steal focus for a copy nobody made. */
    row.addEventListener('pointerdown', (/** @type {PointerEvent} */ e) => {
      if (x.contains(/** @type {Node} */ (e.target))) return;
      toastReturn = /** @type {HTMLElement} */ (document.activeElement);
      row.focus();
    });
  }
  stack.appendChild(row);
  // It rises in and the rows above it move up to make room, rather than jumping.
  growIn(row, 300, { transform: 'translateY(8px) scale(.97)', filter: 'blur(3px)' });
  armToast(row, bad ? ERROR_MS : action ? ACTION_MS : RECEIPT_MS);
  /* A burst must not fill the screen: drop the oldest past the cap. A row that is
     folding away is already gone, so it is not counted. */
  const shown = () => stack.querySelectorAll(':scope > .toast:not(.leaving)');
  while (shown().length > MAX_TOASTS) dismissToast(/** @type {HTMLElement} */ (shown()[0]));
}

/* ---------------------------------------------------------------------------
 * Dialogs
 *
 * **`window.confirm` and `window.prompt` do not work in this app on macOS, and
 * they fail silently.** WKWebView shows a script dialog only if the host
 * application implements the matching `WKUIDelegate` method, and wry implements
 * exactly three of them — the file-open panel, the media-capture permission and
 * `window.open`. None of the JavaScript dialogs. With the delegate methods
 * absent, WebKit's documented behaviour is that `alert()` does nothing,
 * `confirm()` returns **false** and `prompt()` returns **null**.
 *
 * So on a Mac every guarded action read as dead: two `prompt()` flows (naming a
 * worktree, the commit message for existing work) returned null and took the
 * early `return`, and six `confirm()` guards returned false and refused —
 * move out of main, swap branch, delete session, remove worktree, start a fix
 * run, discard unsaved edits. Nothing was broken and nothing said anything.
 * WebKitGTK ships default script dialogs, which is why Linux never showed it.
 *
 * Drawn here rather than routed to a native dialog through the daemon. The app
 * already draws its own window controls, menus and rename box for the same
 * reason: what the webview will render is knowable, and what a host delegate
 * will do is not. It also means a browser tab behaves identically, and there is
 * one code path to reason about instead of two.
 * ------------------------------------------------------------------------- */

/** Resolve for the dialog currently on screen, or null when there is none. */
/** @type {((answer: any) => void) | null} */
let dlgSettle = null;
/** What that dialog is asking, and the promise everyone waiting shares.
 *
 *  **Re-entrancy is not hypothetical here.** One of these guards is reached from
 *  `render`, which runs on every frame that has a new snapshot: a guard that
 *  refuses leaves the state it guards unchanged, so the next render asks again.
 *  `window.confirm` could not hit this because it blocked the thread. This one
 *  does not, so the same question arriving twice has to answer from the dialog
 *  already on screen rather than tearing it down and building it again, which
 *  would be a box that flickers once a frame and can never be answered. */
/** @type {string | null} */
let dlgAsking = null;
/** @type {Promise<any> | null} */
let dlgPending = null;

/** Take the dialog down and answer whoever is waiting. */
function dlgClose(/** @type {any} */ answer) {
  const host = $('dlg');
  host.hidden = true;
  leave(host, { opacity: 0 });
  /* Before the children go: `returnFocus` asks whether the dialog still holds the
     keyboard, and an emptied host holds nothing — the answer would be "somewhere
     else has it" for a dialog that had it a line ago. */
  returnFocus('dlg', host);
  // Kept while it fades: the next dialog empties the host before it fills it.
  if (stillMotion()) host.replaceChildren();
  const settle = dlgSettle;
  dlgSettle = null;
  dlgAsking = null;
  dlgPending = null;
  if (settle) settle(answer);
}

/** Is a dialog waiting for an answer? For the `Esc` chain. */
export const dialogOpen = () => dlgSettle !== null;

/** Cancel the open dialog, however it was asked. */
export function dismissDialog() {
  if (dlgSettle) dlgClose(null);
}

/** The shared shell: a message, a body the caller fills, and two buttons.
 *
 *  Returns the promise the caller awaits. The same question asked again while it
 *  is still up hands back the promise already outstanding — see `dlgAsking`. A
 *  *different* question replaces it rather than stacking, because these are all
 *  guards on a gesture and two on screen means one of the gestures is lost. */
// `body` and `focus` default rather than being left off, so `checkJs` reads them
// as optional: a destructured parameter with no default is a required field.
//
// The types are spelled out because a default of `null` infers the type `null`,
// which is what refused `cancelValue: false` and `focus: <input>` the moment
// `strictNullChecks` came on.
/**
 *  @param {string} message
 *  @param {{ ok: string, danger?: boolean, answer: () => any,
 *            body?: HTMLElement | null, focus?: HTMLElement | null,
 *            cancel?: string, cancelValue?: any, refused?: () => boolean }} opts
 */
function dlgOpen(message, {
  ok, danger, answer, body = null, focus = null, cancel = 'Cancel', cancelValue = null, refused = () => false,
}) {
  // Non-null whenever `dlgSettle` is: the two are set and cleared together.
  if (dlgSettle && dlgAsking === message) return /** @type {Promise<any>} */ (dlgPending);
  if (dlgSettle) dlgClose(null);
  const host = $('dlg');
  host.replaceChildren();
  const card = el('div', 'dlgcard');
  card.setAttribute('role', 'dialog');
  card.setAttribute('aria-modal', 'true');
  card.dataset.form = '';

  // Newlines are how every one of these messages was written for `confirm`, and
  // they carry the detail under the question. `white-space: pre-wrap` in the
  // stylesheet keeps them rather than collapsing the lot into one paragraph.
  card.appendChild(el('div', 'dlgmsg', message));
  if (body) card.appendChild(body);

  const foot = el('div', 'dlgfoot');
  const no = el('button', 'dlgbtn', cancel);
  no.onclick = () => dlgClose(cancelValue);
  const go = el('button', 'dlgbtn go' + (danger ? ' danger' : ''), ok || 'OK');
  // A refused answer keeps the box open on the field that has to change.
  const commit = () => { if (!refused()) dlgClose(answer()); };
  go.onclick = commit;
  go.dataset.submit = '';
  // Cancel first, so Tab reaches the safe one before the destructive one and the
  // row still reads left to right in the order everything else puts them.
  foot.appendChild(no);
  foot.appendChild(go);
  card.appendChild(foot);
  host.appendChild(card);
  host.hidden = false;

  card.onkeydown = (/** @type {KeyboardEvent} */ ev) => {
    // Enter commits, except in a textarea where it is a newline. None of these
    // use one today; the guard is here so adding one does not surprise anybody.
    if (ev.key === 'Enter' && !ev.shiftKey
      && /** @type {HTMLElement} */ (ev.target).tagName !== 'TEXTAREA') {
      ev.preventDefault();
      commit();
    }
  };
  borrowFocus('dlg');
  (focus || go).focus();
  dlgAsking = message;
  dlgPending = new Promise((resolve) => { dlgSettle = resolve; });
  return dlgPending;
}

/** `window.confirm`, drawn by the app. Resolves true or false, never throws.
 *
 *  **Only for a destructive action, and that is the whole rule.** Destructive means
 *  work that cannot be got back: orchd's copy of a transcript, banked work git
 *  keeps no copy of, a file's uncommitted content, unsaved typing in the editor.
 *  Those four ask. Nothing else does.
 *
 *  It used to be eight, and the four that went are the reason the rule is written
 *  here. Closing a checkout, swapping a branch with main, moving a session out of
 *  main and removing a worktree all asked — and every one of them is reversible:
 *  the conversations are kept and offered on reopen, a swap is undone by swapping
 *  back, and the teardown preflight refuses a tree that is dirty, unpushed or
 *  occupied and writes the record `revive` rebuilds from. Meanwhile `fix` starts a
 *  force-pushing run and `open in main checkout` moves main's branch, and neither
 *  asked. A gate that fires on the loud rather than on the lossy teaches people to
 *  click through it, and then it is not there for the four that matter.
 *
 *  Loudness is answered with a toast that says what happened, not with a question
 *  before it happens. Refusals are the daemon's: the swap lock, the push guard and
 *  the teardown preflight are what actually stop a wrong move, and they work
 *  whether or not anybody read a box.
 *
 *  This cannot be a lint — nothing static can tell destructive from loud — so it is
 *  a rule, written at the one function it governs. */
export function confirmBox(/** @type {string} */ message, { ok = 'Yes', danger = true } = {}) {
  return dlgOpen(message, { ok, danger, answer: () => true })
    .then((/** @type {any} */ a) => a === true);
}

/** A question with two *actions* rather than a yes and a refusal.
 *
 *  Three outcomes, and the third is why this is not [`confirmBox`]: `true` for the
 *  primary button, `false` for the other one, and `null` for `Esc` — which means
 *  "I did not mean to be asked this", not either answer. A two-outcome box would
 *  make dismissing the dialog silently pick one of the two actions.
 *
 *  @param {string} message
 *  @param {{ ok: string, other: string }} labels
 */
export function chooseBox(message, { ok, other }) {
  return dlgOpen(message, {
    ok,
    danger: false,
    cancel: other,
    cancelValue: false,
    answer: () => true,
  }).then((/** @type {any} */ a) => (a === null ? null : a === true));
}

/** `window.prompt`, drawn by the app. Resolves the text, or null if cancelled.
 *
 *  Blank resolves as the empty string rather than null, because one caller means
 *  something by it: naming a worktree blank is "let Claude name it". Callers that
 *  need words check for them.
 *
 *  `check` names what is wrong with an answer, or returns null for one it takes.
 *  A refused answer keeps the box open and says why under the field (`refuse`),
 *  rather than closing it and saying so in a toast after the text is gone.
 *
 *  @param {string} message
 *  @param {{ value?: string, placeholder?: string, ok?: string, check?: (v: string) => string | null }} [opts] */
export function promptBox(message, { value = '', placeholder = '', ok = 'OK', check = () => null } = {}) {
  const box = el('div', 'dlgbody');
  const input = /** @type {HTMLInputElement} */ (el('input', 'dlginput'));
  input.type = 'text';
  input.value = value;
  input.placeholder = placeholder;
  input.setAttribute('aria-label', message);
  box.appendChild(input);
  const hint = box.appendChild(el('div', 'dlghint'));
  return dlgOpen(message, {
    ok,
    danger: false,
    body: box,
    focus: input,
    answer: () => input.value,
    refused: () => {
      const why = check(input.value);
      if (why) refuse(input, why, hint);
      return !!why;
    },
  }).then((/** @type {any} */ a) => (a === null ? null : String(a)));
}

/** POST to one checkout's daemon.
 *
 *  @param {Endpoint} c
 *  @param {string} path
 *  @param {unknown} [body]
 */
export async function callOn(c, path, body) {
  const res = await fetch(c.base + path, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-orch-token': c.token },
    body: JSON.stringify(body ?? {}),
  });
  const json = await res.json().catch(() => ({}));
  // The gate rides along when the daemon names one, so a refusal the person can
  // settle with a click is told apart from one they can only read (`gateOf`).
  if (!res.ok) throw Object.assign(new Error(json.error || res.statusText), { gate: json.gate ?? null });
  return json;
}

/** The run gate a refused call named, or null: what `callOn` attached.
 *  @param {unknown} e
 *  @returns {any} */
export const gateOf = (e) => (e instanceof Error && 'gate' in e ? /** @type {any} */ (e).gate : null);

/** POST raw bytes to one checkout's daemon: a dropped file, which JSON would
 *  only make three times larger.
 *
 *  @param {Endpoint} c
 *  @param {string} path
 *  @param {Blob} body
 */
export async function bytesOn(c, path, body) {
  const res = await fetch(c.base + path, {
    method: 'POST',
    headers: { 'content-type': 'application/octet-stream', 'x-orch-token': c.token },
    body,
  });
  const json = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(json.error || res.statusText);
  return json;
}

/** GET from one checkout's daemon.
 *
 *  `signal` is for a caller whose next request supersedes this one — the search
 *  makes one per keystroke, and an answer to a query nobody is asking any more is
 *  worse than no answer, because it arrives after the right one.
 *
 *  @param {Endpoint} c
 *  @param {string} path
 *  @param {AbortSignal} [signal]
 */
export async function getOn(c, path, signal) {
  const res = await fetch(c.base + path, { headers: { 'x-orch-token': c.token }, signal });
  const json = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(json.error || res.statusText);
  return json;
}

/* The two every caller uses, aimed at the checkout this page came from.
   `callOn`/`getOn` exist for the one that is aimed somewhere else, and keeping the
   short pair means ~90 call sites do not have to say which checkout they meant when
   there is only ever one answer. */
/** POST to the checkout a session belongs to.
 *
 *  **Derived from the session, not from what you are looking at.** A rail listing
 *  several checkouts can act on a row in any of them — a kill, a rename, a fork —
 *  and `call` would send every one of those to whichever daemon happens to hold
 *  the selection. Falls back to the active checkout for a session no snapshot has
 *  yet, which is the moment between a create and the snapshot that carries it.
 *
 *  @param {string} id a session id
 *  @param {string} path
 *  @param {unknown} [body]
 */
export const callFor = (id, path, body) => callOn(checkoutOf(id) ?? activeCheckout(), path, body);

/** The snapshot a session lives in. See [`callFor`] for why it is derived.
 *
 *  @param {string} id a session id
 */
export const snapshotFor = (id) => snapshotOf((checkoutOf(id) ?? activeCheckout()).path) ?? snap;

/* The shorthand for the checkout you are in. Every other call names its target,
   because "the active one" is only ever right for the panes that follow the
   selection — the rail does not. */
export const call = (/** @type {string} */ path, /** @type {any} */ body) => callOn(activeCheckout(), path, body);

/** What a `tell` did, for its toast. Mid-turn the daemon queues the text for the
 *  turn's end, which is sent as far as the caller goes: it is the daemon's now. */
export function told(/** @type {{ title?: string | null }} */ s, /** @type {any} */ r) {
  const name = s.title || 'the session';
  return r?.queued ? `${name} is mid-turn, it gets this when the turn ends` : `sent to ${name}`;
}
export const get = (/** @type {string} */ path, /** @type {AbortSignal} */ signal) => getOn(activeCheckout(), path, signal);

function duration(/** @type {number | null | undefined} */ ms) {
  if (ms == null) return '';
  const s = Math.floor(ms / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ${m % 60}m`;
  // Archived conversations are days old soon enough, and "51h 0m" is not a
  // number anybody reads as two days.
  return `${Math.floor(h / 24)}d ${h % 24}h`;
}

/** Compact age from hours: `now`, `5h`, `2d`. The review card and the queue row
 *  share the 48h cut-over, so it lives once. */
export function compactAge(/** @type {number | null | undefined} */ hours) {
  // `null < 1` was already true, so an absent age has always read `now`.
  if (hours == null || hours < 1) return 'now';
  if (hours < 48) return `${Math.round(hours)}h`;
  return `${Math.round(hours / 24)}d`;
}

// The poll counter each pane captured when its refresh was pressed; the button
// spins until the live counter moves past it. null = not spinning.
/** @type {Record<string, number | null>} */
const spinFloor = { pr: null, review: null };

/** Give a `role="button"` span what a real <button> has for free: a tab stop and
 *  Enter/Space activation. Without this a span-button is mouse-only, which is a
 *  keyboard trap for the refresh icons and the update-nudge dismiss. */
export function keyActivate(/** @type {HTMLElement} */ el) {
  el.tabIndex = 0;
  // Property assignment, not addEventListener: renderUpdate re-wires #updatex on
  // every snapshot, and a stacked listener would fire click N times.
  el.onkeydown = (/** @type {KeyboardEvent} */ e) => {
    if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); el.click(); }
  };
}

/*
 * A ↻ that forces a poll and spins until the poll it triggered lands.
 * `pollCount` is the pane's monotonic poll counter from the snapshot; `endpoint`
 * is the POST that pulses that poller. Used by both the PR and review panes.
 */
/** A signature of what a pane draws from, for skipping a rebuild that would
 *  change nothing.
 *
 *  **The daemon pushes a whole snapshot on every state change** — `notify` is
 *  called from about seventy places, and three running sessions measured at ~7
 *  pushes a second. A pane that rebuilds on each one destroys the node under the
 *  pointer seven times a second: `:hover` is re-targeted on every rebuild, so a
 *  highlight or a border strobes; a native `title` never gets the half second of
 *  rest it needs; and a click whose mousedown and mouseup land on two different
 *  elements is not delivered at all. That is the review row that does not open
 *  and the `continue` button that flickers.
 *
 *  **Every `_ms` field is left out on purpose.** They are measured when the
 *  snapshot is taken, so they differ on every push by construction, and none of
 *  them is drawn directly: each goes through `clock()` into a `data-clock` node
 *  that `Rail.tick` rewrites in place once a second. Keeping them would make
 *  every signature differ and the guard a no-op.
 *
 *  `drop` names the fields a *particular* pane does not draw. Passing the whole
 *  snapshot is the safe way to build one of these — a signature that lists its
 *  inputs is one refactor away from freezing its pane — but safe is not free: the
 *  rail was rebuilt on every edit an agent made, because a `PostToolUse` sweep
 *  rewrites the workspace's changed-file list and that rides the same snapshot,
 *  and the rail does not draw it. Naming what to ignore keeps "any change
 *  rebuilds" as the default and takes the churn out one pane at a time.
 *
 *  **`tools/check-drop-lists.mjs` holds `drop` to names the daemon still sends**,
 *  because those are hand-written strings matched against generated ones: rename
 *  a field in Rust and this list keeps the old spelling, drops nothing, and the
 *  pane churns again with nothing saying so.
 *
 *  Nothing checks the other half, and nothing cheaply can: whether a signature
 *  that *lists* its inputs listed them all is a question about the whole function
 *  body. The cost is a pane that freezes, and `renderRail`'s own comments name
 *  the two inputs it was missing — each found by pressing something. So prefer
 *  the whole-snapshot-plus-`drop` shape wherever stale would be worse than an
 *  extra rebuild. */
export function paintSig(/** @type {any} */ value, /** @type {string[]} */ drop = []) {
  return JSON.stringify(value, (k, v) => (k.endsWith('_ms') || drop.includes(k) ? undefined : v));
}

/** A pane's paint box: what it was last built from, and what that has cost.
 *
 * @typedef {object} PaintBox
 * @property {string | null | undefined} sig  The last signature, or `null` before the first paint.
 * @property {string} [name]    What to call this pane in `paintStats`.
 * @property {number} [n]       Rebuilds since the page loaded, or since `orchPaint`.
 * @property {string[]} [paths] Where the signature moved on the last rebuild.
 */

/** Every named box that has been asked at least once, for `paintStats`.
 *
 *  The boxes are module-level constants in the panes, so this holds them for the
 *  life of the page and never grows past the number of panes. */
const paintBoxes = new Set();

/** Whether to work out *which* field moved, which costs two parses and a walk.
 *
 *  Off by default and switched on from `orchPaint`, because the counting half is
 *  one integer add and the attributing half is not. */
let paintPaths = false;

/** The paths at which two signatures differ, as the drop lists spell them.
 *
 *  Array indices collapse to `[]`, so sixty worktrees report
 *  `workspaces[].processes[].health` once rather than sixty near-identical
 *  paths — and the leaf of that path is the bare name a `drop` entry matches.
 *  Capped, because a signature that differs everywhere has already answered the
 *  question and walking the rest of a snapshot is the cost this is measuring. */
function sigDiff(/** @type {string | null | undefined} */ before, /** @type {string} */ after) {
  if (before == null) return ['(first paint)'];
  /** @type {Set<string>} */
  const out = new Set();
  const walk = (/** @type {any} */ a, /** @type {any} */ b, /** @type {string} */ path) => {
    if (out.size >= 12 || a === b) return;
    const both = a !== null && b !== null && typeof a === 'object' && typeof b === 'object'
      && Array.isArray(a) === Array.isArray(b);
    if (!both) {
      if (JSON.stringify(a) !== JSON.stringify(b)) out.add(path || '(root)');
      return;
    }
    if (Array.isArray(a)) {
      if (a.length !== b.length) out.add(`${path}[] (length)`);
      for (let i = 0; i < Math.min(a.length, b.length); i += 1) walk(a[i], b[i], `${path}[]`);
      return;
    }
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) {
      walk(a[k], b[k], path ? `${path}.${k}` : k);
    }
  };
  try {
    walk(JSON.parse(before), JSON.parse(after), '');
  } catch {
    return ['(unparseable)'];
  }
  /* **A rebuild with nowhere to point is a rebuild for key order**, and it is
     worth its own sentence rather than an empty list. `paintSig` compares JSON
     text; this walks the parsed values by key, so the one difference it cannot
     see is the order the keys came in. The daemon has two places that can move
     without changing anything — `WorkspaceView.branches` is collected off a
     `HashSet` and never sorted, and `automation` is serialized straight from a
     `HashMap` — and a rehash of either tears down every session row and every PR
     row for a snapshot that says the same thing. Measured idle: one rail rebuild
     in 35 seconds, this and nothing else. */
  if (out.size === 0) return ['(key order only — a HashSet or HashMap in the snapshot)'];
  return [...out];
}

/** True when `value` renders the same as it did last time this box was asked.
 *
 *  The box is the pane's own `{ sig: null }`: five panes were each carrying a
 *  module-level `let xSig`, the same three lines of compare-and-remember, and the
 *  same comment with one noun changed. One name for the idiom means a reader
 *  confirms it once.
 *
 *  **`name` is what makes a rebuild attributable**, and it is why every box
 *  carries one. `paintSig` above says the unchecked half of this guard is whether
 *  a pane rebuilds for something it does not draw; the cost of that is a rail
 *  that tears down the row under the pointer several times a second, and the
 *  symptom is a hover that strobes. Nothing said which field moved, so the answer
 *  was read out of the type file and guessed at. `box.n` counts the rebuilds and
 *  `box.paths` names them — see `orchPaint`. */
export function unchanged(/** @type {PaintBox} */ box, /** @type {any} */ value, /** @type {string[]} */ drop = []) {
  const sig = paintSig(value, drop);
  paintBoxes.add(box);
  if (box.sig === sig) return true;
  box.n = (box.n ?? 0) + 1;
  if (paintPaths) box.paths = sigDiff(box.sig, sig);
  box.sig = sig;
  return false;
}

/** What each guarded pane has rebuilt, and what moved when it last did.
 *
 *  **A counter rather than a gate**, deliberately: the number that matters is per
 *  workload — three agents editing is not one agent idling — so there is no bound
 *  to deny against, and a rule nobody can run is worse than a number somebody
 *  reads. `tools/paint-check.mjs` is the thing that runs it.
 *
 *  Counts are since the page loaded, or since the last `reset`. */
function paintStats() {
  return [...paintBoxes]
    .map((b) => ({ name: b.name ?? '(unnamed)', rebuilds: b.n ?? 0, paths: b.paths ?? [] }))
    .sort((a, b) => b.rebuilds - a.rebuilds);
}

/** Read the counters, and with `true` zero them and start naming what moved.
 *
 *  Hung on the global object rather than exported to a pane, because the caller
 *  is a person at a console or `tools/paint-check.mjs` — the same reason
 *  `orchTeardown` is there. One name with two verbs: a second global for the read
 *  would be the same idea spelled twice.
 *
 *  **Arming is the half that costs**, two `JSON.parse`s and a walk per rebuild,
 *  so it stays off until somebody asks. Nothing turns it back off: a page that
 *  has been asked to measure itself is a page somebody is measuring, and it is
 *  reloaded rather than un-armed. */
window.orchPaint = (reset = false) => {
  if (reset) {
    paintPaths = true;
    for (const b of paintBoxes) {
      b.n = 0;
      b.paths = [];
    }
  }
  return paintStats();
};

/** What each keyed parent last put where — see `reconcile`. */
const keyed = new WeakMap();

/** Fill `parent` with `items`, keeping every node whose signature has not moved.
 *
 *  **`unchanged` decides whether a pane repaints; this decides what a repaint
 *  costs.** A pane that must repaint still has no business destroying the rows
 *  that did not change, and `replaceChildren` destroys all of them. The row under
 *  the pointer is the one that matters: `:hover` re-resolves onto the replacement
 *  in every engine — measured, not assumed — but the replacement starts from no
 *  hover, so `.sess`'s 120ms fade restarts and the highlight never arrives.
 *
 *  **Measured, at the rebuild rate three real sessions produce (~7/s), with the
 *  pointer parked on a row — the fraction of the time its highlight was actually
 *  painted:**
 *
 *  | how the list is rebuilt                        | chromium | webkit/gtk |
 *  | ---------------------------------------------- | -------- | ---------- |
 *  | `replaceChildren`, fresh nodes (what this was) |      0%  |       13%  |
 *  | `replaceChildren`, *same* node objects reused  |      5%  |       13%  |
 *  | this: never detach a node that is still wanted |    100%  |      100%  |
 *
 *  The middle row is why this is not three lines of caching. Re-appending the very
 *  same element still detaches and re-inserts it, and the engines treat that as a
 *  new box: keeping the object is not enough, the node has to stay where it is.
 *  `tools/hover-engine-check.mjs` is that table.
 *
 *  An item is `{ key, sig, build }`. `key` identifies the row across repaints —
 *  a session id, not an index, or a reorder renames every row. `sig` is what the
 *  row was drawn from, through `paintSig`; when it matches, the node is left
 *  alone. **`sig` has to cover the handlers too, not only the pixels**: a reused
 *  row keeps the closures it was built with, so anything an `onclick` reads from
 *  outside the row belongs in the signature or the row will act on a stale copy
 *  of it.
 *
 *  `fill(node)` is for a container whose own children are reconciled: give it a
 *  constant `sig` so the container itself is built once, and reconcile inside it.
 *
 *  A row whose `sig` did move is rebuilt and swapped in place, so it flickers —
 *  correctly, since it changed. Its neighbours do not.
 *
 *  **`motion` opens a row whose key is new and folds one whose key went**, and
 *  only when a pass does one of the two. A pass that does both is a replacement,
 *  and animating it would collapse a row and grow one in the same place.
 *
 *  **`was` is the key an item had before**, for the `starting` placeholder giving
 *  way to the session it stood for: the row takes that node's place, so it is
 *  neither new nor gone and nothing around it moves. A first fill
 *  never animates: a parent this has not seen before is a pane being drawn, not a
 *  list that changed. A row that is folding away stays where it was and is
 *  stepped over (`.leaving`), so a pass that lands during the fold does not move
 *  it to the end of the list.
 *  @param {Element} parent
 *  @param {{key: string, sig: string, build: () => Element, fill?: (node: any) => void, was?: string}[]} items
 *  @param {boolean} [motion] */
export function reconcile(parent, items, motion = false) {
  const cache = keyed.get(parent) ?? new Map();
  for (const { key, was } of items) {
    if (!was || cache.has(key) || !cache.has(was)) continue;
    cache.set(key, cache.get(was));
    cache.delete(was);
  }
  const next = new Map();
  /** @type {{ node: HTMLElement, at: number }[]} */
  const fresh = [];
  /** @type {HTMLElement[]} */
  let gone = [];
  let grow = false;
  if (motion && !settling && keyed.has(parent) && cache.size && !stillMotion()) {
    const wanted = new Set(items.map((it) => it.key));
    gone = [...cache].filter(([k, v]) => !wanted.has(k) && v.node.parentNode === parent).map(([, v]) => v.node);
    grow = !gone.length;
    if (gone.length && items.some((it) => !cache.has(it.key))) gone = [];
    for (const n of gone) n.classList.add('leaving');
  }
  const leaving = (/** @type {Node | null} */ n) => n instanceof Element && n.classList.contains('leaving');
  let cursor = parent.firstChild;
  for (const it of items) {
    while (leaving(cursor)) cursor = /** @type {ChildNode} */ (cursor).nextSibling;
    const had = cache.get(it.key);
    const reuse = had && had.sig === it.sig;
    const node = reuse ? had.node : it.build();
    // Read before the old node goes: removing it can end its animation.
    const openedFor = had && !reuse ? opening.get(had.node)?.currentTime : null;
    /* The stale node goes before the new one arrives, and the cursor steps over
       it first — `insertBefore` against a node that is no longer a child throws,
       and that is exactly what a removed cursor would be. */
    if (!reuse && had && had.node.parentNode === parent) {
      if (had.node === cursor) cursor = had.node.nextSibling;
      had.node.remove();
    }
    if (node === cursor) cursor = node.nextSibling;
    else parent.insertBefore(node, cursor);
    if (it.fill) it.fill(node);
    if (grow && !had) fresh.push({ node: /** @type {HTMLElement} */ (node), at: 0 });
    else if (typeof openedFor === 'number') fresh.push({ node: /** @type {HTMLElement} */ (node), at: openedFor });
    next.set(it.key, { node, sig: it.sig });
  }
  // Whatever is left is what this pass did not ask for, except what is folding away.
  while (cursor) {
    const after = cursor.nextSibling;
    if (!leaving(cursor)) cursor.remove();
    cursor = after;
  }
  keyed.set(parent, next);
  for (const f of fresh) growIn(f.node, undefined, undefined, f.at);
  for (const n of gone) foldOut(n);
}


/** How many rows either bottom pane will draw.
 *
 *  **A bound on the DOM, not on the truth.** Both heads count what the daemon
 *  actually found, so a repo with ninety open PRs still says ninety — this only
 *  stops the pane building ninety rows nobody scrolls to. Fifty is already what
 *  the review search asks GitHub for, so for that pane it changes nothing and only
 *  binds a configured `reviews_command` that answers with more.
 *
 *  Shared, because the two panes are a pair and a cap on one of them is the kind
 *  of number that drifts the moment it is written twice.
 */
export const QUEUE_MAX = 50;

export function refreshButton(/** @type {'pr' | 'review'} */ kind, /** @type {number} */ pollCount, /** @type {string} */ endpoint, /** @type {boolean} */ polling) {
  // Drawn, not typed — see the files-header refresh in index.html for why the
  // reload glyph is an SVG rather than U+21BB. 1em tracks the font-size setting.
  const btn = icon('rvrefresh', 1.5, 'M13.4 8A5.4 5.4 0 1 1 11.7 4', 'M12 1.6V4.3H9.3');
  btn.title = 'Refresh now';
  btn.setAttribute('role', 'button');
  keyActivate(btn);
  if (spinFloor[kind] != null && pollCount > spinFloor[kind]) spinFloor[kind] = null;
  // Two reasons to spin, and the second is the honest one: the daemon says a
  // fetch is running, whoever started it. `spinFloor` covers the gap between the
  // click and the daemon reporting the fetch, which is a round trip away.
  if (spinFloor[kind] != null || polling) btn.classList.add('spin');
  btn.onclick = (e) => {
    e.stopPropagation();               // the header's own click toggles the pane
    // Inert while it spins: the fetch it would ask for is already running.
    if (btn.classList.contains('spin')) return;
    spinFloor[kind] = pollCount;
    btn.classList.add('spin');
    call(endpoint).catch((err) => { spinFloor[kind] = null; toast(err.message, true); });
  };
  return btn;
}

// ---------------------------------------------------------------------------
// The shared vocabulary
// ---------------------------------------------------------------------------
//
// What every pane needs to say about a session, a workspace or a menu. It lived
// in `app.js` because that was the only file; the seams all reached for it, which
// is what made them seams rather than modules.

/** One attached terminal, keyed by `termKey`.
 *
 *  `term` and `fit` are xterm's, which ships no types here, so they stay `any`;
 *  everything `term.js` hangs on the entry itself is spelled out, because that is
 *  the half a typo can silently add a second copy of.
 *
 *  @typedef {{ term: any, fit: any, host: HTMLDivElement,
 *              checkout: Target, key: string,
 *              badge?: HTMLElement, sock?: WebSocket,
 *              closed?: boolean, exited?: boolean, everOpened?: boolean,
 *              needsReset?: boolean, backoff?: number, box?: string | null,
 *              reconnectTimer?: ReturnType<typeof setTimeout>,
 *              pending: (string | Uint8Array)[], pendingBytes: number,
 *              queued: (string | Uint8Array)[], queuedBytes: number,
 *              sent?: { rows: number, cols: number } | null }} TermEntry
 */

/** @type {Map<string, TermEntry>} */
export const terms = new Map();      // termKey -> a TermEntry

/** The key a terminal is held under: its checkout and its wire target.
 *
 *  **Qualified, because a target is only unique within one daemon.** `MAIN` is
 *  `"main"` in every checkout and a managed process id is `<workspace>:<name>`, so
 *  `proc:main:ng-watch` names a different pty in each one — and an unqualified map
 *  would hand you the other checkout's live terminal under this checkout's tab.
 *
 *  NUL as the separator, because it is the one byte a path cannot contain.
 *
 *  @param {{ path: string }} checkout
 *  @param {string} target
 */
export const termKey = (checkout, target) => `${checkout.path}\u0000${target}`;

/** The PR a row's words are about, if they are about one: a session parked on
 *  its PR, or one asleep with a PR. Asleep, the PR is the news, and the moon
 *  dot already says it sleeps. */
export function wordsPr(/** @type {import('../snapshot').SessionView} */ s) {
  return handedToPr(s) || (s.asleep && isStopped(s) ? prOf(s) || endedOf(s) : null);
}

/** A session whose refinement waits on you: the agent sits in `orch wait` and questions
 *  are open (`web/js/refine.js`). Claude Code ends the turn while that wait runs in
 *  the background, so without this the rail read "idle" for an agent that
 *  is blocked on you — and "working" before the wait moved to the background. */
export function refineWaiting(/** @type {import('../snapshot').SessionView} */ s) {
  return !!(s.queue.waiting && s.refine && !s.refine.finished && s.refine.open > 0);
}

/** The same for a walkthrough: a question is open on its Review tab, or the review is
 *  done and waits for you to read it. */
export function reviewWaiting(/** @type {import('../snapshot').SessionView} */ s) {
  return !!(s.queue.waiting && s.review && (s.review.open > 0 || s.review.ready));
}

/** What a session is doing, in the rail's words.
 *
 *  **Short by default, because the name is what you scan.** The state sits on the
 *  name's line and every word of it is width the name loses, so the rail says
 *  `question`, not `asked a question`, and a PR that is merely open or waiting on
 *  its checks is just its number: the ring already says PR, and only a state you
 *  act on earns words. `full` is the sentence, for the tooltip. */
export function stateLabel(/** @type {import('../snapshot').SessionView} */ s, full = false) {
  if (refineWaiting(s)) return `refine · ${s.refine?.open} open`;
  if (reviewWaiting(s)) return !full ? 'question' : s.review?.open ? 'asked a question' : 'the review is ready for you';
  const handed = wordsPr(s);
  if (handed) {
    const pr = prState(handed);
    return full || (pr !== 'open' && pr !== 'checks running') ? `#${handed.number} ${pr}` : `#${handed.number}`;
  }
  switch (s.state.state) {
    case 'starting': return 'starting';
    case 'working': return 'working';
    case 'your_turn':
      if (s.state.reason === 'asked_a_question') return full ? 'asked a question' : 'question';
      if (s.state.reason === 'needs_permission') return full ? 'needs permission' : 'permission';
      if (s.state.reason === 'needs_sign_in') return full ? 'needs you to sign in' : 'sign in';
      if (s.state.reason === 'ready') return 'ready';
      // Said rather than folded into "idle", because it is the opposite
      // claim: the turn did not complete, you stopped it, and there is more of it
      // owed. Same word the resume nudge uses about a session it offers to continue.
      if (s.state.reason === 'interrupted') return 'interrupted';
      return 'idle';
    case 'build_failing': return s.state.summary || 'build failing';
    case 'error': return s.state.message || 'error';
    // One word for both: a session whose process ended and one archived by a
    // restart are the same thing to you, a conversation you are not in.
    case 'exited':
      if (s.asleep) return 'sleeping';
      return s.killed ? 'stopped' : 'archived';
    case 'archived':
      if (s.asleep) return 'sleeping';
      if (s.killed) return 'stopped';
      return s.state.resumable ? 'archived' : 'archived, transcript only';
    default: return /** @type {{ state: string }} */ (s.state).state;
  }
}

/** Dot colours are shared across every row so one legend covers them all (§9). */
export function dotClass(/** @type {import('../snapshot').SessionView} */ s) {
  const k = s.state.state;
  // Blocked on you, whatever the turn says: see `refineWaiting`.
  if (refineWaiting(s) || reviewWaiting(s)) return 'blocked';
  if (k === 'build_failing' || k === 'error') return 'build';
  /* **No `pr` branch any more; the ring says that instead.** This used to return
     `pr` whenever `handedToPr` answered, which made the hollow dot a *state* — it
     appeared only while the session was parked and vanished the moment it did
     anything. `hasPr` is a separate class on the same element now, so the two
     facts stack rather than overwrite one another. What is left here is severity:
     a parked PR row takes its colour from the PR, which is the only state it has
     to show. */
  const parked = handedToPr(s);
  if (parked) return prSeverity(parked) || 'pr';
  /* `ready` is not blocked, and this was the one predicate that thought it was.
     `stateClass` below and the daemon's `wants_attention` both read
     `your_turn && reason !== 'ready'`; this read `your_turn`. So a session that
     had only just resumed wore the attention colour while the bar deliberately
     left it out of the count — the dot shouting about the one thing the rail had
     decided not to shout about. */
  if (k === 'your_turn') return turnClass(s.state.reason);
  /* No colour of its own for a session started as a pass. It used to wear azure
     ahead of its state, on the reasoning that "already being handled" outranks
     what the session is doing — which stopped being true the moment a pass meant
     a pane you sit in as often as a run nobody watches. The state is the signal. */
  if (k === 'working' || k === 'starting') return 'working';
  // The error colour: something ended it, and it waits on you to resume it.
  if (s.killed && (k === 'archived' || k === 'exited')) return 'build';
  // A moon, not the archived dash: it is coming back, and a press brings it.
  if (s.asleep && (k === 'archived' || k === 'exited')) return 'sleeping';
  if (k === 'archived' || k === 'exited') return 'archived';
  return 'idle';
}

export function stateClass(/** @type {import('../snapshot').SessionView} */ s) {
  const k = s.state.state;
  if (refineWaiting(s) || reviewWaiting(s)) return 'blocked';
  if (k === 'build_failing' || k === 'error') return 'build';
  // Killed is the error colour; sleeping is not an error, so it takes none.
  if (isStopped(s)) return s.killed ? 'build' : '';
  // The same severity the dot takes, so the words and the dot cannot disagree.
  const parked = handedToPr(s);
  if (parked) return prSeverity(parked) || 'pr';
  if (k === 'your_turn') {
    const c = turnClass(s.state.reason);
    return c === 'idle' ? '' : c;
  }
  return '';
}

/** The colour of a turn that is yours, by why it is yours.
 *
 *  **A finished turn is green, and amber is kept for a blocked agent.** The two
 *  were one colour, so a session that had only finished its work looked exactly
 *  like one stuck on a question or a permission prompt, and the rail could not say
 *  which of them needs you now. `ready`, a session that has only just resumed, is
 *  idle, for the reason `dotClass` gives.
 *
 *  @param {import('../snapshot').TurnReason} reason */
function turnClass(reason) {
  if (reason === 'ready') return 'idle';
  return reason === 'turn_complete' ? 'done' : 'blocked';
}

/** Idle time worth surfacing. A session you opened and have not typed into is
 *  idle, but shouting about it the moment you open it is noise. */
export const isWaiting = (/** @type {import('../snapshot').SessionView} */ s) => s.wants_attention;

/** Whether a drawer process still runs: a shell until it exits, a managed process
 *  until its health says dead. A failing one still runs. The drawer's tabs and the
 *  rail's arcs ask the same question, so it is answered once. */
export const isRunning = (/** @type {import('../snapshot').ProcessView} */ p) =>
  p.kind.kind === 'shell' ? p.kind.exit_code == null : p.health.health !== 'dead';

/**
 * A menu at the cursor. `items` are `[label, extraClass, handler]`; a null
 * handler renders the row disabled, so right-clicking a session that has
 * already ended still says what the menu would have offered. A list in place of
 * the handler is a second level, opened beside the row.
 *
 * @typedef {[string, string | null, (() => void) | null | MenuItem[]]} MenuItem
 */
/** Put text on the clipboard, whatever the webview allows.
 *
 *  WebKitGTK refuses the async clipboard API in a webview often enough that its
 *  `NotAllowedError` was showing up as a toast that read like a bug. The old
 *  `execCommand` path has no permission to refuse: inside a user gesture it just
 *  copies, which is what a keypress or a menu item is.
 *
 *  Here rather than in `term.js` because the rail's `copy id` needs the same two
 *  attempts, and the fallback is the part that is easy to get subtly wrong. */
export async function copyText(/** @type {string} */ text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch (e) { /* fall through to the one that works */ }
  try {
    const ta = el('textarea');
    ta.value = text;
    // Off-screen rather than hidden: a `display:none` textarea cannot be selected.
    ta.style.cssText = 'position:fixed;top:-1000px;opacity:0';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    ta.remove();
    if (!ok) throw new Error('refused');
    return true;
  } catch (e) {
    toast('this window is not allowed to write to the clipboard', true);
    return false;
  }
}

/** What each copying menu row copies, by its handler. @type {WeakMap<Function, string>} */
const copying = new WeakMap();

/** A menu row that copies `text`, greyed when there is none.
 *
 *  **It says so itself**: the row you pressed turns into "Copied" while the menu
 *  fades, in place of a toast at the other end of the window. A copy with no menu
 *  to answer in still toasts, and a refused one always does (`copyText`).
 *  @param {string} label @param {string | null | undefined} text @returns {MenuItem} */
export function copyRow(label, text) {
  if (!text) return [label, null, null];
  const run = () => {};
  copying.set(run, text);
  return [label, null, run];
}

/** How long the menu stays to be read once it says "Copied". */
const COPIED_MS = 420;

async function copyFrom(/** @type {HTMLElement} */ item, /** @type {string} */ text) {
  const ok = await copyText(text);
  // Dismissed while the clipboard was asked: another menu may be up by now.
  if (!item.isConnected || !menuOpen()) return;
  if (!ok) return closeMenu();
  item.classList.add('copied');
  item.replaceChildren(icon('', 1.8, 'M3.5 8.5l3 3 6-7'), 'Copied');
  shutMenu(COPIED_MS);
}

/** What a menu calls an agent, and the pane header beside the session's name. */
export const AGENT_LABEL = /** @type {Record<import('../repo').Agent, string>} */ ({ claude: 'Claude Code', codex: 'Codex', agy: 'Antigravity' });

/** What a menu calls the forge: "open on GitHub". Keyed on the kind, so a second
 *  forge is a line here rather than a word to find in every menu. */
export const FORGE_LABEL = /** @type {Record<import('../repo').ForgeKind, string>} */ ({ github: 'GitHub' });

export function openMenu(/** @type {MouseEvent} */ ev, /** @type {MenuItem[]} */ items) {
  ev.preventDefault();
  const menu = $('ctxmenu');
  menuAnchor?.removeAttribute('data-menu-open');
  // One still saying "Copied" would sit under the new one.
  for (const old of document.querySelectorAll('body > .ctxmenu.fading')) old.remove();
  menuAnchor = /** @type {HTMLElement} */ (ev.currentTarget || ev.target);
  // The row the menu is about stays marked while it is open, so a menu opened over
  // a list of look-alike rows says which one it will act on.
  menuAnchor.setAttribute('data-menu-open', '');
  menu.replaceChildren(...items.map(menuRow));
  // Un-hidden before it is measured, or there is no box to clamp.
  menu.hidden = false;
  const box = menu.getBoundingClientRect();
  // Keyboard activation reports no cursor, so hang it off the button instead of
  // pinning it to the top-left corner.
  let { clientX: x, clientY: y } = ev;
  if (!x && !y) {
    const r = /** @type {HTMLElement} */ (ev.currentTarget || ev.target).getBoundingClientRect();
    [x, y] = [r.left, r.bottom];
  }
  const left = Math.min(x, window.innerWidth - box.width - 6);
  const top = Math.min(y, window.innerHeight - box.height - 6);
  menu.style.left = `${left}px`;
  menu.style.top = `${top}px`;
  /* It grows out of the corner nearest the pointer: a menu pushed left or up by
     the window edge grows from its right or bottom, where the pointer is. */
  menu.style.transformOrigin = `${left < x - 1 ? 'right' : 'left'} ${top < y - 1 ? 'bottom' : 'top'}`;
}

/** Show the keyboard legend, or put it away if it is already up.
 *
 *  Here rather than in `app.js` for the reason [`closeLegend`] gives, and one
 *  function rather than three `hidden = !hidden` lines, because the focus it
 *  borrows has to be given back on every way out — and a toggle written in four
 *  places is a toggle where one of them forgets. */
export function toggleLegend() {
  if ($('keyhelp').hidden) {
    borrowFocus('legend');
    $('keyhelp').hidden = false;
  } else closeLegend();
}

/** Dismiss the keyboard legend.
 *
 *  Here rather than in `app.js`, which owns the overlay, because the settings
 *  panel closes it too and `settings` cannot reach back up to the app layer —
 *  the same reason `closeMenu` lives down here. */
export function closeLegend() {
  if (!$('keyhelp').hidden) {
    $('keyhelp').hidden = true;
    leave($('keyhelp'));
  }
  returnFocus('legend', $('keyhelp'));
}

/* ---------------------------------------------------------------------------
 * Who gets the keyboard back
 * ------------------------------------------------------------------------- */

/** What had the keyboard when each open dialog took it, by the dialog's name.
 *
 *  **A map rather than a stack**, because the dialogs nest in more than one
 *  order: the finder opens the file viewer, the viewer opens the editor, and any
 *  of them can raise a confirm on the way out. A stack would be right only while
 *  they closed in the order they opened.
 */
/** @type {Map<string, HTMLElement>} */
const focusReturn = new Map();

/** Remember what has the keyboard, before a dialog takes it.
 *
 *  **Called on open, and ignored if that dialog already holds a record.** The
 *  finder's `open` is also its mode switch — Shift-Shift while it is up — and a
 *  second borrow there would record the finder's own input box as the thing to go
 *  back to, which is a dialog that closes into itself.
 *
 *  `document.body` is not somewhere to return to: it is what the engine focuses
 *  when nothing is focused, so recording it would let a later close steal the
 *  keyboard from wherever it had legitimately gone.
 */
/* `from` is the dialog itself, on both halves. Borrowing never saves an element
   inside it: a dialog closed by something other than its own Escape and opened
   again straight after still had its own box focused, and saved that as the way
   back. */
export function borrowFocus(/** @type {string} */ who, /** @type {HTMLElement | null} */ from = null) {
  if (focusReturn.has(who)) return;
  const on = document.activeElement;
  if (on && on !== document.body && !(from && from.contains(on))) focusReturn.set(who, /** @type {HTMLElement} */ (on));
}

/** Give the keyboard back to whatever [`borrowFocus`] saw, and forget it.
 *
 *  `from` is the dialog's own element, and it is what makes this safe to call on
 *  every close path. Focus is handed back only when the dialog still holds it, or
 *  when nothing does — which is the state hiding the dialog leaves behind, and
 *  the whole of the defect this exists for (#27): the keystrokes after `Escape`
 *  went nowhere, and the pane had to be clicked.
 *
 *  What is refused is the other case: a close that has already put the keyboard
 *  somewhere on purpose, which several of these do.
 *
 *  Call it **after** the dialog is hidden. The element is checked for still being
 *  in the document because a pane can be torn down while a dialog sits over it,
 *  and `focus()` is wrapped because a disposed terminal's textarea throws.
 */
export function returnFocus(/** @type {string} */ who, /** @type {HTMLElement | null} */ from = null) {
  const back = focusReturn.get(who);
  focusReturn.delete(who);
  const on = document.activeElement;
  if (on && on !== document.body && !(from && from.contains(on))) return;
  // Nothing to go back to leaves the keyboard in a hidden box, so it goes where
  // typing is meant to land instead: the session's terminal (`onNoFocusBack`). Not
  // drawn is nothing too: the terminal of a session that ended meanwhile is only hidden.
  if (!back?.getClientRects().length) {
    noFocusBack?.();
    return;
  }
  try {
    back.focus();
  } catch (e) { /* disposed while the dialog was up */ }
}

/** @type {(() => void) | null} */
let noFocusBack = null;
/** Where the keyboard goes when a dialog closes with nothing saved to return to.
 *  `app.js` hands it the terminal's focus, which this module cannot import. */
export function onNoFocusBack(/** @type {() => void} */ fn) { noFocusBack = fn; }

/** Each submenu row's "close now", so opening one level can shut its siblings.
 *  @type {WeakMap<Element, () => void>} */
const closeLevel = new WeakMap();

/** One row of a menu, or a row that opens a second level beside it. */
function menuRow(/** @type {MenuItem} */ [label, cls, handler]) {
  const item = el('button', 'ctxmenu-item' + (cls ? ` ${cls}` : ''), label);
  item.setAttribute('role', 'menuitem');
  if (!Array.isArray(handler)) {
    const text = handler && copying.get(handler);
    if (text) item.onclick = () => void copyFrom(item, text);
    else if (handler) item.onclick = () => { closeMenu(); handler(); };
    else item.disabled = true;
    return item;
  }
  /* **Inside `#ctxmenu`, not a second menu beside it.** The outside-click, scroll
     and blur dismissals all ask whether something is in `#ctxmenu`, so a level
     that lives there is covered by every one of them for free. Opened on hover for
     a mouse, on click for a touchpad tap, and on → for a keyboard, and closed by
     leaving the row or ←; Escape closes the whole menu as it always has. */
  const sub = el('div', 'ctxmenu ctxmenu-sub');
  sub.setAttribute('role', 'menu');
  sub.hidden = true;
  sub.append(...handler.map(menuRow));
  item.classList.add('ctxmenu-parent');
  item.setAttribute('aria-haspopup', 'menu');
  item.setAttribute('aria-expanded', 'false');
  const show = (/** @type {boolean} */ on) => {
    sub.hidden = !on;
    item.setAttribute('aria-expanded', String(on));
    if (!on) return;
    /* **One level open per menu.** Leaving a row closes its level after a grace,
       so a pointer moving down the list opened the next level while the last one
       was still up, and two sat side by side. The grace is for the way *into*
       a level; reaching a sibling means you left, so that one goes at once. */
    for (const other of group.parentElement?.children ?? []) {
      if (other !== group) closeLevel.get(other)?.();
    }
    /* Beside the row, or on its other side when there is no room; never off-screen.
       Overlapping the row by a couple of pixels rather than leaving a gap: the
       pointer on its way across would otherwise leave the row, over the menu's own
       padding, and close the level before it got there. */
    const r = item.getBoundingClientRect();
    const box = sub.getBoundingClientRect();
    const right = r.right - 2;
    sub.style.left = `${right + box.width + 6 > window.innerWidth ? Math.max(6, r.left - box.width + 2) : right}px`;
    sub.style.top = `${Math.min(r.top - 5, window.innerHeight - box.height - 6)}px`;
  };
  const group = el('div', 'ctxmenu-group');
  // A moment's grace on leaving, so a pointer cutting a corner on its way to the
  // level does not shut it; coming back inside cancels the close.
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let leaving;
  /* And a moment's patience on entering while a sibling's level is up: the corner
     cut to that level crosses this row, and opening at once shut the level the
     pointer was on its way to. Resting here still opens it; passing over does not. */
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let entering;
  closeLevel.set(group, () => { clearTimeout(leaving); clearTimeout(entering); show(false); });
  group.onmouseenter = () => {
    clearTimeout(leaving);
    const siblingOpen = [...group.parentElement?.children ?? []].some((o) =>
      o !== group && o.querySelector(':scope > .ctxmenu-sub:not([hidden])'));
    if (siblingOpen) entering = setTimeout(() => show(true), 150);
    else show(true);
  };
  group.onmouseleave = () => {
    clearTimeout(entering);
    leaving = setTimeout(() => show(false), 200);
  };
  // Opens, never toggles: a mouse has already hovered it open by the time it
  // clicks, so a toggle shut the level under the pointer that reached for it.
  item.onclick = () => show(true);
  item.onkeydown = (e) => {
    if (e.key !== 'ArrowRight') return;
    e.preventDefault();
    show(true);
    /** @type {HTMLElement | null} */ (sub.querySelector('.ctxmenu-item:not(:disabled)'))?.focus();
  };
  sub.onkeydown = (e) => {
    if (e.key !== 'ArrowLeft') return;
    e.preventDefault();
    show(false);
    item.focus();
  };
  group.append(item, sub);
  return group;
}

export function closeMenu() { shutMenu(0); }

function shutMenu(/** @type {number} */ hold) {
  const menu = $('ctxmenu');
  if (!menu.hidden && menuAnchor) closed = { on: menuAnchor, at: performance.now() };
  if (!menu.hidden) fadeCopy(menu, hold);
  menu.hidden = true;
  // A panel set its own width; a context menu opened next sizes to its items.
  menu.classList.remove('panel');
  menu.style.width = '';
  menuAnchor?.removeAttribute('data-menu-open');
  menuAnchor = null;
}

/** A closing menu fades out as a detached copy.
 *
 *  **The menu itself is hidden at once**, as it always was: every caller and the
 *  e2e flows read `#ctxmenu.hidden` straight after a close, and the next menu
 *  opens into the same element. The copy has no id and is `inert`, so nothing
 *  can find it or click it while it goes. `hold` keeps it readable first, for a
 *  row that answered, and that part is there without motion too. */
function fadeCopy(/** @type {HTMLElement} */ menu, /** @type {number} */ hold) {
  const still = stillMotion();
  if (still && !hold) return;
  const width = menu.getBoundingClientRect().width;
  const ghost = /** @type {HTMLElement} */ (menu.cloneNode(true));
  ghost.removeAttribute('id');
  for (const n of ghost.querySelectorAll('[id]')) n.removeAttribute('id');
  ghost.inert = true;
  ghost.classList.add('fading');
  // The label that answered is shorter than the one it replaced.
  ghost.style.width = `${width}px`;
  document.body.appendChild(ghost);
  /* **No transform under an open level.** One makes the menu the containing block of
     its `position:fixed` levels, from the first frame and through the delay too, so
     the level moves and its menu clips it: "Copied" was there and not on screen. */
  const flat = still || !!ghost.querySelector('.ctxmenu-sub:not([hidden])');
  ghost.animate([{ opacity: 1 }, flat ? { opacity: 0 } : { opacity: 0, transform: 'scale(.97)' }],
    { duration: still ? 1 : 110, delay: hold, easing: 'ease-in', fill: 'forwards' })
    .finished.catch(() => {}).finally(() => ghost.remove());
}

/** Whether the menu was open on `anchor` a moment ago.
 *
 *  A press on the button that opened a panel closes it on `pointerdown`, before
 *  the button's own click — so without this the click opens it straight back
 *  up, and the button could never put its own panel away. */
/** @type {{ on: HTMLElement | null, at: number }} */
let closed = { on: null, at: 0 };
export const justClosedOn = (/** @type {HTMLElement} */ anchor) =>
  closed.on === anchor && performance.now() - closed.at < 400;

/** The menu as a panel over a rail button: `rows` in it, as wide as the rail,
 *  opening upward from `anchor`.
 *
 *  **The menu element, not a second popup**, so every way a menu is dismissed —
 *  a press outside it, a scroll under it, the window losing focus, Escape —
 *  dismisses this too, and nothing here has to repeat them. */
export function openPanel(/** @type {HTMLElement} */ anchor, /** @type {HTMLElement[]} */ rows) {
  const menu = $('ctxmenu');
  menuAnchor?.removeAttribute('data-menu-open');
  menuAnchor = anchor;
  anchor.setAttribute('data-menu-open', '');
  menu.replaceChildren(...rows);
  menu.classList.add('panel');
  menu.hidden = false;
  const a = anchor.getBoundingClientRect();
  // The rail's width less the 8px the rows are inset by, not the button's own.
  const f = (anchor.closest('.rail') ?? anchor).getBoundingClientRect();
  menu.style.left = `${f.left + 8}px`;
  menu.style.width = `${f.width - 16}px`;
  menu.style.top = `${Math.max(6, a.top - menu.getBoundingClientRect().height - 6)}px`;
  // It opens upward from the button, so it grows from its bottom edge.
  menu.style.transformOrigin = 'center bottom';
}

/** What the open menu is pointing at, so a scroll can tell "the row this menu
 *  belongs to moved" from "a terminal three panes away printed a line". */
/** @type {HTMLElement | null} */
let menuAnchor = null;

export function sessionsOf(/** @type {string | null} */ wsId, state = snap) {
  return state.sessions.filter((s) => s.workspace === wsId);
}

/* A session is one of two things: active, or a past conversation you can come
 * back to. The daemon's `exited` and `archived` are the same fact from here, and
 * neither is a state worth a word of its own in the rail. */
/** Owed a resume you start: killed by a signal orchd did not send, or put to sleep
 *  for a fold or for being idle. Its row stays among the live ones, and the centre
 *  pane offers Resume rather than a terminal. */
export const isStopped = (/** @type {import('../snapshot').SessionView} */ s) =>
  (!!s.killed || s.asleep) && (s.state.state === 'archived' || s.state.state === 'exited');

export const isArchived = (/** @type {import('../snapshot').SessionView} */ s) =>
  (s.state.state === 'archived' || s.state.state === 'exited') && !s.killed && !s.asleep;

/** `spawn::PENDING_WORKTREE`: the workspace a worktree session sits in until
 *  `SessionStart` reports the name Claude Code gave it. */
const PENDING_WORKTREE = '\u2026creating';

/** A worktree Claude Code has not named yet (§2): the daemon knows the session
 *  before it knows where it lives. */
export const pending = (/** @type {import('../snapshot').SessionView} */ s) => s.workspace === PENDING_WORKTREE;

/* A finished session that never had a turn wrote no transcript, so there is no
 * conversation to come back to — `claude --resume` answers "no conversation
 * found" and exits. Listing one is offering something that cannot work, so the
 * archive is conversations, not every session that ever stopped. */
export const isConversation = (/** @type {import('../snapshot').SessionView} */ s) => isArchived(s) && s.has_transcript;

/** Newest first: `created_ms` is an age, so the smallest number is the newest. */
export const byNewest = (/** @type {import('../snapshot').SessionView} */ a, /** @type {import('../snapshot').SessionView} */ b) => a.created_ms - b.created_ms;

export function currentSession() {
  return snap.sessions.find((s) => s.id === selected) || null;
}

/** The workspace the right pane describes: the one you are working in.
 *
 *  Deliberately not `currentWorkspaceId`, which falls back to main so the drawer
 *  and the shell button always have somewhere to act. A file list has no such
 *  duty: main's tree is not "your changes" just because you closed your session,
 *  and a pane still listing a finished session's work reads as live. */
export function activeWorkspaceId() {
  const s = currentSession();
  return s && !isArchived(s) ? s.workspace : null;
}

/** The two questions every pane asks the workspace list. */
/* The two questions every pane asks the workspace list.
   `state` defaults to the active checkout's snapshot, which is what every pane
   that follows the selection wants. The rail passes the checkout's own, because
   it draws all of them. One spelling either way: a second pair of functions for
   "but in that checkout" is how the two answers drift apart. */
export const mainWorkspace = (state = snap) => state.workspaces.find((w) => w.is_main);
export const workspaceById = (/** @type {string | null} */ id, state = snap) => state.workspaces.find((w) => w.id === id);

export function currentWorkspaceId() {
  const s = currentSession();
  if (s) return s.workspace;
  return mainWorkspace()?.id ?? null;
}

/* One create at a time, and the `+` says so.
 *
 * A session is a worktree, a set of repo hooks and a `claude` boot, which is
 * seconds during which the rail had nothing new on it — so the second press was
 * the reasonable thing to do and it made a second session. Blocked here rather
 * than at the buttons because the keyboard map calls the same two functions
 * (`MOD⇧N`, `MOD N`), and a guard on the click alone would leave the chord able
 * to do what the button refuses.
 *
 * It does not replace the daemon's own refusals: main is exclusive
 * (`refuse_if_occupied`) and says so with a disabled `+`. This is about the gap
 * *before* any of that state exists. */
/** @type {string | null} */
let creatingWhat = null;
export const creating = () => creatingWhat;

/** Which checkout the create in flight belongs to, so the rail can put its
 *  placeholder row in the right block rather than in whichever one is first.
 *
 *  A second value beside `creatingWhat` rather than a shape, because every reader
 *  wants one or the other: the buttons and the centre pane ask *whether*, and only
 *  the rail asks *where*.
 */
/** @type {string | null} */
let creatingWhere = null;
export const creatingIn = () => creatingWhere;

/** The sessions the checkout already had at the press, so one that turns up before
 *  the create answers can be told from them.
 *  @type {Set<string>} */
let creatingKnown = new Set();
/** What the last create made. Kept after the create is over, because the paint that
 *  hands the placeholder's place to the session can be the one that follows it.
 *  @type {string | null} */
let createdId = null;

/** Which of `sessions` takes the placeholder's place in the rail, if any.
 *
 *  The snapshot and the answer to the create race. Until the answer names the
 *  session, the newest one that was not there at the press stands in for it: an
 *  agent starting a session in that same window can be taken for yours, and then
 *  yours opens as a new row.
 *  @param {string} path @param {import('../snapshot').SessionView[]} sessions */
export function placeholderHeir(path, sessions) {
  if (createdId) return createdId;
  if (creatingWhere !== path) return null;
  return sessions.filter((s) => !creatingKnown.has(s.id)).sort(byNewest)[0]?.id ?? null;
}

/** How long a create waits for the snapshot that holds its session. A bound for a
 *  dropped socket, not a delay: the snapshot is normally milliseconds away. */
const LANDING_MS = 5000;
/** @type {{ path: string, id: string, done: () => void } | null} */
let landing = null;
const hasSession = (/** @type {string} */ path, /** @type {string} */ id) =>
  !!snapshotOf(path)?.sessions.some((s) => s.id === id);

/** Resolve once `path`'s snapshot holds session `id`.
 *  @param {string} path @param {string} id @returns {Promise<void>} */
function landed(path, id) {
  if (hasSession(path, id)) return Promise.resolve();
  return new Promise((resolve) => {
    const done = () => { clearTimeout(timer); landing = null; resolve(); };
    const timer = setTimeout(done, LANDING_MS);
    landing = { path, id, done };
  });
}

/** Whether the centre pane is still about the create in flight.
 *
 *  **A create is not a modal, and it used to behave like one.** The overlay covers
 *  the terminal region for as long as the POST takes — a fetch, an 18k-file
 *  checkout and a `claude` boot — and it covered it whichever session you picked,
 *  so the rail answered a click and the pane went on saying `creating a worktree`.
 *  Nothing was ever blocked; there was simply nothing to see.
 *
 *  So the overlay belongs to the placeholder row rather than to the app: it is up
 *  while the create is what you are looking at, and picking any session says you
 *  are looking at something else. The placeholder row puts it back — see
 *  `startingRow`, which is a button now for exactly that reason.
 */
let startingWatched = false;
/** Whether the new session takes the pane when it arrives. Separate from
 *  `startingWatched`, because **the press no longer shows the placeholder.** It
 *  did, and the session you were in left the screen for the ten seconds of the
 *  cut, which is exactly when you go on reading it. So the pane stays where it is
 *  and the new session takes over when it is up, unless you went to another
 *  session in between, which says you are busy somewhere else. */
let startingFollow = false;
/** Whether session `id` is the one the last create made. */
export const justCreated = (/** @type {string} */ id) => !creatingKnown.has(id);
export const startingShown = () => startingWatched && creatingWhat !== null;
export function watchStarting(/** @type {boolean} */ on) {
  startingWatched = on;
  if (on) startingFollow = true;
  for (const fn of creatingListeners) fn(creatingWhat);
}

/** @type {((what: string | null) => void)[]} */
const creatingListeners = [];
export function onCreatingChange(/** @type {(what: string | null) => void} */ fn) { creatingListeners.push(fn); }

/** Run `go` as the one create in flight, or say what is already going.
 *
 *  Announced rather than rendered, on the seam `setDrawerCollapsed` uses: this
 *  layer must not reach into the rail that sits on it. Announced *both* ways,
 *  because the interesting frame is the one where the button goes dead — the
 *  snapshot that would have redrawn it is not promised to arrive while a worktree
 *  is being cut.
 *
 *  `go` answers with the new session's id, or nothing when it failed. **The create
 *  is over when the rail can draw that session, not when the request answers**:
 *  ending it in between folds the placeholder and opens the row a moment later. */
async function asTheOnlyCreate(/** @type {string} */ what, /** @type {Target} */ where, /** @type {() => Promise<string | undefined>} */ go) {
  if (creatingWhat) {
    toast(`still ${creatingWhat}`);
    return;
  }
  creatingWhat = what;
  creatingWhere = where.path;
  creatingKnown = new Set(snapshotOf(where.path)?.sessions.map((s) => s.id));
  createdId = null;
  // The placeholder only when there is nothing else on screen to keep; the new
  // session follows when it is up, either way.
  startingWatched = !selected;
  startingFollow = true;
  for (const fn of creatingListeners) fn(creatingWhat);
  try {
    createdId = await go() ?? null;
    if (createdId) await landed(where.path, createdId);
  } finally {
    creatingWhat = null;
    creatingWhere = null;
    for (const fn of creatingListeners) fn(null);
  }
}

/** @param {string} workspace
 *  @param {Target} [where] the checkout to create in; the active one by default
 *  @param {import('../repo').Agent} [agent] which agent; the one picked last when absent */
export async function newSession(workspace, where, agent) {
  const target = where ?? activeCheckout();
  await asTheOnlyCreate('starting a session', target, async () => {
    try {
      const r = await callOn(target, '/api/session', agent ? { workspace, agent } : { workspace });
      if (startingWatched || startingFollow) setPendingSelect(r.session);
      return r.session;
    } catch (e) {
      toast(reason(e), true);
    }
  });
}

/** Claude Code names the worktree unless you shift-click and name it yourself.
 *  Naming one every time is friction for something you rarely refer to by
 *  name, and an unnamed one cannot collide with an archived worktree either. */
/** @param {boolean} [named]
 *  @param {Target} [where] the checkout to cut the worktree in
 *  @param {import('../repo').Agent} [agent] which agent; the one picked last when absent */
export async function newWorktree(named, where, agent) {
  let name = null;
  if (named) {
    name = await promptBox('Worktree name', {
      placeholder: 'blank to let Claude name it',
      ok: 'Create',
    });
    // Cancel means cancel; blank means auto.
    if (name === null) return;
    name = name.trim() || null;
  }
  // Claimed after the name box, not before: the prompt is open for as long as you
  // take to type, and holding the claim across it would disable the `+` on a
  // dialog you might cancel.
  const target = where ?? activeCheckout();
  await asTheOnlyCreate(name ? `creating worktree ${name}` : 'creating a worktree', target, async () => {
    try {
      const r = await callOn(target, '/api/worktree', { ...(name ? { name } : {}), ...(agent ? { agent } : {}) });
      /* **Only if you are still watching it.** Landing you on what you asked for is
         right when you waited for it and wrong when you did not: a worktree cut is
         ten seconds, being able to work in those ten seconds is the point, and a
         pane taken back at a moment you did not choose is the same interruption the
         overlay used to be. Decided here rather than where the selection is applied,
         because this is the line that asks for it — and by then `creating` has
         already been cleared by the `finally` below, so nothing downstream can still
         tell the two cases apart. */
      if (startingWatched || startingFollow) setPendingSelect(r.session);
      toast(name ? `creating worktree ${name}` : 'creating worktree');
      return r.session;
    } catch (e) {
      toast(reason(e), true);
    }
  });
}

/** Open a shell in the current workspace's drawer, with `input` typed into it
 *  when given: a `! command` an agent asked you to run. Typed, not run: Enter is
 *  yours, because the click that got here is a plain click on a line of output.
 *
 *  @param {string} [input] */
export async function newShell(input) {
  const wsId = currentWorkspaceId();
  if (!wsId) return;
  drawerTouched = true;
  // You pressed + to work in a shell; a collapsed drawer would hide the one you
  // just asked for.
  if (drawerCollapsed) setDrawerCollapsed(false);
  try {
    const r = await call(`/api/workspace/${encodeURIComponent(wsId)}/shell`, input ? { input } : undefined);
    selectedProc[wsKey(wsId)] = r.process;
    // You pressed + to type in it. The pty does not exist until the daemon says
    // so, so this is claimed here and spent when the terminal appears.
    pendingProcFocus = r.process;
    // The snapshot with it in has usually landed already, so ask for the render
    // rather than waiting for one that has been.
    redrawDrawer();
  } catch (e) {
    toast(reason(e), true);
  }
}

// The daemon decides this, not the user agent string: it is the side that knows
// whether it is being shown in a window it owns or in somebody's browser tab.
//
// The commands go over the same authenticated HTTP the rest of the UI uses,
// and the daemon — running inside the desktop process — calls Tauri's window
// API in Rust. No IPC bridge, so nothing here depends on which port we bound.
export const CHROME = window.__ORCH__.chrome || 'none';


/** Whether the daemon is running on macOS. Told, not sniffed. */
export const IS_MAC = window.__ORCH__.platform === 'mac';

/** The modifier the app's own chords wear: ⌘ on a Mac, Ctrl elsewhere. */
export const MOD_LABEL = IS_MAC ? '⌘' : 'Ctrl';

/** A pane with nothing to list: an icon, a title, one sentence, and at most one
 *  action, centred. One shape for every empty pane, so "nothing here" and "this
 *  broke, try again" read as the same kind of answer wherever they appear.
 *  @param {{ glyph: string[], title: string, text?: string, action?: { label: string, glyph?: string[], run: () => void } }} o */
export function emptyState({ glyph, title, text, action }) {
  const box = el('div', 'estate');
  box.append(icon('estate-ic', 1.4, ...glyph), el('div', 'estate-t', title));
  if (text) box.append(el('div', 'estate-s', text));
  if (action) {
    const b = iconLabel('button', 'dvbtn', action.label, ...(action.glyph ?? []));
    b.onclick = (e) => { e.stopPropagation(); action.run(); };
    box.append(b);
  }
  return box;
}
/** `emptyState` for a pane that is still finding out: a spinner where the icon
 *  goes and a title, no sentence, so swapping to the answer does not move it.
 *  A live region, as nothing else tells a screen reader the list is on its way. */
export function loadingState(/** @type {string} */ title) {
  const box = el('div', 'estate');
  box.append(spinner(), el('div', 'estate-t quiet', title));
  box.setAttribute('aria-live', 'polite');
  return box;
}

/** The one-row state for the short lists at the foot of the rail (PRs, reviews),
 *  where `emptyState` would take more room than the rows it stands in for. A
 *  glyph, or a spinner when there is none yet to show, a title and at most one
 *  action, as a link rather than a button so the row stays quiet.
 *  @param {{ glyph: string[] | null, title: string, action?: { label: string, run: () => void } }} o */
export function quietState({ glyph, title, action }) {
  const box = el('div', 'qstate');
  box.append(glyph ? icon('estate-ic', 1.4, ...glyph) : spinner(), el('span', null, title));
  if (!glyph) box.setAttribute('aria-live', 'polite');
  if (action) {
    const b = el('button', 'qstate-a', action.label);
    b.setAttribute('type', 'button');
    b.onclick = (e) => { e.stopPropagation(); action.run(); };
    box.append(b);
  }
  return box;
}

/** The glyphs those states draw: a page for nothing changed, a circled `!` for a
 *  fault, a pull request for no PRs and a tray for no reviews. */
export const GLYPH = {
  page: ['M4 1.75h5.5L12.5 4.75v9.5H4z', 'M9.5 1.75v3h3'],
  fault: ['M8 1.75a6.25 6.25 0 1 0 0 12.5a6.25 6.25 0 1 0 0-12.5', 'M8 4.8v4', 'M8 11.2h.01'],
  pr: ['M4 2a1.5 1.5 0 1 0 0 3a1.5 1.5 0 1 0 0-3', 'M4 11a1.5 1.5 0 1 0 0 3a1.5 1.5 0 1 0 0-3', 'M4 5v6',
    'M12 11a1.5 1.5 0 1 0 0 3a1.5 1.5 0 1 0 0-3', 'M12 11V6a2 2 0 0 0-2-2H7.5', 'M9 2.5 7.5 4 9 5.5'],
  inbox: ['M2 9.5h3.2l1 1.75h3.6l1-1.75H14', 'M2 9.5V13.25h12V9.5L12 3H4z'],
};

/** A name and a chord for an icon button, shown after a short hover.
 *
 *  **For buttons that are only an icon**, which have no visible name: the native
 *  `title` takes a second and a half and cannot show a chord as keys. 400ms, so a
 *  pointer crossing the bar on its way somewhere else does not set one off. The
 *  `title` is taken off and kept as `aria-label`, or the two would both show.
 *
 *  **Only the first one waits.** With a name up, the next icon along the bar gets
 *  the same tip at once, slid over to it: by then you are reading the bar. */
let tipTimer = 0;
/** The tip's last moment, long enough to cross the gap to the next icon. */
let tipGone = 0;
export function tipOn(/** @type {HTMLElement} */ target, /** @type {string} */ label, /** @type {string} */ chord = '') {
  target.removeAttribute('title');
  if (!target.getAttribute('aria-label')) target.setAttribute('aria-label', label);
  const hide = () => { clearTimeout(tipTimer); clearTimeout(tipGone); document.getElementById('tip')?.remove(); };
  const show = () => {
    if (!target.isConnected || !target.matches(':hover')) return;
    const old = document.getElementById('tip');
    const was = old?.getBoundingClientRect();
    const tip = old ?? el('div', 'tip');
    tip.id = 'tip';
    tip.setAttribute('role', 'tooltip');
    tip.replaceChildren(el('span', null, label), ...(chord ? [keyChips(chord)] : []));
    if (!old) document.body.appendChild(tip);
    for (const a of tip.getAnimations()) a.cancel();
    const r = target.getBoundingClientRect();
    const w = tip.getBoundingClientRect().width;
    const left = Math.max(6, Math.min(r.left + r.width / 2 - w / 2, window.innerWidth - w - 6));
    tip.style.left = `${left}px`;
    tip.style.top = `${r.bottom + 6}px`;
    // Along one bar only: a tip crossing the window would point at what it passes.
    if (!was || stillMotion() || Math.abs(was.top - r.bottom - 6) > 4) return;
    const by = was.left + was.width / 2 - left - w / 2;
    tip.animate([{ transform: `translateX(${by}px)` }, { transform: 'none' }], { duration: 140, easing: EASE_OUT });
  };
  target.addEventListener('pointerenter', () => {
    clearTimeout(tipTimer);
    clearTimeout(tipGone);
    if (document.getElementById('tip')) show();
    else tipTimer = window.setTimeout(show, 400);
  });
  target.addEventListener('pointerleave', () => {
    clearTimeout(tipTimer);
    clearTimeout(tipGone);
    tipGone = window.setTimeout(hide, 120);
  });
  target.addEventListener('pointerdown', hide);
}

/** A chord as key chips: `Ctrl Shift N` becomes three small boxed keys.
 *
 *  One component for every chord the board prints, so a chord reads the same in
 *  the rail, the search field and a tooltip. Split on spaces; `MOD` is the
 *  platform's modifier, the same substitution the legend gets at boot. */
export function keyChips(/** @type {string} */ chord) {
  const box = el('span', 'kchips');
  box.setAttribute('aria-hidden', 'true');
  for (const k of chord.split(' ').filter(Boolean)) box.appendChild(el('kbd', 'kchip', k === 'MOD' ? MOD_LABEL : k));
  return box;
}

/**
 * Whether `e` carries the app modifier and nothing that would make it a
 * different chord.
 *
 * The split is not only convention. On a Mac ⌘ never reaches the pty, so the
 * app layer costs the terminal *nothing* there — which is why `⌘N` is free while
 * `Ctrl+N` on Linux has to shadow readline's next-history to exist. Keeping Ctrl
 * for the terminal on macOS is the whole point: `Ctrl+C` must stay an interrupt.
 *
 * Takes a mouse event as readily as a key one: the question is which modifiers
 * are down, and a modifier-click has the same answer to give. ⌘-click on a Mac
 * matters for a reason beyond consistency — `Ctrl`-click there is a right-click,
 * so a binding spelled with Ctrl would open a context menu instead.
 *
 * @param {KeyboardEvent | MouseEvent} e
 */
export const appMod = (e) => (IS_MAC ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey) && !e.altKey;

export const menuOpen = () => !$('ctxmenu').hidden;

// Anything that moves what the menu is pointing at dismisses it. On the press
// rather than the click, and captured, so the row underneath still gets its own
// click; a rail that rebuilds every second would otherwise leave the menu
// hanging over a row that no longer exists.
/* **Both events, because `mousedown` alone missed the rail (#39).** A session row
   picks on `pointerdown` and that pick rebuilds the rail synchronously, so the
   node the press landed on is gone before the compatibility `mousedown` is
   dispatched. WebKit then dispatches it to a detached node and the document never
   sees it — the engine the app ships, while Chrome re-targets and fires, which is
   why no gate here caught it. `pointerdown` runs first and cannot be outrun that
   way; `mousedown` stays for a press that arrives without one. */
const dismissMenu = (/** @type {Event} */ e) => {
  if (menuOpen() && !/** @type {HTMLElement} */ (e.target).closest('#ctxmenu')) closeMenu();
};
document.addEventListener('pointerdown', dismissMenu, true);
document.addEventListener('mousedown', dismissMenu, true);
/* Only a scroller the menu's own row sits in has actually moved it. This used to
   be `closeMenu` on any scroll at all, and `capture` catches scroll — which does
   not bubble — from every element on the page: a terminal printing a line, or a
   rail whose rebuild clamps its `scrollTop`, dismissed a menu you had just
   opened, roughly once a second while anything was running. */
document.addEventListener('scroll', (e) => {
  if (!menuOpen()) return;
  const t = /** @type {any} */ (e.target);
  const page = t === document || t === document.scrollingElement;
  if (page || (menuAnchor && t.contains?.(menuAnchor))) closeMenu();
}, true);
window.addEventListener('blur', closeMenu);

// ---------------------------------------------------------------------------
// Shared UI state
// ---------------------------------------------------------------------------

/** @type {Record<string, string | null>} */
export const selectedProc = {};        // wsKey -> process id

/** The key per-workspace UI state is held under: its checkout and its id.
 *
 *  **Qualified, for the same reason [`termKey`] is.** `MAIN` is `"main"` in every
 *  daemon, so a bare workspace id names a different workspace in each checkout —
 *  and `orch.procOrder` is *persisted* under it, so dragging one checkout's drawer
 *  tabs silently reordered another's, permanently and across reloads. No amount of
 *  disposing terminals undoes a wrong key in `localStorage`.
 *
 *  Always the checkout you are in: every reader of these three is a pane that
 *  follows the selection.
 *
 *  `null` is a real caller: `currentWorkspaceId()` answers it when nothing is
 *  selected, and the key has to stay a string either way — "no workspace in this
 *  checkout" is its own slot, not an error.
 *
 *  @param {string | null} wsId
 */
export const wsKey = (wsId) => `${activeCheckout().path}\u0000${wsId}`;
/** What a PR is doing, in the two or three words a row has space for. */
/** Is this PR in trouble — its checks red, or it cannot merge?
 *
 *  **One test, because it was written out four times.** The rail's dot, its header
 *  count and the `fix` button each spelled
 *  `p.checks === 'failing' || p.mergeable === 'CONFLICTING'` for themselves, which
 *  is the shape the daemon's own `Pr::rank` doc warns about: that precedence was
 *  "decided here rather than in four places that each got it slightly
 *  differently", and the page then grew its own four.
 *
 *  @param {import('../snapshot').PrView} p
 */
export function inTrouble(p) {
  return p.checks === 'failing' || p.mergeable === 'CONFLICTING';
}

export function prState(/** @type {import('../snapshot').PrView | import('../snapshot').EndedPrView | import('../snapshot').SessionPr} */ p) {
  /* **An ended PR answers first, because it has no other state left.** `merged`
     and `closed` come from `prs_ended`, which the daemon fills by asking what
     became of a PR that left the open poll. */
  if ('outcome' in p) return p.outcome;
  /* **No thread count here (#37).** This used to return `N waiting on you` ahead
     of everything else, which was wrong twice over: a count of review threads is
     not a state, and it *won* — so a row stopped saying the PR was conflicted or
     red the moment somebody commented. The count has two homes that can act on
     it, the PR pane and the review queue; a session row is neither. */
  if (p.mergeable === 'CONFLICTING') return 'conflicted';
  if (p.checks === 'failing') return 'checks failing';
  if (p.checks === 'pending') return 'checks running';
  if (p.is_draft) return 'draft';
  return 'open';
}

/** How bad a PR's state is, in the words the rest of the window already uses.
 *
 *  **The PR rows have no colour of their own any more, and that is the point.**
 *  They used to wear `--work` — the same teal a *working* session wears — so
 *  `#30 conflicted` read exactly as calm as `#41 open`, and the colour was spent
 *  saying "this is a PR", which the `#` already says and the ring now says
 *  properly. Red, green and grey mean here what they mean everywhere else: a red
 *  row is a red row whether a build or a PR said so.
 *
 *  Merged is the exception, and it is GitHub's purple — the one colour this
 *  palette had deliberately left alone *because* it reads as merged there.
 */
export function prSeverity(/** @type {any} */ p) {
  if (!p) return '';
  if (p.outcome === 'merged') return 'merged';
  // Closed without merging is not a failure: closing a PR is a decision. The work
  // is still in the worktree, which is the thing you have to act on.
  if (p.outcome === 'closed') return '';
  if (p.mergeable === 'CONFLICTING' || p.checks === 'failing') return 'bad';
  // A draft is open on purpose and a running check will answer itself.
  if (p.is_draft || p.checks === 'pending') return '';
  return 'ok';
}

/** A stopped session whose work sits on a PR is not waiting on you *here* — the
 *  next move is on the PR, and the PR's own state is the useful thing to show.
 *  A question or a permission prompt is still about this session, so those keep
 *  the amber and their own words. */
/** Where a PR sorts when one has to speak for several: the worst first, in the
 *  order the dot paints them. */
function prRank(/** @type {import('../snapshot').PrView} */ p) {
  if (p.mergeable === 'CONFLICTING' || p.checks === 'failing') return 0;
  if (p.checks === 'pending') return 1;
  if (p.is_draft) return 3;
  return 2;
}

/** Every PR a session opened, oldest first, each as the freshest row there is
 *  for it: the poll's while it is open, the ended list's or the session's own
 *  memory once it is not. */
export function prsOf(/** @type {import('../snapshot').SessionView | null} */ s) {
  if (!s?.prs?.length) return [];
  const state = snapshotFor(s.id);
  return s.prs.map((k) => (state.prs || []).find((p) => p.number === k.number)
    || (state.prs_ended || []).find((p) => p.number === k.number)
    || k);
}

/** The PR a session's work belongs to, whether by branch or by its pass. */
function prOf(/** @type {import('../snapshot').SessionView} */ s) {
  if (!s) return null;
  /* **The session's own checkout, not the one you are looking at.** `snap` is the
     active checkout and the rail draws rows for every open one, so reading it here
     meant a workspace id that exists in two checkouts — `main` does, always — took
     the other checkout's PR. It was wrong before this too, through
     `prForWorkspace`; the ring makes it visible on far more rows, so it is fixed
     rather than inherited. `railName` already resolved its pass this way. */
  const state = snapshotFor(s.id);
  if (s.pass) {
    return (state.prs || []).find((p) => p.number === s.pass?.pr) || null;
  }
  /* **The session's own PRs, the worst of them, when it has any.** Matched by
     workspace, an agent that cut a second branch lost its open PR the moment the
     tree moved on, and the rail fell back to whichever had merged. The workspace
     rule stays for a session the daemon has not credited with a PR yet. */
  if (s.prs.length) {
    const open = s.prs.map((k) => (state.prs || []).find((p) => p.number === k.number));
    return open.filter((p) => !!p).sort((a, b) => prRank(a) - prRank(b))[0] || null;
  }
  // Not one you took off: "unlink all" left `prs` empty, and this fallback drew
  // the workspace's PR straight back onto the row.
  return (state.prs || [])
    .find((p) => p.workspace === s.workspace && !s.prs_unlinked.includes(p.number)) || null;
}

/** The PR this session's work ended on, if one did.
 *
 *  Looked up the same way the open ones are — by the workspace the head branch
 *  belongs to, which the daemon resolved — with the pass's own number taking
 *  precedence, since a pass names its PR outright.
 *
 *  Only consulted when there is no *open* PR: a reopened number is in both lists
 *  for one poll, and the open one is the true answer.
 */
/** @returns {import('../snapshot').EndedPrView | import('../snapshot').SessionPr | null} */
function endedOf(/** @type {import('../snapshot').SessionView} */ s) {
  if (!s) return null;
  // The session's own checkout, for the reason `prOf` gives.
  const state = snapshotFor(s.id);
  const ended = state.prs_ended || [];
  if (s.pass) return ended.find((p) => p.number === s.pass?.pr) || null;
  if (s.prs.length) {
    // The newest that ended, from the ended list or the session's own memory of it.
    for (const k of [...s.prs].reverse()) {
      if ((state.prs || []).some((p) => p.number === k.number)) continue;
      const e = ended.find((p) => p.number === k.number);
      if (e) return e;
      if (k.outcome) return k;
    }
    return null;
  }
  return ended.find((p) => p.workspace === s.workspace && !s.prs_unlinked.includes(p.number)) || null;
}

/** Whether this session has a PR at all — open or ended.
 *
 *  **This is what the hollow dot means, and it is a different question from
 *  [`handedToPr`].** The ring used to be drawn by `dotClass` only while the
 *  session was parked, so a PR was invisible on every row that was doing
 *  anything: the same session showed a filled teal dot while working, a filled
 *  amber dot while asking, and the ring only once it stopped. Shape answers "does
 *  this have a PR", colour answers "what is it doing" — one question each, and
 *  neither has to be read off the other.
 */
export function hasPr(/** @type {import('../snapshot').SessionView} */ s) {
  return !!(prOf(s) || endedOf(s));
}

/** The whole class list for a session's dot, wherever it is drawn.
 *
 *  **One function rather than a spelling each.** The rail row and the context bar
 *  both paint a dot from `dotClass`, and the two had drifted: the bar wrote
 *  `'dot ' + dotClass(s)` and so missed the ring entirely, while the CSS that
 *  colours these states was scoped to the rail and so missed the bar. `.sdot` is
 *  what says "this dot speaks `dotClass`'s vocabulary" — the PR pane and the
 *  review queue use the same class names for different things.
 */
export function sessionDot(/** @type {import('../snapshot').SessionView} */ s) {
  return `dot sdot ${dotClass(s)}${hasPr(s) ? ' ring' : ''}`;
}

/** Stopped at something only an answer in its pane moves: the daemon's
 *  `TurnReason::awaits_an_answer`. A line typed there would be taken as the answer. */
export const awaitsAnswer = (/** @type {import('../snapshot').SessionView} */ s) =>
  s.state.state === 'your_turn'
  && (s.state.reason === 'asked_a_question' || s.state.reason === 'needs_permission' || s.state.reason === 'needs_sign_in');

export function handedToPr(/** @type {import('../snapshot').SessionView} */ s) {
  // `renderContext` asks this about `currentSession()`, which is null whenever
  // nothing is selected — the state the app opens in. Without this the context
  // bar threw on every render until you clicked a row.
  if (!s) return null;
  if (s.state.state !== 'your_turn') return null;
  if (awaitsAnswer(s)) return null;
  return prOf(s) || endedOf(s);
}

export let drawerTouched = false;

/* Collapsed to its header on purpose, remembered across reloads like the column
 * widths and the drawer height. Persisted so the next render (and the next boot)
 * does not silently reopen it — the whole point, now that ng-watch means main
 * always has a process and so the drawer is otherwise always open there. */
export let drawerCollapsed = localStorage.getItem('orch.drawerCollapsed') === '1';
/** @type {((collapsed: boolean) => void)[]} */
const drawerListeners = [];
export function onDrawerChange(/** @type {(collapsed: boolean) => void} */ fn) { drawerListeners.push(fn); }

export function setDrawerCollapsed(/** @type {boolean} */ v) {
  drawerCollapsed = v;
  try {
    localStorage.setItem('orch.drawerCollapsed', v ? '1' : '0');
  } catch (e) { /* private mode: the toggle still holds for this session */ }
  // Announced, not applied: redrawing the drawer and nudging xterm to refit are
  // the app's business, and reaching for them from here would make this layer
  // depend on the panes that sit on it.
  redrawDrawer();
}

/** Redraw the drawer now, on the same seam, without changing anything about it.
 *
 *  `newShell` needs it because the daemon notifies *before* it answers the POST
 *  (`spawn::spawn_shell`), so the render that would have picked the new shell has
 *  already been and gone by the time we know its id — and the next snapshot may
 *  be a poll away. Waiting for one is what made a new shell take the cursor
 *  sometimes and not others. */
function redrawDrawer() {
  for (const fn of drawerListeners) fn(drawerCollapsed);
}

/* The order you dragged the drawer's tabs into, per workspace, as a list of tab
   keys. A view preference like the column widths and the drawer height, so it
   lives beside them in `localStorage` rather than in the daemon: the order is
   yours, not the machine's, and the processes it describes do not outlive the
   daemon anyway. Keys are the caller's to choose — `app.js` uses a managed
   process's name, so `docker` keeps its place across a restart, and a shell's id,
   which is the only thing telling two of them apart.

   **Keyed by [`wsKey`], which carries the checkout.** This is the one piece of
   per-workspace state that *persists*, so a bare workspace id here was the worst
   of the collisions: `main` names a workspace in every checkout, and the order was
   written and applied with no membership check. */
export let procOrder = (() => {
  try {
    return JSON.parse(localStorage.getItem('orch.procOrder') || '{}') || {};
  } catch (e) {
    return {};
  }
})();

export function setProcOrder(/** @type {string | null} */ wsId, /** @type {string[]} */ keys) {
  procOrder = { ...procOrder, [wsKey(wsId)]: keys };
  try {
    localStorage.setItem('orch.procOrder', JSON.stringify(procOrder));
  } catch (e) { /* private mode: the order still holds for this session */ }
}

/* The order you dragged the rail's session rows into, per checkout, as a list of
   session ids. A view preference like [`procOrder`] beside it, and kept the same
   way: the rail sorts itself by what needs you, which is right for triage and
   wrong when you are working through a list in an order only you know.

   **Keyed by the checkout path, not by workspace.** A session id is unique across
   every checkout, so the key is not there to stop a collision — it is there so
   each checkout's rail keeps an order of its own. Closing a checkout does **not**
   take its order with it: the key stays, and reopening applies it again. That is
   deliberate for a checkout you come back to, and it does mean the map only ever
   grows.

   An id the list has never seen is a session created since you last dragged one,
   and `rail.js` puts those *above* the rows you placed — a worktree you have just
   cut is the newest thing there is, and sent to the bottom it fell off the end of
   the rail the moment it appeared. See `inRailOrder`.

   **A group is an entry in the same list**, holding its members in their order.
   Groups and the order are one value so that a drop which moves a row *and*
   changes a group is one write, the property `dropSessionRow` relies on for the
   order alone. A list written before groups existed is a list with none. */
/** `reviews` marks the group the rail makes itself, so a rename does not lose it.
 *  @typedef {{ g: string, name: string, members: string[], folded?: boolean, reviews?: boolean }} RailGroup */
/** @type {Record<string, (string | RailGroup)[]>} */
export let sessionOrder = (() => {
  try {
    return JSON.parse(localStorage.getItem('orch.sessionOrder') || '{}') || {};
  } catch (e) {
    return {};
  }
})();

/** @param {string} path @param {(string | RailGroup)[]} ids — empty clears the manual order. */
export function setSessionOrder(path, ids) {
  sessionOrder = { ...sessionOrder };
  if (ids.length) sessionOrder[path] = ids;
  else delete sessionOrder[path];
  try {
    localStorage.setItem('orch.sessionOrder', JSON.stringify(sessionOrder));
  } catch (e) { /* private mode: the order still holds for this session */ }
}

/** The review sessions you took out of a group, by id. The rail groups reviews by
 *  itself (`groupReviews` in rail.js), and without this it would put each one
 *  straight back. */
/** @type {Set<string>} */
export const looseReviews = (() => {
  try {
    return new Set(JSON.parse(localStorage.getItem('orch.looseReviews') || '[]'));
  } catch (e) {
    return new Set();
  }
})();

/** @param {string[]} ids @param {boolean} loose */
export function setLooseReviews(ids, loose) {
  for (const id of ids) {
    if (loose) looseReviews.add(id);
    else looseReviews.delete(id);
  }
  try {
    localStorage.setItem('orch.looseReviews', JSON.stringify([...looseReviews]));
  } catch (e) { /* private mode: it still holds for this session */ }
}

/** What lies over the terminal, when something does: a page over the whole pane, or the
 *  session's own tab. It has the keyboard then: given to the terminal, what you press
 *  would go to an agent you cannot see. */
export const tabOver = () => /** @type {HTMLElement | null} */ (
  document.querySelector(':is(#autopage, #settings):not([hidden])') ?? document.querySelector('.refinepane:not([hidden])'));

/** Is the keyboard in a text box that is not a terminal?
 *
 *  The pty takes focus on its own in two places — a socket that has just opened,
 *  and a session you just picked — and neither is a gesture you made at that
 *  moment. Renaming a session in the rail is: the input is open, you are typing
 *  into it, and a terminal attaching underneath pulled the keyboard away and blurred
 *  the box, which commits the half-typed name.
 *
 *  xterm's own focus target is a `<textarea>`, so it has to be excluded by name or
 *  this would read "a terminal has focus" as "you are typing" and no session switch
 *  would ever move the cursor. */
export function typingElsewhere() {
  const a = document.activeElement;
  if (!a || a.classList.contains('xterm-helper-textarea')) return false;
  return a.tagName === 'INPUT' || a.tagName === 'TEXTAREA'
    || /** @type {HTMLElement} */ (a).isContentEditable;
}

/** A shell whose terminal should take the cursor as soon as it exists. */
/** @type {string | null} */
export let pendingProcFocus = null;

/** A session the daemon has just been asked to create.
 *
 *  Setting `selected` alone is not enough: the terminal is only opened when a
 *  session is shown, and the snapshot handler skips that once something is
 *  already selected. */
/** @type {string | null} */
export let pendingSelect = null;

/* Written from more than one module, and an imported binding is read-only, so the
 * writes come through here. The alternative — leaving the state in `app.js` and
 * letting modules reach back for it — is the coupling the modules exist to end. */
export function setPendingSelect(/** @type {string | null} */ id) {
  /* **Now, when a snapshot already has it.** A move to main or a resume answers
     after its last snapshot went out, so waiting for the next one waited for
     nothing: the session landed in main and the pane stayed where it was until
     something unrelated changed. A session that is not known yet still waits. */
  // Not an archived one: a resume answers while its row still says archived, and
  // the snapshot handler drops a selection of one, which would lose the landing.
  if (id && CHECKOUTS.some((c) => snapshotOf(c.path)?.sessions.some((s) => s.id === id && !isArchived(s)))) {
    pendingSelect = null;
    setSelected(id, true);
    return;
  }
  pendingSelect = id;
}
export function setPendingProcFocus(/** @type {string | null} */ id) { pendingProcFocus = id; }
export function setDrawerTouched(/** @type {boolean} */ v) { drawerTouched = v; }
export function setSelectedProc(/** @type {string | null} */ wsId, /** @type {string | null} */ procId) { selectedProc[wsKey(wsId)] = procId; }
