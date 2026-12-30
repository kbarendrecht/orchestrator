'use strict';

// The SPA is a module now, so what it reaches for is written down. `core.js` holds
// the primitives every part needs; `queue.js` is the first seam extracted whole.
import { dropPanel, justCreated, markAt, slideMark, $, AGENT_LABEL, tipOn, callFor, checkoutOf, getOn, el, icon, toast, reason, safeHref, copyText, copyRow, EASE_OUT, leave, stillMotion, call, callHost, get, activeCheckout, CHECKOUTS, setCheckouts, HOST, snapshotOf, repoSummary, everySession, enterCheckout, snap, receive, keyActivate, onNoFocusBack, selected, setSelected, walkSessions, onSelection, prForWorkspace, terms, CHROME, isWaiting, isArchived, isStopped, byNewest, currentSession, activeWorkspaceId, currentWorkspaceId, closeMenu, menuOpen, openMenu, callOn, newSession, newWorktree, newShell, mainWorkspace, workspaceById, prState, prsOf, handedToPr, drawerCollapsed, setDrawerCollapsed, pendingSelect, setPendingSelect, onDrawerChange, onCreatingChange, creating, creatingIn, startingShown, appMod, IS_MAC, MOD_LABEL, closeLegend, toggleLegend, tabOver, typingElsewhere, mark, note, reportBoot, dialogOpen, dismissDialog, promptBox, bytesOn, unchanged, tick } from './js/core.js';
import { onBadgesChange } from './js/badges.js';
import { APP_ZOOM, appZoom, onAppZoom, onScaleChange, saveAppZoom, setAppZoom } from './js/zoom.js';
import { onThemeChange } from './js/theme.js';

/* **An error in the page goes into the daemon's log.** A packaged app has no
   console, so a pane that stops updating because its render threw left nothing to
   read afterwards: the rail froze once and the logs said nothing. Each message
   once a minute, because a render that throws does so on every frame. */
const ERROR_EVERY_MS = 60_000;
/** @type {Map<string, number>} */
const errorSaid = new Map();
function logError(/** @type {string} */ kind, /** @type {unknown} */ e) {
  const err = e instanceof Error ? e : null;
  const what = err ? `${err.name}: ${err.message}` : String(e);
  const now = Date.now();
  if (now - (errorSaid.get(what) ?? -Infinity) < ERROR_EVERY_MS) return;
  errorSaid.set(what, now);
  // The first frames say where; the daemon cuts the line at 300 characters anyway.
  const at = (err?.stack ?? '').split('\n').map((l) => l.trim()).filter((l) => /\.js/.test(l)).slice(0, 3)
    .map((l) => l.replace(/^at /, '').replace(/https?:\/\/[^/]+\//, '')).join(' < ');
  note(`${kind} ${what}${at ? ` at ${at}` : ''}`);
}
window.addEventListener('error', (ev) => logError('error', ev.error ?? `${ev.message} at ${ev.filename}:${ev.lineno}`));
window.addEventListener('unhandledrejection', (ev) => logError('rejection', ev.reason));
/** A rail render this slow is a stall worth a line, thrown or not. */
const SLOW_RAIL_MS = 250;
import { detailEl, symbolAt } from './js/source.js';

// The daemon owns all state. This SPA is stateless and disposable: closing the
// browser kills nothing, and reopening replays from the daemon's buffers (§1).



// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// State presentation
// ---------------------------------------------------------------------------

/** The PR this session's work ended up on, if any.
 *
 *  An automation row's workspace is the placeholder `pr-10006`, which matches no
 *  real workspace, so it is asked by number instead. */







// ---------------------------------------------------------------------------
// Terminals
// ---------------------------------------------------------------------------
import * as Term from './js/term.js';

// The interface size moves the chrome around the terminals, so they refit.
onScaleChange(() => Term.refit());
/* The terminals are the one consumer that cannot read a CSS custom property —
   xterm takes hex strings — so the theme is announced and they register, the
   same inversion the UI scale already uses. */
onThemeChange(() => Term.applyTermTheme());
// The app zoom changes the terminals' font, which only they can apply.
onAppZoom(() => Term.applyTermTheme());
onNoFocusBack(() => Term.focusSelected(activeCheckout()));

// Collapsing the drawer redraws it and gives the terminal above its height back;
// xterm only refits on an explicit nudge, not on a sibling's size change.
onDrawerChange(() => { Drawer.renderDrawer(); Term.refit(); });
// A create claiming or releasing the `+`. Straight through rather than queued: the
// whole point is that the frame after the press shows something, and a worktree
// being cut may be the only thing happening, so there is no snapshot behind it.
/* A press of `+` has to land somewhere before the daemon answers, and until now
   it landed nowhere: the rail was unchanged and the centre pane went on showing
   the session you were leaving. The rail grows a placeholder row (`startingRow`)
   and the terminal region says so over the top. Both come off on the same
   announcement, when the create ends however it ends — including a refusal, where
   the toast is the answer and this must not be left standing. */
onCreatingChange(() => {
  Rail.render();
  renderStarting();
});

/** The overlay over the terminal region while a worktree is being cut.
 *
 *  Two sources, because they answer different halves. The page knows *that* a
 *  create is in flight and what it asked for, from the press — the daemon cannot
 *  say so until it has been asked. The daemon knows which script is running and
 *  what it has printed, which the page cannot see at all.
 *
 *  Read off the creating checkout's own snapshot rather than `snap`: switching to
 *  another session is exactly what this now allows, and `snap` follows the
 *  selection, so the report would otherwise be about whichever checkout you
 *  wandered into. */
function renderStarting() {
  const cover = $('termstarting');
  if (!startingShown()) {
    if (cover.hidden) return;
    cover.hidden = true;
    /* It fades over the session it was about, with what it said still on it. A
       session you picked instead is there at once, as every switch is. */
    const s = currentSession();
    if (!s || justCreated(s.id)) leave(cover, { opacity: 0 }, 220);
    return;
  }
  const what = creating();
  $('startwhat').textContent = what ? `${what}\u2026` : 'Starting\u2026';
  cover.hidden = false;
  const out = $('startout');
  const where = creatingIn();
  const run = what && where ? snapshotOf(where)?.create_run : null;
  const lines = run?.lines ?? [];
  out.hidden = lines.length === 0;
  if (out.hidden) return;
  // The step is the heading the lines are under, so it travels with them rather
  // than replacing the chip's own word — the chip says what you asked for, this
  // says which script is answering.
  const said = (run?.step ? [`${run.step}:`, ...lines] : lines).join('\n');
  if (out.textContent !== said) {
    out.textContent = said;
    // Newest at the bottom, in view. Only on a change, so a render that said
    // nothing new does not fight a scroll back through the tail.
    out.scrollTop = out.scrollHeight;
  }
  out.classList.toggle('failed', !!run?.failed);
}

// ---------------------------------------------------------------------------
// Context menu
// ---------------------------------------------------------------------------





// ---------------------------------------------------------------------------
// Render
// ---------------------------------------------------------------------------


/** An open diff belongs to the session it was opened from.
 *
 *  So switching away closes it. It used to re-point at the new workspace, which
 *  meant a switch silently swapped the file under you — and a diff is a thing you
 *  opened deliberately, not a pane that should follow you around. */
function syncDiffToSession() {
  if (!Diff.state.open || Diff.state.pinned) return;
  const ws = activeWorkspaceId();
  if (!ws || ws !== Diff.state.ws) void Diff.close();
}

/** Repaint the board, at most once a frame.
 *
 *  **The daemon pushes snapshots faster than a screen refreshes.** `notify` is
 *  called from about seventy places and `post_tool_use` calls it once per tool
 *  call, so a working agent produces several a second — and each one rebuilt the
 *  rail, the context bar, the drawer, the changed-files pane (up to
 *  `CHANGED_CAP`, which is 500 rows), the queue and three status bars. All of it
 *  on the same main thread as the xterm parse and paint, so a keystroke's echo
 *  queued behind however many boards had been drawn since. That is the reported
 *  typing lag, and none of those extra passes was ever seen: two renders inside
 *  one frame paint once.
 *
 *  Only the *painting* is coalesced. `receive` still takes every snapshot the
 *  moment it lands, because it sets the snapshot and the clock it is measured
 *  against together, and the terminal teardown and selection fixups beside it
 *  still run per snapshot. A frame late is invisible; a snapshot missed is not.
 *
 *  A gesture still renders straight through — see the `onSelection` caller. It is
 *  one pass, and a click should not wait for the next frame to show anything. */
let renderQueued = false;
function scheduleRender() {
  if (renderQueued) return;
  renderQueued = true;
  requestAnimationFrame(() => {
    renderQueued = false;
    render();
  });
}

function render() {
  syncDiffToSession();
  // An overlay opened from a session belongs to it: switching away closes it,
  // for the reason the diff does. A search pinned to one worktree quietly
  // answering about another is the failure being avoided.
  Find.syncToSession();
  FileView.syncToSession();
  const railAt = performance.now();
  Rail.render();
  const railMs = performance.now() - railAt;
  if (railMs > SLOW_RAIL_MS) logError('slow', `rail render took ${Math.round(railMs)}ms`);
  // The create in flight reports through the snapshot, so its overlay is redrawn
  // with everything else rather than only when the press changed.
  renderStarting();
  renderStopped();
  renderContext();
  // Before the tabs, which say which pane is up.
  Review.render();
  Refine.render();
  PrTab.render();
  Automations.render();
  Drawer.renderDrawer();
  Diff.renderFiles();
  Queue.render();
  renderInteraction();
  renderUpdate();
  renderAgentUpdate();
  renderAgentError();
  renderMachine();
  // Last, because it reads which of the four above ended up showing. Each of them
  // sets its own `hidden` and nothing else; where they sit is decided once, here.
  stackBars();
  renderLegalNotice();
}

/** What the centre pane says about why a stopped session ended, by `killed`. */
const KILLED_BY = {
  outside: 'Killed from outside orchd, usually for memory. Free some, then resume.',
  restart: 'A restart stopped it and could not start it again. The log says why; resume picks the conversation up.',
};

/** The stopped session whose terminal this pane put away, so its return can
 *  bring one back. */
/** @type {string | null} */
let stoppedShown = null;

/** The centre pane of a stopped session: why it ended, and Resume in place of a
 *  terminal. There is no pty to attach to, and attaching to a gone one only
 *  flaps between reconnecting and exited.
 *
 *  **And the terminal back when it comes back.** A wake selects the session while
 *  it is still stopped, so the selection opens no terminal, and the snapshot that
 *  shows it live selects nothing new: without this the pane stayed black until you
 *  switched away and back. */
function renderStopped() {
  const s = currentSession();
  const stopped = !!s && isStopped(s);
  $('termstopped').hidden = !stopped;
  if (s && !stopped && stoppedShown === s.id) {
    stoppedShown = null;
    const shown = Term.show(activeCheckout(), `session:${s.id}`, $('termwrap'));
    if (shown && !typingElsewhere() && !tabOver()) {
      requestAnimationFrame(() => {
        try {
          shown.term.focus();
        } catch (e) { /* disposed while we waited */ }
      });
    }
  }
  if (!s || !stopped) return;
  stoppedShown = s.id;
  Term.show(null, null, $('termwrap'));
  $('termempty').hidden = true;
  const waking = Rail.isWaking(s.id);
  $('termresume').hidden = waking;
  $('termstoppedwhy').textContent = waking ? 'Waking…' : s.killed
    ? KILLED_BY[s.killed]
    : 'Sleeping: quit while idle, to give its memory back. Resume picks the conversation up again.';
}

$('termresume').onclick = () => {
  const s = currentSession();
  if (s && isStopped(s)) void Rail.resume(s);
};

const askDrawn = { sig: null, name: 'ask' };

/** The ask the user has folded away, by its id.
 *
 *  Per ask rather than a plain flag, so the next question opens by itself: a box
 *  you shut once must not swallow the one after it. Folded, never dismissed —
 *  the agent is still stopped, so a control that made the question go away would
 *  be this box disagreeing with the rail beside it. */
/** @type {string | null} */
let askFolded = null;

/* Whether the free-text box is open, by the option it belongs to.
 *
 * In the page rather than read off the DOM, because it is an input to the guard
 * above: the box replaces the option row, and `back to the options` puts the row
 * back by re-rendering. Without this the guard saw an unchanged signature and
 * that button did nothing. */
/** @type {string | null} */
let askFree = null;

/** The question on screen and whether it is folded, which is what a fold starts from.
 *  @type {{ id: string, folded: boolean } | null} */
let askUp = null;

/** A question that was folded once: opened again it grows out of its strip, so it
 *  must not play its arrival too.
 *  @type {string | null} */
let askBack = null;

/** The answer you just gave, until its question is gone.
 *  @type {{ session: string, ask: string, at: number } | null} */
let answered = null;

/** Fold the open question away, or open it again. */
function foldAsk(/** @type {string} */ id) {
  askFolded = askFolded === id ? null : id;
  renderInteraction();
}

/** Fold whatever the box is showing, for the `Esc` chain. */
function foldOpenAsk() {
  const s = currentSession();
  const q = s && s.interaction && !s.interaction.answer ? s.interaction : null;
  if (q) foldAsk(q.id);
}

/** Is the question showing over the terminal right now?
 *
 *  Read off the DOM rather than re-derived: every rule about whether it renders
 *  is in `renderInteraction`, and a second copy of them is a second answer. */
function askShowing() {
  const host = $('oq');
  return !host.hidden && !host.classList.contains('min');
}

/** The question the selected session is blocked on.
 *
 *  Rendered from the snapshot rather than held locally, so it survives a reload
 *  and shows up in every window at once: the agent is stopped until somebody
 *  answers, and which browser you happen to be looking at is not part of that.
 *
 *  Over the terminal on purpose. The agent could print the question into its own
 *  pane, but then answering means typing into a wall of scrollback, and a
 *  question that scrolls away is one nobody notices. Which is also why folding it
 *  is the only way to get it out of the way: the question stays put. */
function renderInteraction() {
  const host = $('oq');
  const s = currentSession();
  const q = s && s.interaction && !s.interaction.answer ? s.interaction : null;
  /* **Rebuilt only when it would come out different**, like every other pane.
     This one had no guard, and the box is up precisely while an agent is taking
     turns: ~7 snapshots a second, each one replacing the header and the option
     buttons under the pointer, so `:hover` strobed and a click split across two
     rebuilds was never delivered. It also threw away what you had typed into the
     free-text answer on every push, which is the same fault with a worse cost. */
  if (unchanged(askDrawn, [s && s.id, q, askFolded, askFree])) return;
  document.getElementById('oqgone')?.remove();
  if (!q || !s) {
    if (s && answered?.session === s.id && askUp?.id === answered.ask) sinkAsk(host, answered.at);
    answered = null;
    askUp = null;
    host.hidden = true;
    host.replaceChildren();
    return;
  }

  const folded = askFolded === q.id;
  if (folded) askBack = q.id;
  const from = askUp?.id === q.id && askUp.folded !== folded ? host.getBoundingClientRect().height : 0;
  askUp = { id: q.id, folded };

  host.replaceChildren();
  host.className = folded ? 'oq min' : askBack === q.id ? 'oq back' : 'oq';
  const head = el('div', 'oqh');
  head.appendChild(icon('dia', 1.5, 'M8 1.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13', 'M8 5v3.5', 'M8 11h.01'));
  head.appendChild(el('span', null, 'Needs your call'));
  if (q.thread_id) head.appendChild(el('span', 'oqt', q.thread_id));
  /* The way out of a box that covers the terminal. It answers nothing — the
     question stays open and the rail goes on saying so — it only gets the detail
     off the pane you were trying to read. `Esc` does the same. */
  /* Drawn, not typed: `\u00D7` read as "dismiss", which is the one thing this
     button must not promise, and the glyphs fell back to another font. */
  const fold = el('button', 'oqfold');
  fold.appendChild(folded
    ? icon('', 1.5, 'M4 6l4 4 4-4')
    : icon('', 1.5, 'M5 13l3-3 3 3', 'M5 3l3 3 3-3'));
  fold.title = folded ? 'Show the question · Esc' : 'Fold it away, still unanswered · Esc';
  fold.setAttribute('aria-expanded', folded ? 'false' : 'true');
  fold.setAttribute('aria-label', folded ? 'Show the question' : 'Fold the question away');
  fold.onclick = (ev) => { ev.stopPropagation(); foldAsk(q.id); };
  head.appendChild(fold);
  host.appendChild(head);
  if (folded) {
    // The header is the whole box now, so clicking it is the obvious way back.
    head.onclick = () => foldAsk(q.id);
    host.hidden = false;
    foldMotion(host, from);
    return;
  }

  host.appendChild(el('div', 'oqq', q.question));
  // Whatever the agent thought you needed to see to decide: a diff, a file, the
  // reviewer's words. Shown verbatim, in the diff's own type.
  if (q.detail) host.appendChild(detailEl(q.detail));

  const opts = el('div', 'oqopts');
  for (const [i, o] of q.options.entries()) {
    const b = el('button', 'oqopt rf-opt' + (o.free ? ' esc' : ''));
    b.appendChild(el('span', 'rf-k', String(i + 1)));
    b.appendChild(el('div', 'ol', o.label));
    if (o.sub) b.appendChild(el('div', 'od', o.sub));
    // An option that asks for words does not answer on click: it opens the box.
    // Answering straight through would be the button saying "let me write it"
    // and then not letting you.
    b.onclick = o.free
      ? () => openFreeAnswer(opts, s.id, q.id, o)
      : () => answerInteraction(s.id, q.id, o.value, host, b);
    opts.appendChild(b);
  }
  host.appendChild(opts);
  host.hidden = false;
  foldMotion(host, from);
}

/** The question and its strip are one box, so the one becomes the other: it moves
 *  from the height it had, `from`, to the one it has now. */
function foldMotion(/** @type {HTMLElement} */ host, /** @type {number} */ from) {
  for (const a of host.getAnimations()) if (a.id === 'fold') a.cancel();
  if (!from || stillMotion()) return;
  const to = host.getBoundingClientRect().height;
  host.classList.add('folding');
  const run = host.animate([{ height: `${from}px` }, { height: `${to}px` }], { id: 'fold', duration: 240, easing: EASE_OUT });
  run.onfinish = () => host.classList.remove('folding');
  for (const part of [...host.children].slice(1)) {
    part.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 160, delay: 60, fill: 'backwards' });
  }
}

/** What an answered question leaves behind: a copy that shows the answer you gave
 *  for a moment and sinks away.
 *
 *  **A copy, so the box itself is gone at once**, the way a closing menu is. The
 *  next question must not wait for this one's farewell, and `askShowing` must not
 *  say that a question is open when none is. */
function sinkAsk(/** @type {HTMLElement} */ host, /** @type {number} */ at) {
  if (stillMotion() || !host.querySelector('.picked')) return;
  const past = performance.now() - at;
  const gone = /** @type {HTMLElement} */ (host.cloneNode(true));
  gone.id = 'oqgone';
  gone.inert = true;
  gone.classList.add('back');
  // It goes on from where the box was, rather than fading the others twice.
  gone.style.setProperty('--oq-past', `${-past}ms`);
  host.after(gone);
  gone.scrollTop = host.scrollTop;
  gone.animate([{ opacity: 1, transform: 'translate(-50%,0)' }, { opacity: 0, transform: 'translate(-50%,14px)' }],
    { duration: 170, delay: Math.max(0, 260 - past), easing: 'ease-in', fill: 'forwards' })
    .finished.catch(() => {}).finally(() => gone.remove());
}

/** The escape hatch's box. Replaces the option row it belongs to, so there is one
 *  thing on screen to finish rather than a form beside a button that also works. */
function openFreeAnswer(/** @type {HTMLElement} */ opts, /** @type {string} */ session, /** @type {string} */ ask, /** @type {import('../web/snapshot').InteractionOption} */ option) {
  if (opts.querySelector('.oqfree')) return;
  askFree = option.value;
  const wrap = el('div', 'oqfree');
  wrap.dataset.form = '';
  const box = el('textarea', 'box');
  box.setAttribute('aria-label', option.label);
  box.placeholder = 'Say what you want instead. It reaches the agent as written.';
  wrap.appendChild(box);

  const row = el('div', 'oqfoot');
  const send = el('button', 'oqsend', 'send');
  send.dataset.submit = '';
  send.onclick = () => {
    if (!box.value.trim()) return toast('nothing written yet', true);
    // The box is built into `opts`' parent, so it is there.
    void answerInteraction(session, ask, option.value, /** @type {HTMLElement} */ (opts.parentElement), send, box.value);
  };
  const back = el('button', 'oqback', 'back to the options');
  back.onclick = () => { askFree = null; renderInteraction(); };
  row.appendChild(send);
  row.appendChild(back);
  wrap.appendChild(row);

  opts.replaceChildren(wrap);
  box.focus();
}

/** Answer it, and let the next snapshot take the card away.
 *
 *  The buttons go dead immediately: the agent is released the moment the daemon
 *  has the answer, and a second click would be answering a question that is no
 *  longer open. The one you pressed says so with a check, and a refusal puts
 *  everything back. */
async function answerInteraction(/** @type {string} */ session, /** @type {string} */ ask, /** @type {string} */ answer, /** @type {HTMLElement} */ host, /** @type {HTMLElement} */ picked, /** @type {string | undefined} */ text = undefined) {
  const buttons = /** @type {NodeListOf<HTMLButtonElement>} */ (host.querySelectorAll('.oqopt, .oqsend'));
  for (const b of buttons) b.disabled = true;
  answered = { session, ask, at: performance.now() };
  host.classList.add('answered');
  picked.classList.add('picked');
  const tick = icon('oqtick', 2, 'M3.5 8.5l3 3 6-7');
  (picked.querySelector('.rf-k') ?? picked).prepend(tick);
  try {
    await call(`/api/session/${session}/answer`, { ask, answer, text: text ?? null });
  } catch (e) {
    toast(reason(e), true);
    for (const b of buttons) b.disabled = false;
    answered = null;
    host.classList.remove('answered');
    picked.classList.remove('picked');
    tick.remove();
  }
}


/* The build named in the legend's legal notice.
 *
 * Filled from the snapshot rather than written into `index.html`, because that
 * file is hand-written and a typed version number is exactly the kind of thing
 * that drifts a release behind and is never noticed. Guarded on a change so a
 * notice that cannot move is not rewritten on every snapshot. */
/** @type {string | null} */
let legendVersion = null;
function renderLegalNotice() {
  if (!snap.version || snap.version === legendVersion) return;
  legendVersion = snap.version;
  $('legalver').textContent = `orchd ${snap.version}`;
}

// The version the user dismissed this session. A newer release than this shows
// again; the same one stays hidden until the next launch.
/** @type {string | null} */
let updateDismissed = null;
function renderUpdate() {
  const bar = $('updatebar');
  const u = snap.update;
  /* The daemon's own state, for the reasons `renderAgentUpdate` gives: a local
     flag cannot learn that the run died, does not survive a reload, and is unknown
     to a second window. */
  const run = snap.self_upgrade_run;
  if ((!u && !run) || (u && updateDismissed === u.latest)) { bar.hidden = true; return; }
  const done = !!run && !run.running;
  const failed = done && !!run.tail;
  const succeeded = done && !failed;

  const link = /** @type {HTMLAnchorElement} */ ($('updatelink'));
  /* **What an install that cannot upgrade itself is told is the daemon's answer,
     not this page's.** This branched on `u.tool` and said "Run mise up" to
     everything mise had not installed — a `.deb`, a cask, an AppImage, a `.dmg`
     and a checkout alike, and mise can upgrade none of them. The page cannot tell
     those apart; `offer` is the daemon saying which it is and what may be done. */
  const offer = u?.offer;
  const advice = offer?.kind === 'advice' ? ` Run \`${offer.command}\`` : '';
  /* `u` can be gone while a run is not — the release check refreshes on its own
     clock — so every arm that names a version reads it off the run, which carries
     the one it is installing. */
  link.textContent = failed
    ? `v${run.to} did not install: ${run.tail.split('\n')[0]}`
    : succeeded
      ? `v${run.to} installed — restart to run it`
      : run
        ? `installing v${run.to}\u2026`
        : `Update available — v${u?.latest} (you have v${u?.current}).${advice}`;
  link.href = safeHref(u?.url);
  link.title = failed ? run.tail : '';

  /* A button only where the daemon says one can be run: mise, a Homebrew cask, or
     apt on a machine that can ask for a password. An AppImage and a `.dmg` are
     files somebody downloaded, and offering to upgrade what we cannot is worse
     than the link. */
  const go = /** @type {HTMLButtonElement} */ ($('updatego'));
  const command = offer?.kind === 'button' ? offer.command : null;
  go.hidden = !(command || run);
  go.disabled = !!run && run.running;
  go.textContent = run?.running ? 'Upgrading\u2026'
    : failed ? 'Retry' : succeeded ? 'Restart' : 'Upgrade';
  go.title = failed ? run.tail
    : succeeded
      ? 'Quits and comes back on the new version. Your sessions are resumed as they were.'
      : run ? 'The upgrade is running.'
        : `Runs \`${command}\`. Nothing changes until you restart, and your sessions `
          + 'are untouched either way.';
  go.onclick = async () => {
    // A restart takes the window down, so there is nothing to report back into:
    // the answer is the app coming back on the new version.
    // A build in a checkout comes back as the app its upgrade installed, not as
    // itself; the daemon says which, on the run.
    const restart = () => (run?.restart_into
      ? callHost('/api/window/restart-into', { exe: run.restart_into })
      : callHost('/api/window/restart'));
    try {
      await (succeeded ? restart() : call('/api/update/upgrade'));
    } catch (e) {
      toast(reason(e), true);
    }
  };

  $('updatex').onclick = async () => {
    // A finished run is the daemon's to forget, or it comes back on the next
    // reload. The nudge itself is dismissed in the page, like it always was.
    if (done) {
      try {
        await call('/api/update/upgrade/dismiss');
      } catch (e) {
        toast(reason(e), true);
      }
    }
    if (u) updateDismissed = u.latest;
    bar.hidden = true;
    stackBars();
    renderAgentUpdate();
  };
  keyActivate($('updatex'));
  bar.hidden = false;
}

/* The last thing this bar said when you waved it away. Keyed on the message, not
   on a version: every state it can be in — a newer build, a run in flight, a run
   that failed — is a different sentence, so anything new speaks up again while the
   same one stays quiet until the next launch. A version key could not tell a
   failure from the nudge that preceded it. */
/** @type {string | null} */
let agentDismissed = null;

function renderAgentUpdate() {
  const bar = $('agentbar');
  const u = snap.agent_update;
  /* The daemon's own state (`update::UpgradeRun`), not a flag set on click:
     a local "in progress" boolean has no way to learn that the run died, so it
     would sit disabled forever. It also survives a reload and shows in every
     window, which a local flag cannot. */
  const run = snap.upgrade_run;
  /* **The sessions an upgrade left behind, in every checkout.** A running agent
     goes on being the build it started as, so after any upgrade — from this bar
     or from `mise up` in a shell — the open sessions are the old Claude Code.
     The daemon marks each (`update::mark_stale`); this counts the ones not already
     queued, because a queued one is on its way and saying it again reads as a
     button that did nothing. */
  const leftBehind = everySession()
    .filter(({ session: x }) => x.agent_stale && x.alive && !x.restart_queued);
  if (!u && !run && !leftBehind.length) { bar.hidden = true; return; }
  // A finished run with nothing in its tail is the one that worked. Reported
  // rather than cleared, because the sessions you already have open go on printing
  // Claude Code's own upgrade notice — they really are still the old build — so a
  // bar that just vanished read as a button that had done nothing.
  const done = !!run && !run.running;
  const failed = done && !!run.tail;

  // A failure keeps the end of the output, which is the part that says why. Its
  // first line here, the whole tail in the tooltip: the bar is one line tall and a
  // stack trace in it would push the button off the end.
  //
  // `u` is only read in the last arm, and that is the only arm reachable with no
  // update pending: the check is refreshed when a run ends, so a run in flight can
  // outlive the nudge that started it.
  // The agent the run or the offer is about. A session left behind is named by
  // its own, and is Claude Code's when nothing else says.
  const agent = /** @type {import('./repo').Agent} */ (run?.agent ?? u?.agent ?? leftBehind[0]?.session.agent ?? 'claude');
  const who = AGENT_LABEL[agent];
  /* **Only that agent's.** The bar names one agent, and it used to count and
     restart every stale session of either: "Claude Code was upgraded — 3
     sessions" over two Codex ones, and a button that respawned them too. The
     other agent's come up once this bar has said its piece. */
  const stale = leftBehind.filter(({ session: x }) => x.agent === agent);
  const n = stale.length;
  const behind = `${n} session${n === 1 ? '' : 's'} still on the old one`;
  const msg = failed
    ? `${who} ${run.to} did not install: ${run.tail.split('\n')[0]}`
    : done
      ? n ? `${who} ${run.to} installed \u2014 ${behind}` : `${who} ${run.to} installed`
      : run
        ? `installing ${who} ${run.to}\u2026`
        : !u && n
          ? `${who} was upgraded \u2014 ${behind}`
          : `${who} ${u?.latest} available (you have ${u?.current})`;
  if (agentDismissed === msg) { bar.hidden = true; return; }

  $('agentmsg').textContent = msg;

  const succeeded = done && !failed;
  /* Restarting is what the bar offers once there is nothing to install: after a
     run that worked, and when an upgrade from outside the app is the only news. */
  const restarting = succeeded || (!u && !run && n > 0);
  const go = /** @type {HTMLButtonElement} */ ($('agentgo'));
  go.disabled = !!run && run.running;
  // Nothing to restart after an upgrade that left no session behind, so no button.
  go.hidden = restarting && !n;
  go.textContent = run?.running ? 'Upgrading\u2026'
    : failed ? 'Retry' : restarting ? 'Restart them' : 'Upgrade';
  // Says the safe thing out loud, because "upgrade the tool my agents are
  // running" reads risky and is not: mise repoints a versioned install, so a
  // session already going keeps the binary it loaded.
  const safety = 'Sessions already running are unaffected \u2014 they finish on the '
    + 'version they started with, and the next session you open gets the new one.';
  go.title = failed ? run.tail
    : restarting ? 'Restart when idle'
      : run ? `Running \`mise upgrade\`. ${safety}`
        : `Runs \`mise upgrade ${u?.tool}\`. ${safety}`;
  go.onclick = async () => {
    /* **Sessions, not the app.** This button used to quit and relaunch the whole
       app so `auto_resume` would respawn every agent — taking the drawer's
       processes and every other checkout down with it, for an upgrade that
       concerned none of them. Each checkout's own daemon restarts its own stale
       sessions, so the ask goes to every checkout that has one. */
    if (restarting) {
      const at = [...new Set(stale.map(({ checkout }) => checkout))];
      let now = 0;
      let later = 0;
      for (const c of at) {
        try {
          const r = await callOn(c, '/api/sessions/restart', { stale: true, agent });
          now += r.now;
          later += r.queued - r.now;
          // Left out by the daemon, because their agent is not on that PATH.
          if (r.missing?.length) toast(`not restarted, ${who} is not installed for: ${r.missing.join(', ')}`, true);
        } catch (e) {
          toast(reason(e), true);
        }
      }
      if (now || later) {
        toast(later
          ? `restarting ${now}, and ${later} more when their turn ends`
          : `restarting ${now} session${now === 1 ? '' : 's'} on the new ${who}`);
      }
      // The run's report has said what it had to once the sessions are on their way.
      if (done) call('/api/agent/upgrade/dismiss').catch((e) => toast(reason(e), true));
      return;
    }
    try {
      await call('/api/agent/upgrade');
      // Nothing to point at: the button disables itself on the next snapshot, the
      // one carrying the run, and this same bar reports how it ended.
      toast(`upgrading ${who} to ${run?.to ?? u?.latest}`);
    } catch (e) {
      toast(reason(e), true);
    }
  };
  // A finished run lives in the snapshot, so dismissing it there is what makes it
  // stay dismissed: a local flag would put the same bar back on the next reload,
  // and in every other window it never left. The nudge itself has nothing to clear
  // daemon-side — it is recomputed from mise — so that one stays local.
  $('agentx').onclick = () => {
    agentDismissed = msg;
    bar.hidden = true;
    stackBars();
    if (done) call('/api/agent/upgrade/dismiss').catch((e) => toast(e.message, true));
  };
  keyActivate($('agentx'));
  bar.hidden = false;
}

// The message the user dismissed. A *different* failure shows again; the same one
// stays hidden, the way the two update bars treat a version. Local rather than
// daemon-side because the daemon clears it itself on the next spawn — there is no
// stale state for a dismiss to have to reach.
/** @type {string | null} */
let agentErrorDismissed = null;

/** The agent would not start.
 *
 *  Board-level, because the session it happened to is already gone: a turnless row
 *  is forgotten and its worktree removed, so there is nothing left to hang a
 *  notice on. Without this the whole failure is invisible — the pane never opens
 *  and the rail never gains a row.
 */
function renderAgentError() {
  const bar = $('agenterrbar');
  const msg = snap.agent_error;
  if (!msg || agentErrorDismissed === msg) { bar.hidden = true; return; }
  $('agenterrmsg').textContent = msg;
  // Out loud as well: a failure with no row and no pane has nothing else a screen
  // reader could reach, which is the same gap `noteFor` closes in the settings pane.
  $('live').textContent = msg;
  $('agenterrx').onclick = () => {
    agentErrorDismissed = msg;
    bar.hidden = true;
    stackBars();
  };
  keyActivate($('agenterrx'));
  bar.hidden = false;
}

// The findings the user dismissed, joined. A *different* set shows again — a
// machine that loses its `node` after you dismissed a missing `gh` is a new thing
// to say — while the same set stays hidden. Local rather than daemon-side because
// the daemon never changes this list: it is read once at boot and is true until
// somebody installs the missing thing and restarts.
/* **A set, not one key, because the bar is per checkout.** `snap.machine` is the
   *active* checkout's findings, and with a single slot dismissing one checkout's
   bar spent the other's dismissal — so it came back on every switch, forever, since
   these findings never change. The key carries the checkout path; see `renderMachine`
   for why it has to. */
const machineDismissed = new Set();

/** The set of findings the bar is currently drawn from, so it is rebuilt only when
 *  they change. See `renderMachine`. */
/** @type {string | null} */
let machineDrawn = null;

/** What the boot preflight found.
 *
 *  **The one bar that explains other panes rather than reporting an event.** A
 *  missing `gh` reads as a PR pane saying `unavailable`; a `reviews_command` whose
 *  interpreter is absent reads as a queue saying `off`; a tracker the repo declares
 *  no server for reads as a story pass that hangs. Each of those has a cause the
 *  daemon knew at boot and put in a log — which, launched from Finder or a desktop
 *  entry, has no terminal behind it at all.
 */
function renderMachine() {
  const bar = $('machinebar');
  const found = snap.machine ?? [];
  /* The checkout is in the key, because most findings do not name it. The comment
     below assumed they did — only the trust and work-tree warnings interpolate a
     path, while a missing `gh`, `git` or `claude` reads identically everywhere — so
     one dismissal in one checkout hid the bar in every other. */
  const key = `${activeCheckout().path}\n${found.map((w) => w.what).join('\n')}`;
  if (!found.length || machineDismissed.has(key)) { bar.hidden = true; return; }
  /* **Drawn once per set of findings, not once per render.** This list is read at
     boot and never changes, and `render()` runs on every snapshot — several times
     a second while an agent works. Rebuilding the rows that often re-targets
     `:hover`, wipes the selection somebody is making over a missing binary's name,
     and can swallow the ✕ when a press lands across two rebuilds; `core.js` prices
     all three where `unchanged` is defined. */
  if (machineDrawn !== key) {
    machineDrawn = key;
    const list = $('machinelist');
    list.replaceChildren();
    for (const w of found) {
      const line = el('div', '', w.what);
      line.appendChild(el('span', 'machinecost', ` \u2014 ${w.cost}`));
      list.appendChild(line);
    }
    /* Out loud as well, for the same reason the agent-error bar does it: these
       explain panes a screen reader hears as "unavailable" with no cause.

       **On the change only, which is what the guard is really protecting.**
       `#live` is one `aria-live` region with five writers, and this one was
       rewriting it every render — so the "needs you" announcement, written
       synchronously just before the frame this runs in, was overwritten before it
       could be read, for the whole life of a daemon with one boot warning. */
    $('live').textContent = found.map((w) => `${w.what} — ${w.cost}`).join('. ');
    // Inside the guard with the rows: the closure only has to close over the key
    // the guard already tracks, and `keyActivate` is re-wiring a node nothing has
    // replaced. Left outside, the two did per frame what the guard exists to stop.
    $('machinex').onclick = () => {
      machineDismissed.add(key);
      bar.hidden = true;
      stackBars();
    };
    keyActivate($('machinex'));
  }
  bar.hidden = false;
}

/** Put the bars in a column, in order, however many are showing.
 *
 *  **Computed rather than a class meaning "second".** All four are `position:
 *  fixed` at the same spot, and the old rule was one `.stacked` class that the
 *  release bar's renderer set on the agent bar — a scheme with no spelling for a
 *  third, which would have sat on top of whichever was already there. Counting the
 *  visible ones is the only thing that can be right for any combination.
 */
const BAR_IDS = ['updatebar', 'agentbar', 'agenterrbar', 'machinebar'];
/** The bars on screen when they were last stacked, so one that came or went moves. */
const barsUp = new Set();
function stackBars() {
  let shown = 0;
  for (const id of BAR_IDS) {
    const bar = $(id);
    if (barsUp.has(id) === !bar.hidden) continue;
    // From the window's top edge, and back over it.
    const away = { transform: 'translate(-50%, -60px)' };
    if (bar.hidden) {
      barsUp.delete(id);
      leave(bar, { ...away, opacity: 0 }, 140);
    } else {
      barsUp.add(id);
      if (!stillMotion()) bar.animate([away, { transform: 'translate(-50%, 0)' }], { duration: 240, easing: EASE_OUT });
    }
  }
  for (const id of BAR_IDS) {
    const bar = $(id);
    if (bar.hidden) continue;
    // 10px is the first bar's own offset and 42 the gap the one `.stacked` rule
    // used (52 - 10), so a board with two bars looks exactly as it did.
    bar.style.top = `${10 + shown * 42}px`;
    shown += 1;
  }
}


import * as Rail from './js/rail.js';




/** Closes the queued-prompts popover while it is open. */
let closeQueued = /** @type {(() => void) | null} */ (null);

/** The header's "N prompts queued": the texts under the button, and Send now as a
 *  press of its own. The click used to type them in outright, so a look at what
 *  waited was also the send. Drawn as the notes list is, its nearest neighbour. */
async function showQueued(/** @type {import('./snapshot').SessionView} */ s, /** @type {HTMLElement} */ anchor) {
  if (closeQueued) {
    closeQueued();
    return;
  }
  const id = encodeURIComponent(s.id);
  /** @type {string[]} */
  let prompts;
  try {
    prompts = (await getOn(checkoutOf(s.id) ?? activeCheckout(), `/api/session/${id}/queued`)).prompts ?? [];
  } catch (e) {
    toast(reason(e), true);
    return;
  }
  if (!prompts.length) return;
  const panel = el('div', 'notelist');
  panel.setAttribute('role', 'dialog');
  panel.setAttribute('aria-label', 'Queued prompts');
  const head = panel.appendChild(el('div', 'notelist-head'));
  head.appendChild(el('span', null, `${prompts.length} prompt${prompts.length === 1 ? '' : 's'} wait for the turn to end`));
  const rows = panel.appendChild(el('div', 'notelist-rows'));
  for (const text of prompts) rows.appendChild(el('div', 'queued-row', text));
  const foot = panel.appendChild(el('div', 'notelist-foot'));
  foot.appendChild(el('span', 'notebox-hint', 'A turn stopped with Escape never says it ended'));
  const send = /** @type {HTMLButtonElement} */ (foot.appendChild(el('button', 'head-btn notebox-add', 'Send now')));
  send.type = 'button';
  send.onclick = async () => {
    close();
    try {
      await callFor(s.id, `/api/session/${id}/deliver-inbox`);
      toast('sent');
    } catch (e) {
      toast(reason(e), true);
    }
  };
  document.body.appendChild(panel);
  const r = anchor.getBoundingClientRect();
  panel.style.top = `${r.bottom + 4}px`;
  panel.style.maxHeight = `${window.innerHeight - r.bottom - 12}px`;
  panel.style.left = `${Math.max(8, Math.min(r.left, window.innerWidth - panel.offsetWidth - 8))}px`;
  send.focus();
  const away = (/** @type {MouseEvent} */ e) => {
    if (panel.contains(/** @type {Node} */ (e.target)) || anchor.contains(/** @type {Node} */ (e.target))) return;
    close();
  };
  panel.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    e.stopPropagation();
    close();
  });
  function close() {
    dropPanel(panel);
    window.removeEventListener('mousedown', away, true);
    closeQueued = null;
    anchor.focus();
  }
  closeQueued = close;
  window.addEventListener('mousedown', away, true);
}

function renderContext() {
  const s = currentSession();
  const wsId = currentWorkspaceId();
  const w = workspaceById(wsId);

  /* PRs are opened against upstream while branches live on the fork (§6), so
     the header names both rather than collapsing them into one path.

     **It names the checkout too, once there is more than one.** Everything to the
     right of this strip describes one checkout, and with several in the rail the
     header is the only place that says which — the leaf alone, since two checkouts
     of one repository share the repository name and differ exactly there. */
  /* **The mark's tooltip is the one place the repository survives a single-project
     rail.** Every fold header carries `repoSummary` on hover, but a rail with one
     project draws no header at all — deliberately, since a heading naming the only
     project there is is noise — so with one open this says what the strip used to.
     With several, each says its own and this names the app instead. */
  $('brand').title = CHECKOUTS.length === 1
    ? `orchd ${snap.version || ''}\n\n${repoSummary(activeCheckout())}`.trim()
    : `orchd ${snap.version || ''}`.trim();
  $('ctxcrumb').textContent = (s && checkoutOf(s.id)?.name) || activeCheckout().name || '';
  $('ctxname').textContent = s ? Rail.rowName(s, { id: wsId }) : (wsId || 'no session');
  // The split under a diff or a file (#52) is this same session, so it wears the same name.
  $('agentname').textContent = $('ctxname').textContent;
  $('ctxforked').hidden = !(s && s.forked_from);
  /* The agent, when it is a question at all: only when this checkout's open
     sessions run on more than one. Two installed is not enough, since with Codex
     on the PATH every Claude Code session said so while nothing else was running. */
  const agent = $('ctxagent');
  const mixed = new Set(snap.sessions.filter((x) => !isArchived(x)).map((x) => x.agent)).size > 1;
  agent.hidden = !s || !mixed;
  agent.textContent = s ? AGENT_LABEL[s.agent] ?? s.agent : '';
  /* **What waits for the turn to end.** `Stop` types it in, and a turn stopped
     with Escape sends no `Stop`, so the popover's Send now types it in early. */
  const queued = $('ctxqueued');
  const waiting = s?.inbox ?? 0;
  queued.hidden = !waiting;
  queued.textContent = `${waiting} prompt${waiting === 1 ? '' : 's'} queued`;
  queued.title = `${waiting === 1 ? 'A prompt waits' : `${waiting} prompts wait`} for this session's turn to end. `
    + 'Click to read them, and send them now from there.';
  queued.onclick = s ? () => { void showQueued(s, queued); } : null;
  const notes = $('ctxnotes');
  const kept = wsId ? Notes.list(wsId).length : 0;
  notes.hidden = !kept;
  notes.textContent = `${kept} note${kept === 1 ? '' : 's'}`;
  notes.title = `${kept === 1 ? 'A review note waits' : `${kept} review notes wait`} for you to send ${kept === 1 ? 'it' : 'them'}`;
  notes.onclick = wsId ? () => Notes.showList(wsId, notes) : null;
  /* **`branch`, not `branches[0]`.** `branches` is every branch this workspace has
     ever held and never prunes, in no order at all — so the header labelled with
     one branch was naming an arbitrary member of that history, and which one it
     picked moved with a `HashSet` rehash. `WorkspaceView` warns about exactly this
     conflation where it declares the two fields; this is the reader that was
     making it. `branch` is what the tree has checked out now, which is what a
     header beside the session's name means. */
  $('ctxbranch').textContent = (w && w.branch) || '';
  /* The worktree, beside its branch. A name you typed or Claude's title says which
     conversation; this says which tree it is in, which the rail's grouping shows
     and the pane did not. Left out when the name already is the workspace, the
     fallback for a session with no title, or the header says it twice. */
  const wsLabel = wsId ? (w?.is_main ? 'main' : wsId) : '';
  const ws = $('ctxws');
  ws.textContent = wsLabel;
  ws.hidden = !wsLabel || $('ctxname').textContent === wsLabel;
  const pr = wsId ? prForWorkspace(wsId) : null;
  const own = prsOf(s);
  /* **No session state here** ("working", "interrupted"): the rail row says it
     beside the dot, and the pane under this header shows it. Only the
     workspace's PR, when the session has none linked, which the PRs tab lists. */
  const prBit = pr && s && !own.length && !handedToPr(s) ? `#${pr.number} ${prState(pr)}` : '';
  $('ctxstate').textContent = prBit;
  /** @type {HTMLElement} */ ($('ctxstate').previousElementSibling).hidden = !prBit;
  $('killbtn').style.display = s && s.alive ? '' : 'none';
  Voice.render();
}

// ---------------------------------------------------------------------------
// Drawer — available on every workspace, not just main (§9)
// ---------------------------------------------------------------------------
import * as Drawer from './js/drawer.js';

// ---------------------------------------------------------------------------
// Diff (§5)
// ---------------------------------------------------------------------------
import * as Diff from './js/diff.js';
import { toggleBlame } from './js/viewer.js';

/* **A file dropped on the window is the page's, always.** The native drop
   handler is off so the rail's own drag works (see `main.rs`), which left a
   dropped file to the webview's default: navigate to it, and the app was gone
   until a restart. So every file drag is taken here. One dropped on a session's
   terminal types its path there, the way a terminal does; anywhere else it is
   refused with a word about where to put it.
   **A URL is a file too, as far as the webview is concerned.** A guard that
   asked only for `Files` let a PDF from the file manager through on WebKitGTK,
   and the app became a PDF viewer; asking for `text/uri-list` as well holds.
   One of the page's own links dragged onto a terminal types its URL, the way a
   terminal takes one. Telling those apart by a flag from `dragstart` was tried,
   and a drag that never ended left it set and every file drop after it typed
   nothing. */
const carriesFiles = (/** @type {DragEvent} */ e) =>
  [...(e.dataTransfer?.types ?? [])].some((t) => t === 'Files' || t === 'text/uri-list');
const overTerminal = (/** @type {DragEvent} */ e) =>
  !!(/** @type {HTMLElement} */ (e.target).closest?.('#termwrap')) && !!currentSession();
/** Whether the last `dragover` was on a session's terminal. A drop the desktop
 *  shell takes natively (`wire_file_drops` in main.rs) arrives with no position
 *  the page can use, so this is where it landed. */
let overTerm = false;
window.addEventListener('dragover', (e) => {
  if (!carriesFiles(e)) return;
  e.preventDefault();
  const on = overTerminal(e);
  overTerm = on;
  if (e.dataTransfer) e.dataTransfer.dropEffect = on ? 'copy' : 'none';
  $('termwrap').classList.toggle('dropping', on);
});
window.addEventListener('dragleave', (e) => {
  // `overTerm` stays: GTK sends its leave just before a native drop, and every
  // drag sets it again on its first `dragover`.
  if (!e.relatedTarget) $('termwrap').classList.remove('dropping');
});
/* **On Linux the drop is the desktop shell's, with the real paths.** WebKitGTK
   hands the page a file manager's drop with neither its path nor its bytes, so
   `main.rs` takes it off GTK and calls this instead of the page seeing a `drop`
   at all. */
window.orchDrop = (paths) => {
  $('termwrap').classList.remove('dropping');
  const s = currentSession();
  const on = overTerm;
  overTerm = false;
  if (!s || !on) {
    toast('drop a file on a session\'s terminal to hand the agent its path');
    return;
  }
  typePaths(s.id, paths);
};
window.addEventListener('drop', (e) => {
  if (!carriesFiles(e)) return;
  e.preventDefault();
  $('termwrap').classList.remove('dropping');
  const s = currentSession();
  if (!s || !overTerminal(e) || !e.dataTransfer) {
    toast('drop a file on a session\'s terminal to hand the agent its path');
    return;
  }
  void dropIntoSession(s.id, e.dataTransfer);
});

/** A path as a shell and Claude Code both read it: bare when it is plain,
 *  single-quoted when a space or a quote would split it. */
const quotePath = (/** @type {string} */ p) =>
  (/^[\w@%+=:,./-]+$/.test(p) ? p : `'${p.replace(/'/g, `'\\''`)}'`);

/** Type the dropped files' paths into the session. A drop that names its files
 *  (a Linux file manager) is typed as it is; one that only carries their bytes
 *  (a Mac webview) is saved to the session's scratchpad first. A web URL is the
 *  last resort and typed as it is, which is what a terminal does with one: an
 *  image dragged out of a browser carries its URL *and* its bytes, and the saved
 *  file is what the agent can read. */
async function dropIntoSession(/** @type {string} */ session, /** @type {DataTransfer} */ dt) {
  // `#` starts a comment line in a uri-list.
  const uris = (dt.getData('text/uri-list') || '').split(/\r?\n/).filter((u) => u && !u.startsWith('#'));
  /** @type {string[]} */
  const paths = uris.filter((u) => u.startsWith('file://')).map((u) => decodeURIComponent(new URL(u).pathname));
  if (!paths.length) {
    for (const f of [...dt.files]) {
      try {
        const q = new URLSearchParams({ session, name: f.name });
        paths.push((await bytesOn(activeCheckout(), `/api/session/drop?${q}`, f)).path);
      } catch (err) {
        toast(`${f.name}: ${reason(err)}`, true);
      }
    }
  }
  if (!paths.length && !dt.files.length) paths.push(...uris);
  if (!paths.length) {
    // Said rather than swallowed: a drop that types nothing read as a drop that
    // had not arrived.
    toast('that drop carried no file the page can read', true);
    return;
  }
  typePaths(session, paths);
}

/** Type paths into a session's terminal as one paste, the way a terminal takes a
 *  dropped file. */
function typePaths(/** @type {string} */ session, /** @type {string[]} */ paths) {
  if (!Term.pasteInto(activeCheckout(), `session:${session}`, paths.map(quotePath).join(' ') + ' ')) {
    toast('that session has no terminal open to type into', true);
  }
}

/** Ask for a line and send the pane on top there. */
async function goToLine() {
  const lineOf = (/** @type {string} */ v) => Number.parseInt(v.trim(), 10);
  const asked = await promptBox('Go to line', {
    placeholder: 'line number',
    ok: 'Go',
    check: (v) => (lineOf(v) >= 1 ? null : 'not a line number'),
  });
  if (asked == null) return;
  const line = lineOf(asked);
  const went = Editor.isOpen() ? Editor.goTo(line)
    : FileView.isOpen() ? FileView.goTo(line)
      : Find.isOpen() ? Find.goTo(line)
        : Diff.state.open ? Diff.goTo(line) : false;
  if (!went) toast(`line ${line} is not on screen here`, true);
}

// ---------------------------------------------------------------------------
// Review queue (§6b)
// ---------------------------------------------------------------------------

import * as Queue from './js/queue.js';
import * as Find from './js/find.js';
import * as Editor from './js/editor.js';
import * as FileView from './js/fileview.js';
import * as Split from './js/split.js';
import * as Refine from './js/refine.js';
import * as Review from './js/review.js';
import * as PrTab from './js/prtab.js';
import * as Automations from './js/automations.js';
import * as Notes from './js/notes.js';
import * as Voice from './js/voice.js';
Notes.onChange(renderContext);
FileView.onCompare((ws, path, ev) => void Diff.compareWith(ws, path, ev));



// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

// What picking a session means: open its terminal, redraw, and put the cursor
// where you are about to type. Registered rather than called by the rail, so the
// rail does not have to know about rendering.
onSelection((id, auto) => {
  // Picking a session is going back to work: the legend was an aside, and leaving
  // it up over the pane you just chose is the app arguing with you.
  closeLegend();
  const s = currentSession();
  // A session created a moment ago is not in the snapshot yet. Blanking the
  // terminal here would strand it: the next snapshot sees `selected` already
  // set and never opens one.
  // A stopped session has no pty; `renderStopped` puts Resume where the terminal was.
  const shown = s && !isStopped(s) ? Term.show(activeCheckout(), `session:${s.id}`, $('termwrap')) : null;
  render();
  // Picking a session is picking where you are about to type. After the frame
  // that un-hides it, for the same reason the drawer waits: xterm refuses focus
  // while its host still has no dimensions. Not while you are typing in a box:
  // the app picks a session for you when one ends, and that must not reach into
  // an open rename and take the keyboard.
  if (shown && !typingElsewhere() && !tabOver()) {
    requestAnimationFrame(() => {
      try {
        shown.term.focus();
      } catch (e) { /* disposed while we waited */ }
    });
  }
});





/** Teardown is offered, never automatic, and the preflight is what makes it safe.
 *
 *  **No confirm, and the preflight is why.** The eight checks refuse a tree that is
 *  dirty, unpushed or has a session in it, and they write the recovery record
 *  `revive` rebuilds from — at the same absolute path. So a wrong press costs one
 *  rebuild, not any work, which is the line this UI draws: a box is for what
 *  cannot be got back. The checks are still shown, in the toast rather than in a
 *  question, because "clean, pushed, nobody in it" is worth reading either way. */
async function teardown(/** @type {string} */ wsId) {
  let pf;
  try {
    pf = await get(`/api/workspace/${encodeURIComponent(wsId)}/preflight`);
  } catch (e) {
    return toast(reason(e), true);
  }
  const lines = pf.checks.map((/** @type {{ passed: boolean, name: string, detail: string }} */ c) => `${c.passed ? '✓' : '✗'} ${c.name} — ${c.detail}`);
  if (!pf.can_remove) {
    return toast(`cannot remove ${wsId}:\n${lines.join('\n')}`, true);
  }
  try {
    await call(`/api/workspace/${encodeURIComponent(wsId)}/teardown`);
    toast(`removed ${wsId}:\n${lines.join('\n')}`);
  } catch (e) {
    toast(reason(e), true);
  }
}

$('ovclose').onclick = Diff.close;
$('ovprev').onclick = () => Diff.step(-1);
$('ovnext').onclick = () => Diff.step(1);
$('filestitle').onclick = (ev) => Diff.setView('changes', ev);
$('filestree').onclick = (ev) => Diff.setView('files', ev);
$('ovws').onclick = async () => {
  // A re-diff replaces what the editor is showing, so an open edit goes first.
  if (Editor.isOpen() && !(await Editor.close())) return;
  void Diff.toggleWs();
};
$('ovmode').onclick = async (ev) => {
  // A press on the half that is already open asks for nothing.
  const want = /** @type {HTMLElement} */ (ev.target).closest('[data-v]')?.getAttribute('data-v');
  if (want && want === (Diff.state.split ? 'split' : 'unified')) return;
  // `closeEditor` is async — it may draw a confirm box — so the guard has to
  // await it. Un-awaited, `!promise` is always false and the mode flipped while
  // "Discard unsaved edits?" was still on screen, whatever you answered.
  if (Editor.isOpen() && !(await Editor.close())) return;
  Diff.state.split = !Diff.state.split;
  Diff.render();
};
$('ovedit').onclick = () => (Editor.isOpen() ? Editor.close() : Diff.openEditor());
$('ovsave').onclick = Editor.save;

/* **Modifier-click goes to a definition, in either viewer.**
 *
 * Wired here rather than in one of them because it belongs to neither: `source.js`
 * knows how to read the word under a pointer, `find.js` knows how to answer, and
 * the two viewers only have to draw a line the same way — which they do, since the
 * renderer became one file.
 *
 * The modifier is `appMod`, so ⌘ on macOS and Ctrl elsewhere. That is not a
 * preference: `Ctrl`-click on a Mac is a right-click, and would open a context
 * menu instead of a definition. */
for (const [id, where] of [['diffbody', () => Diff.state.path], ['fnsrc', Find.shownPath], ['fvsrc', FileView.shownPath]]) {
  /* The file pane sits over the finder — same `z-index`, later in the document —
     so a jump made *from* it has to take it down, or the search runs and repaints
     behind a pane that covers it and nothing appears to happen. */
  $(/** @type {string} */ (id)).addEventListener('click', (ev) => {
    const click = /** @type {MouseEvent} */ (ev);
    if (!appMod(click)) return;
    const inFile = /** @type {() => string | null} */ (where)();
    const symbol = symbolAt(click);
    if (!inFile || !symbol) return;
    // Or the click also starts a selection under the overlay that replaces it.
    click.preventDefault();
    void (async () => {
      if (id === 'fvsrc' && !await FileView.close()) return;
      await Find.definitionOf(inFile, symbol);
    })();
  });
}

/** The checkout a terminal event names, or the active one when it names none
 *  the page knows. */
const checkoutAt = (/** @type {string} */ checkout) =>
  CHECKOUTS.find((c) => c.path === checkout) ?? activeCheckout();

/* **And a path the agent printed opens the same viewer.** `term.js` finds it in
   the buffer and knows nothing else; this half is the part that needs the
   snapshot, which is the same division the modifier-click above follows.

   Two answers have to come from somewhere other than the text. **Which workspace**,
   because a drawer terminal is not always the session you are looking at; and
   **what a relative path is relative to**, which is the pty's own directory
   rather than the workspace root — a shell started somewhere else prints paths
   from there. */
/* **A folder no workspace holds opens in the file manager** (#56): an agent leaves
   its work in a temporary folder "somewhere" and prints the path. Asked of the
   daemon (`api::outside_folder`), which opens only a folder, never a file, and
   never anything inside an app bundle. Answers are kept a few seconds, so a sweep
   of the pointer over the scrollback is one request per path, not one per line. */
/** @type {Map<string, { at: number, yes: Promise<boolean> }>} */
const outsideFolders = new Map();
const isOutsideFolder = (/** @type {string} */ checkout, /** @type {string} */ path) => {
  if (!path.startsWith('/') && !path.startsWith('~/')) return Promise.resolve(false);
  const key = `${checkout}\n${path}`;
  const kept = outsideFolders.get(key);
  if (kept && Date.now() - kept.at < 5_000) return kept.yes;
  const yes = callOn(checkoutAt(checkout), '/api/open/folders', { paths: [path] })
    .then((r) => !!r?.folders?.[0], () => false);
  outsideFolders.set(key, { at: Date.now(), yes });
  return yes;
};
const openOutsideFolder = (/** @type {string} */ checkout, /** @type {string} */ path) =>
  void callOn(checkoutAt(checkout), '/api/open/folder', { path }).catch((e) => toast(reason(e), true));

/* **And a file no workspace holds opens read-only in the viewer**: a plan or a
   report an agent left in `~/development/claude-plans/` and printed. The daemon
   expands `~/` and reads it (`preview::outside_file`); the editor stays shut,
   because it writes to a workspace. `known` is the answer once it is in, for the
   hover, which cannot wait. */
/** @type {Map<string, { at: number, yes: Promise<boolean>, known?: boolean }>} */
const outsideFiles = new Map();
const outsidePath = (/** @type {string} */ path) => path.startsWith('/') || path.startsWith('~/');
const isOutsideFile = (/** @type {string} */ checkout, /** @type {string} */ path) => {
  if (!outsidePath(path)) return Promise.resolve(false);
  const key = `${checkout}\n${path}`;
  const kept = outsideFiles.get(key);
  if (kept && Date.now() - kept.at < 5_000) return kept.yes;
  /** @type {{ at: number, yes: Promise<boolean>, known?: boolean }} */
  const entry = { at: Date.now(), yes: Promise.resolve(false) };
  entry.yes = fetch(FileView.outsideUrl(checkoutAt(checkout).base, path), { method: 'HEAD' })
    .then((r) => r.ok, () => false)
    .then((ok) => { entry.known = ok; return ok; });
  outsideFiles.set(key, entry);
  return entry.yes;
};

Term.onPathClick(({ checkout, target, path, line, last, ev }) => {
  const state = snapshotOf(checkout) ?? snap;
  const where = ptyRoot(state, target);
  if (!where) return;
  const at = locate(state, where, path, checkout);
  const scratch = scratchpadOf(state, target, path);
  const openScratch = () => scratch
    && void FileView.openScratch(scratch.workspace, scratch.session, scratch.abs, checkoutAt(checkout));
  if (!at) {
    if (scratch) return openScratch();
    // A file opens read-only here, a folder in the file manager.
    return void isOutsideFile(checkout, path).then(async (file) => {
      if (file) return FileView.openOutside(where.workspace, path, checkoutAt(checkout));
      if (await isOutsideFolder(checkout, path)) return openOutsideFolder(checkout, path);
      toast(`${path} could not be found`, true);
    });
  }
  /* **The file viewer, not the finder.** Opening one file used to take over the
     search overlay, which threw away whatever search was in it and answered a
     question about a single file with the machine built to list many. */
  void FileView.candidates(at.workspace, at.rel).then(async (found) => {
    if (found.length) return FileView.open(at.workspace, found, line, last, ev);
    // No file by that name, so it may be a folder, and a click lists what is in it.
    const dirs = await FileView.foldersOf(at.workspace, at.rel);
    if (dirs.length) return FileView.openFolder(at.workspace, dirs, ev);
    // `scratchpad/<file>` is how an agent names its own scratchpad in prose.
    if (!scratch) return toast(`no ${at.rel} in this workspace`, true);
    openScratch();
  });
});

/* **A `! command` runs in the session that printed it, by default.** Typed as
   `! command`, Claude Code's bash mode, so the output lands in the conversation
   the agent asked from. The tell route owns when: mid-turn, a permission prompt
   or a question refuse with a toast, and a sleeping session gets it on waking.
   A pane that is not a session's, and the menu's other item, type it into a new
   shell in this pane's drawer, not run. The drawer shows the current workspace,
   so a pane from any other one is refused rather than given a shell you cannot
   see. */
Term.onCommandClick(({ checkout, target, cmd, into, slash }) => {
  if (into === 'session' && target.startsWith('session:')) {
    const id = target.slice('session:'.length);
    // A slash command is typed as itself: it is the agent's, not bash mode's.
    return void callOn(checkoutAt(checkout), `/api/session/${encodeURIComponent(id)}/tell`, { text: slash ? cmd : `! ${cmd}` })
      .then((r) => { if (r?.waking) toast('waking the session, the command goes in when it is up'); })
      .catch((e) => toast(reason(e), true));
  }
  const where = ptyRoot(snapshotOf(checkout) ?? snap, target);
  if (!where || where.workspace !== currentWorkspaceId()) {
    return toast('that pane is not in the workspace the drawer shows', true);
  }
  void newShell(cmd);
});

/* **And a path is underlined only where the click would find a file.** A slash
   alone used to be enough, so a branch name and a slash command both drew a link
   that answered "no such file". Resolved the way the click resolves it, through
   `locate`, so the two cannot disagree about a `.plan` path either. */
Term.onPathCheck(({ checkout, target, paths }) => {
  const state = snapshotOf(checkout) ?? snap;
  const where = ptyRoot(state, target);
  if (!where) return Promise.resolve(paths.map(() => false));
  const at = checkoutAt(checkout);
  return Promise.all(paths.map((path) => {
    /* A scratchpad file is underlined only if it is there: a HEAD to the route
       that serves it, which reads no body and refuses anything outside the
       session's own scratchpad. */
    const scratch = scratchpadOf(state, target, path);
    const inScratch = () => (scratch
      ? fetch(FileView.scratchUrl(at.base, scratch.session, scratch.abs), { method: 'HEAD' })
        .then((r) => r.ok, () => false)
      : Promise.resolve(false));
    /* A path through a link out of the checkout is named by the list, so with
       no list in yet it waits for one. */
    const found = locate(state, where, path, checkout) ?? (path.startsWith('/')
      ? FileView.listed(at, where.workspace, 2_000)
        .then(() => locate(state, where, path, checkout), () => null)
      : null);
    return Promise.resolve(found).then((hit) => {
      if (!hit) {
        return inScratch().then(async (ok) => ok
          || await isOutsideFile(checkout, path) || isOutsideFolder(checkout, path));
      }
      // A workspace file by that name wins over the scratchpad shorthand.
      return FileView.known(at, hit.workspace, hit.rel).then((k) => k || inScratch());
    });
  }));
});

/* And what the click would open, said on hover: the path from the workspace root,
   or how many there are to pick from. Read from the list the underline was drawn
   from, so it never walks the tree. */
Term.onPathHover(({ checkout, target, path }) => {
  const state = snapshotOf(checkout) ?? snap;
  const where = ptyRoot(state, target);
  if (!where) return null;
  const hit = locate(state, where, path, checkout);
  return (hit && FileView.hoverFor(checkout, hit.workspace, hit.rel))
    ?? scratchpadOf(state, target, path)?.abs
    ?? (outsideFiles.get(`${checkout}\n${path}`)?.known ? `${path} (read-only)` : null)
    // Underlined only once the daemon said it is a file or a folder, so this is the folder.
    ?? (outsidePath(path) ? `${IS_MAC ? 'Open in Finder' : 'Open in the file manager'}: ${path}` : null);
});

/* **The same path, with the other two things you can do to it.** A click opens
   the file here; the menu is where "open the folder" and "hand it to the machine"
   live, because a click cannot offer three answers without guessing which one was
   meant. The items are the daemon's to carry out: the page knows a
   workspace-relative path and nothing about what that is on disk, which is the
   boundary that keeps a path an agent printed from becoming a way to open
   anything on the machine. */
Term.onPathMenu(({ checkout, target, path, line, last, ev }) => {
  const state = snapshotOf(checkout) ?? snap;
  const where = ptyRoot(state, target);
  if (!where) return;
  const hit = locate(state, where, path, checkout);
  if (!hit) {
    // The scratchpad image the click opens has the same two items here.
    const scratch = scratchpadOf(state, target, path);
    if (!scratch) {
      return void isOutsideFolder(checkout, path).then((folder) => (folder
        ? openMenu(ev, [
          [IS_MAC ? 'Open with Finder' : 'Open with the file manager', null, () => openOutsideFolder(checkout, path)],
          copyRow('Copy path', path),
        ])
        : toast(`${path} is outside this workspace`, true)));
    }
    const own = checkoutAt(checkout);
    return openMenu(ev, [
      ['Open here', null, () => void FileView.openScratch(scratch.workspace, scratch.session, scratch.abs, own)],
      copyRow('Copy path', scratch.abs),
    ]);
  }
  const { workspace, rel } = hit;
  /* `callOn` with the terminal's own checkout, not `call`: the pane you
     right-clicked is not always the one the selection is in. **Looked up by path
     at the moment of the click**, because `setCheckouts` replaces every `Target`
     on each snapshot — a captured one holds a base and a token that a daemon
     restart makes worthless. */
  const reveal = (/** @type {string[]} */ found, /** @type {boolean} */ folder) => {
    const [first] = found;
    if (!first) return toast(`no ${rel} in this workspace`, true);
    const at = checkoutAt(checkout);
    void callOn(at, '/api/open/reveal', { workspace, path: first, folder })
      .catch((e) => toast(reason(e), true));
  };
  /* **All three items resolve the text the same way.** The two OS ones used to
     take `rel` straight from the pty's own directory, which is the case the
     lookup exists for: an agent names a file, and joining that onto the cwd
     points at a folder that merely *could* hold it. `resolve_in_workspace` only
     needs the parent to exist, so the daemon then opened the wrong directory
     while "Open here" on the same menu found the real file. One answer per
     menu. */
  const resolved = () => FileView.candidates(workspace, rel);
  const manager = IS_MAC ? 'Open with Finder' : 'Open with the file manager';
  /* The path as it was printed, and with its line when it had one, which is what
     a PR comment or another agent takes. */
  /** @type {import('./js/core.js').MenuItem[]} */
  const copies = [
    copyRow('Copy path', path),
    ...(line ? [copyRow(`Copy ${path}:${line}`, `${path}:${line}`)] : []),
  ];
  /* **A folder gets its files instead**, and the file manager on the folder itself
     rather than on its parent. Decided from the list the underline was drawn from,
     so a right-click on a file waits for no second walk. */
  if (FileView.isFolder(checkout, workspace, rel)) {
    void FileView.foldersOf(workspace, rel).then((dirs) => {
      if (!dirs.length) return toast(`no ${rel} in this workspace`, true);
      const [first] = dirs;
      FileView.openFolder(workspace, dirs, ev, [
        ...(dirs.length > 1 || !first ? [] : /** @type {import('./js/core.js').MenuItem[]} */ ([
          [manager, null, () => void callOn(checkoutAt(checkout),
            '/api/open/reveal', { workspace, path: first.folder, folder: false })
            .catch((e) => toast(reason(e), true))],
        ])),
        ...copies,
      ]);
    });
    return;
  }
  openMenu(ev, [
    ['Open here', null, () => void resolved()
      .then((found) => FileView.open(workspace, found, line, last, ev))],
    ['Open the folder', null, () => void resolved().then((found) => reveal(found, true))],
    [manager, null, () => void resolved().then((found) => reveal(found, false))],
    ...copies,
  ]);
});

/** The workspace a terminal belongs to, and the directory its output is written
 *  from.
 *
 *  @param {any} state the snapshot of the checkout that terminal belongs to
 *  @param {string} target `session:<id>` or `proc:<id>`, as `Term.show` names them
 */
function ptyRoot(state, target) {
  const id = target.slice(target.indexOf(':') + 1);
  if (target.startsWith('session:')) {
    const s = state.sessions.find((/** @type {any} */ x) => x.id === id);
    const w = workspaceById(s?.workspace ?? null, state);
    return s && w ? { workspace: w.id, root: w.path, cwd: s.cwd || w.path } : null;
  }
  for (const w of state.workspaces) {
    const p = (w.processes ?? []).find((/** @type {any} */ x) => x.id === id);
    if (p) return { workspace: w.id, root: w.path, cwd: p.cwd || w.path };
  }
  return null;
}

/** The workspace `path` lives in and the path as `/api/file` wants it, relative
 *  to that workspace's root, or `null` when no workspace in the checkout holds it.
 *
 *  The pty's own workspace answers first. **Then any other**, because a worktree
 *  can link a directory back to main (the monorepo's `.plan`), and an agent writing
 *  through that link prints main's absolute path. That is main's file, so it opens
 *  in main rather than being refused. The deepest root wins, since worktrees can
 *  sit inside main.
 *
 *  **Last, the pty's own workspace's links out of the checkout**: a `.plan` that
 *  leads to a plans folder outside the repo gets that folder's path printed, and
 *  [`FileView.throughLink`] names it as `.plan/…` again, from the list the
 *  underline asked for. The daemon reads through such a link (`resolve_to_read`).
 *
 *  The `..` walk is not ceremony: `src/../../../etc/passwd` starts with the root
 *  as a string and leaves it as a path, and a check that compares before
 *  resolving is a check that reads the wrong file.
 *
 *  @param {any} state the snapshot of the checkout that terminal belongs to
 *  @param {{ workspace: string, root: string, cwd: string }} where
 *  @param {string} path
 *  @param {string} checkout the terminal's own checkout, by path */
function locate(state, where, path, checkout) {
  // The page has no HOME, so a `~/` path is the daemon's (`/api/outside/file`).
  if (path.startsWith('~/')) return null;
  const abs = resolvePath(path.startsWith('/') ? path : `${where.cwd}/${path}`);
  const under = (/** @type {string} */ dir) => {
    const root = resolvePath(dir.startsWith('/') ? dir : `/${dir}`);
    return abs.startsWith(`${root}/`) ? abs.slice(root.length + 1) : null;
  };
  const own = under(where.root);
  if (own) return { workspace: where.workspace, rel: own };
  /** @type {{ workspace: string, rel: string } | null} */
  let best = null;
  for (const w of state.workspaces) {
    const rel = under(w.path);
    if (rel && (!best || rel.length < best.rel.length)) best = { workspace: w.id, rel };
  }
  if (best) return best;
  const linked = FileView.throughLink(checkout, where.workspace, abs);
  return linked ? { workspace: where.workspace, rel: linked } : null;
}

/** The file an agent printed from its own Claude Code scratchpad, if that is
 *  what `path` is: `<tmp>/claude-<uid>/<slug of its cwd>/<id>/scratchpad/…`, or
 *  `scratchpad/…`, which is how an agent names that folder in prose. The daemon
 *  resolves the short form, since the page does not know the uid.
 *
 *  **Outside every workspace, so `locate` refuses it, and that was the whole
 *  answer**: the screenshots an agent takes land there and could not be clicked.
 *  Only a session's own pane, only its own scratchpad; the daemon checks the
 *  same shape again on the resolved file (`preview::in_scratchpad`).
 *
 *  @param {any} state @param {string} target @param {string} path */
function scratchpadOf(state, target, path) {
  if (!target.startsWith('session:')) return null;
  const id = target.slice('session:'.length);
  const s = state.sessions.find((/** @type {any} */ x) => x.id === id);
  if (!s?.cwd) return null;
  if (path.startsWith('scratchpad/')) return { session: id, workspace: s.workspace, abs: path };
  if (!path.startsWith('/')) return null;
  const abs = resolvePath(path);
  const slug = s.cwd.replace(/[/.]/g, '-');
  const at = abs.indexOf(`/${slug}/${id}/scratchpad/`);
  // The folder above the slug is `claude-<uid>`, which is the rest of the shape.
  if (at < 0 || !/\/claude-\d+$/.test(abs.slice(0, at))) return null;
  return { session: id, workspace: s.workspace, abs };
}

/** An absolute path with its `.` and `..` segments taken out. */
function resolvePath(/** @type {string} */ path) {
  const out = [];
  for (const part of path.split('/')) {
    if (!part || part === '.') continue;
    if (part === '..') out.pop();
    else out.push(part);
  }
  return `/${out.join('/')}`;
}

/* While the modifier is held, source reads as clickable. The affordance stops at
   the cursor: underlining the word itself would need a span per word, which is
   the DOM cost the viewer's banding exists to avoid. */
const modHeld = (/** @type {KeyboardEvent} */ e) => document.body.classList.toggle(
  'modheld', IS_MAC ? e.metaKey : e.ctrlKey && !e.metaKey);
window.addEventListener('keydown', modHeld, true);
window.addEventListener('keyup', modHeld, true);
window.addEventListener('blur', () => document.body.classList.remove('modheld'));
// The find overlay's own chrome: its two boxes and three toggles all ask the
// same question again, so the module wires them rather than five lines here.
Find.init();
FileView.init();
Split.init();
// Not `onclick = newShell`: the click event would arrive as the text to type.
$('addshell').onclick = () => void newShell();
$('keyhelpx').onclick = () => closeLegend();
/* The help's two halves, driven the way the settings tabs are: a click, or the
   arrow keys along the column. */
{
  const tabs = /** @type {HTMLElement[]} */ ([...document.querySelectorAll('#keyhelp [data-help].settings-tab')]);
  const show = (/** @type {string} */ which) => {
    const strip = /** @type {HTMLElement} */ ($('keyhelp').querySelector('.settings-tabs'));
    const was = markAt(strip, '.settings-tab[aria-selected="true"]');
    for (const t of tabs) {
      const on = t.dataset.help === which;
      t.setAttribute('aria-selected', String(on));
      t.setAttribute('tabindex', on ? '0' : '-1');
      if (on) slideMark(strip, was, t);
    }
    for (const sec of /** @type {HTMLElement[]} */ ([...document.querySelectorAll('#keyhelp .help-sec')])) {
      sec.hidden = sec.dataset.help !== which;
    }
    /** @type {HTMLElement} */ ($('keyhelp').querySelector('.settings-card')).scrollTop = 0;
  };
  for (const [i, t] of tabs.entries()) {
    t.onclick = () => show(t.dataset.help ?? 'keys');
    t.onkeydown = (e) => {
      const step = e.key === 'ArrowDown' || e.key === 'ArrowRight' ? 1 : e.key === 'ArrowUp' || e.key === 'ArrowLeft' ? -1 : 0;
      if (!step) return;
      e.preventDefault();
      const next = tabs[(i + step + tabs.length) % tabs.length];
      if (!next) return;
      next.focus();
      show(next.dataset.help ?? 'keys');
    };
  }
}
/* A check now, rather than at the next hourly one. A newer release raises the
   usual bar with its Upgrade button, so the button here only has to say what it
   found — including that it could not tell, which is not "up to date". */
$('checkupdate').onclick = async () => {
  const btn = /** @type {HTMLButtonElement} */ ($('checkupdate'));
  const say = $('checkupdatesay');
  btn.disabled = true;
  say.textContent = 'checking…';
  try {
    const r = await call('/api/update/check');
    // An answer with no version is not "up to date" — it is not an answer.
    if (typeof r.latest !== 'string') throw new Error('the update check gave no answer');
    /* **Said the way the bar will say it.** This promised that the bar could
       install it on every build, and the bar has an Upgrade button only when the
       daemon has an installer to run: a checkout, an AppImage or a `.dmg` gets a
       link and nothing to press. `offer` is the same answer the bar reads. */
    const offer = r.offer || {};
    say.textContent = !r.newer ? `up to date (${r.current})`
      : offer.kind === 'button' ? `${r.latest} is out, the bar at the top can install it`
        : offer.kind === 'advice' ? `${r.latest} is out: run \`${offer.command}\` to install it`
          : `${r.latest} is out, but this install cannot upgrade itself: the bar at the top links to the release`;
    /* You asked, so a bar you waved away earlier comes back. ✕ hides one version
       until the next launch, and a check was the only way back to it and did not
       undo that. */
    if (r.newer) {
      updateDismissed = null;
      renderUpdate();
    }
  } catch (e) {
    say.textContent = reason(e);
  } finally {
    btn.disabled = false;
  }
};
// The visible way in, beside the gear. Its tooltip names the chord — the whole
// point is that finding the button once is how you stop needing it.
$('keysbtn').title = `Help · ${MOD_LABEL} Shift ?`;
$('addshell').title = `New shell in this workspace · ${MOD_LABEL} \` or ${MOD_LABEL} Shift T`;
$('keysbtn').onclick = (ev) => {
  ev.stopPropagation();
  toggleLegend();
};
keyActivate($('keysbtn'));

/* The legend is written once in `index.html` with `MOD` standing in for whichever
 * key this platform uses, resolved here — a hand-written second copy of the map
 * is the one thing that can silently drift from the bindings, and two of them
 * would be worse. A row whose macOS spelling differs in shape rather than just in
 * modifier carries `data-mac` and is replaced wholesale (terminal copy/paste
 * needs no Shift on a Mac, because ⌘ never reaches the pty).
 *
 * Ctrl+Tab is left alone on purpose: it is Ctrl on both platforms, since ⌘Tab is
 * the macOS application switcher and never arrives. */
/* Document-wide, not just the legend: two controls outside it show a chord on
   their face — the drawer's `+ Shell` and the diff editor's Save — and both used
   to carry a hardcoded glyph, which is the wrong key on one of the two platforms.
   Anything marked `data-mod` is resolved here, wherever it lives — the empty-pane
   hint and a legend *description* included: one description names a second
   spelling ("also MOD `"), and resolving the `dt`s alone left the placeholder on
   screen. Found by looking at the rendered legend; the test that checked the
   chords read `dt` text and passed happily. */
/* Text nodes, not `innerHTML`, so the SPA keeps zero HTML sinks — see the
   `no-restricted-syntax` rule in `tools/eslint.config.mjs`. It is also the more
   honest edit: two of these carry `<kbd>` children, and a read-replace-write of
   `innerHTML` rebuilt that markup to change a word inside it. `data-mac` needs
   no markup either — the parser decodes an attribute's entities, so
   `getAttribute` already hands back `⌘` and the non-breaking spaces. */
for (const dt of document.querySelectorAll('[data-mod]')) {
  const mac = dt.getAttribute('data-mac');
  if (IS_MAC && mac) { dt.textContent = mac; continue; }
  const walk = document.createTreeWalker(dt, NodeFilter.SHOW_TEXT);
  for (let n = walk.nextNode(); n; n = walk.nextNode()) {
    if (n.nodeValue) n.nodeValue = n.nodeValue.replace(/MOD/g, MOD_LABEL);
  }
  // A tooltip names a chord too, and an attribute is not a text node.
  const title = dt.getAttribute('title');
  if (title) dt.setAttribute('title', title.replace(/MOD/g, MOD_LABEL));
}
/* **The legend's chords as key chips**, after the substitution above so the
   chips carry the platform's modifier. A `/` between two keys is "or" and stays
   a word, as does a lower-case word such as `scroll`; a `/` at the end is the
   key itself (`MOD /`). Dots in the colour legend are left alone. */
for (const dt of document.querySelectorAll('.keys dt')) {
  if (dt.children.length) continue;
  const parts = (dt.textContent ?? '').split(/[\s\u00a0]+/).filter(Boolean);
  const box = el('span', 'kchips');
  parts.forEach((k, i) => {
    const word = (k === '/' && i < parts.length - 1) || /^[a-z]{2,}$/.test(k);
    box.appendChild(word ? el('span', 'kword', k === '/' ? 'or' : k) : el('kbd', 'kchip', k));
  });
  dt.replaceChildren(box);
}
tipOn($('gearbtn'), 'Settings');
tipOn($('autobtn'), 'Automations');
tipOn($('keysbtn'), 'Help', 'MOD Shift ?');
tipOn($('killbtn'), 'End this session');
// A chord only a Mac has, which is the menu bar's ⌘W; see `orchClose`.
for (const row of document.querySelectorAll('[data-maconly]')) /** @type {HTMLElement} */ (row).hidden = !IS_MAC;
$('dcollapse').onclick = () => setDrawerCollapsed(!drawerCollapsed);
/* The bar itself is the second way in, on a double-click: the same gesture the
   splitter above it already takes, and the header is mostly empty space that
   looked inert. Single-click is not offered here — the bar carries the tabs, the
   `+ Shell` button and the path, and a stray click while aiming at one of
   them must not fold the pane. `closest` keeps it to the background: a
   double-click that lands on a control is that control's. */
document.querySelector('.drawer-head')?.addEventListener('dblclick', (ev) => {
  const t = /** @type {HTMLElement} */ (ev.target);
  if (t.closest('button, .dtab, input')) return;
  setDrawerCollapsed(!drawerCollapsed);
});
$('killbtn').onclick = () => {
  const s = currentSession();
  if (s) Rail.closeSession(s.id);
};
// The worktree and branch names are what you paste into a shell or a PR, so a
// click copies them.
for (const id of ['ctxws', 'ctxbranch']) {
  $(id).onclick = () => {
    const text = $(id).textContent;
    if (text) void copyText(text).then((ok) => { if (ok) toast(`copied ${text}`); });
  };
}

// ---------------------------------------------------------------------------
// Keyboard (§9)
// ---------------------------------------------------------------------------
//
// Two layers, and which modifier a key wears says which one it is. A new binding
// belongs to one of them; there is no third to invent.
//
//   • bare keys  — the overlay that is open, and only while it is open (review
//     cards, diff files). Nothing bare is global, because bare keys reach the
//     terminal.
//   • the app modifier — **⌘ on macOS, Ctrl elsewhere** (`core.appMod`): new
//     worktree / session / shell (n, Shift+n, Shift+t), switch session (Tab /
//     Shift+Tab), jump to what needs you (Space), the diff (Shift+d), zoom
//     (= − 0), save (s), find in the file on screen (f). The platform comes from
//     the daemon, which knows it at compile time, not from a sniffed user agent.
//   • Escape is not a layer, it is one rule: dismiss the topmost thing —
//     legend, then menu, then settings, then the open overlay.
//
// There is deliberately **no Alt layer**. It held the vim-style motion (Alt+j/k
// sessions, Alt+m main, Alt+d diff) and was removed: every action it carried had
// a Ctrl spelling doing the same job, so it was a second vocabulary for one set
// of verbs. Do not reintroduce it to dodge a collision — pick Ctrl+Shift instead.
//
// Two properties of the Ctrl layer worth knowing before extending it:
//
//   * **This tension is Linux-only.** On macOS ⌘ never reaches the pty, so the
//     app layer there costs the terminal nothing and Ctrl stays entirely the
//     terminal's. Everything below is about the Ctrl spelling.
//   * Plain Ctrl+<letter> shadows the pty, so **default to `Ctrl+Shift+…`** — the
//     zone terminals leave alone, which is why copy/paste already live there. Take
//     a plain letter only when the idiom is worth the key it costs, and say what
//     the cost was: `Ctrl+n` is worth it (universal "new", costs readline's
//     next-history), `Ctrl+d` is not (the diff is `Ctrl+Shift+d`, because `Ctrl+d`
//     is EOF and still has to exit a shell). `Ctrl+n` and `Ctrl+Space` (NUL,
//     emacs set-mark) are the two that currently take something.
//   * **A binding guarded by an open overlay takes nothing**, because the overlay
//     is drawn over the terminal the key would otherwise reach. That is what buys
//     `Ctrl+f` its plain letter: it is live only while the file pane is up, and a
//     pty nobody can see is a pty nobody is typing into. `Ctrl+d` closes the
//     Review tab on the same grounds, and is Ctrl on macOS too.
//   * `Ctrl+n`, `Ctrl+Shift+n` and `Ctrl+Tab` are browser-reserved (new window,
//     incognito, tab switch) and never arrive in a plain tab; they work in the
//     desktop webview, which is the primary target. The legend says so rather than
//     leaving it to be discovered.
//
// `Ctrl+Shift+?` opens the legend, the one source of truth a user can see. Keep
// it in step with these bindings — a scheme nobody can read is not predictable
// however consistent it is.

/**
 * Move the selection `step` sessions along, wrapping.
 *
 * Live sessions only, in the order the rail draws them (`byNewest`). Iterating
 * `snap.sessions` raw stepped onto archived sessions with no transcript, which
 * have no row anywhere: the centre pane went blank with nothing selected in the
 * rail, and the only way out was pressing the key again.
 *
 * `inRail` fixed that and went one row too far. It also matches archived
 * conversations, which do have a row — folded inside the archive toggle, so
 * normally not on screen — and tabbing into one drops you in a conversation that
 * is over, mid-cycle through the ones that are not. Switching is for the sessions
 * you are working in; the archive is a place you go on purpose.
 *
 * Every live session has a row, so the original bug cannot come back through here.
 */
function switchSession(/** @type {number} */ step) {
  /* Across every checkout, in rail order: the chord steps through what the rail
     shows, and the rail shows all of them. Stepping only within the checkout you
     are in would make the last row of one block the first row of the same block
     again, with three other blocks visible underneath. */
  const ordered = everySession()
    .filter((r) => !isArchived(r.session))
    .map((r) => r.session)
    .sort(byNewest);
  if (!ordered.length) return;
  const idx = ordered.findIndex((s) => s.id === selected);
  // Nothing selected yet (or the selection is off-rail): step in from the end so
  // `next` lands on the first row rather than the second.
  const from = idx === -1 ? (step > 0 ? -1 : 0) : idx;
  setSelected(ordered[(from + step + ordered.length) % ordered.length].id);
}

/** Move the selection into the previous or next checkout.
 *
 *  **Carrying a selection, never leaving one behind.** The checkout is derived
 *  from what is selected, so "go to that checkout" has to mean "select something
 *  in it" — the newest live session, or the newest conversation if none is
 *  running. A checkout with neither is still worth landing in: the selection
 *  clears and the rail's own `+` is what you came for.
 *
 *  @param {number} step
 */
function stepCheckout(step) {
  if (CHECKOUTS.length < 2) return;
  const here = CHECKOUTS.findIndex((c) => c.path === activeCheckout().path);
  const next = CHECKOUTS[(here + step + CHECKOUTS.length) % CHECKOUTS.length];
  // Say where you landed when there is nothing to land on: the rail's highlight
  // is otherwise the only sign that the chord did anything.
  if (!enterCheckout(next)) toast(`${next.name} has no sessions`);
}

/* **A key the app claims must not also reach the pty.**
 *
 * This runs in the capture phase, so it sees a keystroke before the terminal
 * does — but `preventDefault` alone does not stop the event travelling on, and
 * xterm's keydown path never asks whether it was defaulted (one `defaultPrevented`
 * in the whole vendored build, in `keyup` bookkeeping). So the key was handled
 * *and* written to the pty: measured, closing the legend with `Esc` while an agent
 * pane had focus sent `1b` on that session's socket, which is an interrupt to
 * Claude Code — and two of them in a row is its rewind picker.
 *
 * One rule in one place, rather than a second call on every branch: whatever the
 * map claimed, the terminal does not see. `defaultPrevented` is exactly the
 * question "did we take it", because every branch that acts calls
 * `preventDefault`. */
window.addEventListener('keydown', (e) => {
  keymap(e);
  if (e.defaultPrevented) e.stopPropagation();
  else if (e.key.length === 1) typedAt = e.timeStamp;
}, true);

/* **The mouse's back and forward buttons walk the sessions you were on.** Button
 * 3 is back and 4 is forward, and `mousedown` is where they arrive. Bubbling, so
 * the find overlay's own back, a step through its jumps, answers first and its
 * `preventDefault` keeps this from stepping too. Ours to prevent here as well,
 * since the webview's own history in a one-page app is a navigation to nothing.
 * A dialog holds the keyboard and the decision, so the session stays put under it. */
window.addEventListener('mousedown', (e) => {
  if ((e.button !== 3 && e.button !== 4) || e.defaultPrevented || dialogOpen()) return;
  e.preventDefault();
  walkSessions(e.button === 3 ? -1 : 1);
});

/* **Shift-Shift opens the file search, and the guard is the whole of it.**
 *
 * A double tap of Shift is JetBrains' "search everywhere", and it is the one
 * gesture that costs no chord: Shift alone is neither a binding nor a character,
 * so no rule in the map above bends to make room for it. A bare Shift is never
 * written to a pty either, so nothing is taken from an agent and nothing needs
 * preventing — this listener only watches.
 *
 * The failure it exists to refuse is typing two capitals. `Shift A Shift B` is
 * two Shift keydowns with a release between them, which is exactly the shape of a
 * deliberate double tap — so an interval on its own fires while somebody is
 * typing prose. `dirty` is the fix: any other key pressed while Shift is held
 * disqualifies that tap, so a Shift used *as a modifier* can never arm the next
 * one. What survives is a Shift pressed and released with nothing between, twice
 * — which is a thing people do on purpose and almost never by accident.
 *
 * Both halves are asserted in `mise run page-check`, and the refusal is the half
 * that gives the assertion power. */

/** How long a clean tap stays armed for the next one.
 *
 *  **170ms, down from 220 and 300 before that, because the overlay was opening on
 *  people who had not asked for it**, and at 220 it still did. `dirty` refuses a
 *  Shift used as a modifier and cannot refuse two bare ones, so the window is the
 *  only thing left guarding the taps nobody meant — and 300ms is long enough to
 *  catch two unrelated Shifts a third of a second apart. A deliberate double tap is quicker than that: this is the same
 *  range a double click lives in, and a gesture people borrowed from JetBrains is
 *  one they already perform at double-click speed. */
const TAP = 170;
/** How long one press may be held and still be a tap. Longer is a Shift held for
 *  a reason, a scroll or a click, that happened to touch nothing else. */
const HOLD = 300;
let armedAt = 0;      // when a clean tap ended, 0 if there is none
let holding = false;  // a Shift is down, and started clean
let dirty = false;    // something else was pressed while it was down
let downAt = 0;       // when this press started
let second = false;   // this press began inside the window after a clean tap
/* **It opens on the second release, not the second press.** On the press it is not
   known yet what that Shift is for: a clean tap and then `Shift B` inside the
   window opened the search before the B arrived, and a clean tap is what fast
   typing leaves when Shift lifts a hair before the letter. So both taps have to
   come out clean, the second as much as the first. */
window.addEventListener('keydown', (e) => {
  if (e.key !== 'Shift') { dirty = true; armedAt = 0; return; }
  if (e.repeat) return;
  // A Shift with another modifier held is part of a chord, not a tap.
  if (e.ctrlKey || e.altKey || e.metaKey) { armedAt = 0; holding = false; return; }
  downAt = Date.now();
  second = !!armedAt && downAt - armedAt <= TAP;
  armedAt = 0;
  holding = true;
  dirty = false;
}, true);
window.addEventListener('keyup', (e) => {
  if (e.key !== 'Shift') return;
  const clean = holding && !dirty && Date.now() - downAt <= HOLD;
  holding = false;
  if (clean && second) {
    second = false;
    void Find.open('names');
    return;
  }
  armedAt = clean ? Date.now() : 0;
}, true);
/* **The mouse is "something else" too.** Shift with the wheel scrolls the
   terminal's own scrollback, and Shift-click names a worktree: neither presses a
   key, so two of them in a row read as two clean taps. A press or a wheel while
   Shift is down spoils that tap, and one between the taps spoils the pair. */
for (const ev of /** @type {const} */ (['pointerdown', 'wheel'])) {
  window.addEventListener(ev, () => {
    if (holding) dirty = true;
    armedAt = 0;
  }, { capture: true, passive: true });
}

/** Whether a key was pressed in the session's terminal while it sits under a
 *  diff or a file (#52). The overlays used to cover the pty, so their keys could
 *  claim chords the terminal needs; with the split up they must not.
 *
 *  **Open, not only there.** Collapsed, the terminal is hidden but keeps the focus
 *  for a frame or two, and an Escape in that time interrupted the agent and left
 *  the file open. */
const inSplit = (/** @type {KeyboardEvent} */ e) => document.body.classList.contains('agentsplit-open')
  && !!/** @type {HTMLElement} */ (e.target).closest?.('#termwrap');

/** When a character last went somewhere other than to a binding. */
let typedAt = -Infinity;
/** A question can open in the middle of a sentence, and a digit in that sentence is not
 *  an answer to it. */
const MID_SENTENCE = 1000;

/** Press the ask box's answer with this number. Answers whether there was one. */
function digitAnswers(/** @type {KeyboardEvent} */ e) {
  if (e.repeat || e.ctrlKey || e.altKey || e.metaKey || !askShowing()) return false;
  if (Diff.state.open || FileView.isOpen() || Find.isOpen() || Settings.isOpen() || Automations.isOpen()
      || Open.isOpen() || !$('keyhelp').hidden || menuOpen()) return false;
  // A shell in the drawer is a terminal of its own, and takes its own digits.
  const at = /** @type {HTMLElement} */ (e.target);
  if (typingElsewhere() || (at.closest?.('.xterm') && !at.closest('#termwrap'))) return false;
  if (e.timeStamp - typedAt < MID_SENTENCE) return false;
  const opt = /** @type {HTMLButtonElement | undefined} */ ($('oq').querySelectorAll('.oqopt')[Number(e.key) - 1]);
  opt?.click();
  return !!opt;
}

function keymap(/** @type {KeyboardEvent} */ e) {
  /* **A note's box and the notes list answer their own Escape and Enter** (#52):
     Escape closes the box or the list, not the diff or the file under it, and
     Enter keeps the note. MOD Enter still falls through to the form binding
     below. Escape is asked of the notes whatever has the focus, so an Escape that
     missed the list does not close the diff the list was opened over. */
  if (e.key === 'Escape' && Notes.dismiss()) {
    e.preventDefault();
    return;
  }
  if (e.key === 'Enter' && !appMod(e)
      && /** @type {HTMLElement} */ (e.target).closest?.('.notebox, .notelist')) return;
  /* **A bare `Backspace` outside a text field is a navigation key, and this app
     has nowhere to navigate to.** Clicking a titlebar puts focus on something
     that is not editable, and one press then took the window back to the splash
     — `starting daemon…`, no forward item, and a reload that reloads the splash.
     The daemon was up and serving the whole time, which is why it was reported as
     a crash (#14).

     The other half of that fix is in `boot_daemon`: the board replaces the splash
     rather than being pushed on top of it, so there is no entry to reach. This
     half removes the *trigger* rather than the destination, and it is the half
     that can be proven before it ships — the entry is WKWebView's, and WebKitGTK
     keeps none either way.

     First in the chain, and unconditional, because it is a refusal rather than a
     binding: no overlay wants this key, and the guard below is what keeps it away
     from everything that does. `closest` rather than `typingElsewhere`, because
     xterm's helper textarea has to keep it — a terminal without `Backspace` is
     the obvious way to make this cure worse than the disease. */
  if (e.key === 'Backspace'
      && !/** @type {HTMLElement} */ (e.target).closest?.('textarea, input, [contenteditable="true"]')) {
    e.preventDefault();
    return;
  }
  /* First of the branches that bind a key, because it is modal and the topmost
     thing on screen: a
     confirm drawn over the review overlay has to be the thing `Esc` answers, or
     the overlay closes underneath the question about it. Cancelling is the safe
     answer, which is what `Esc` means everywhere else here too. */
  if (e.key === 'Escape' && dialogOpen()) {
    e.preventDefault();
    dismissDialog();
    return;
  }
  /* Modal means modal: below this line the map is about the app's own panes, and
     a bare Enter aimed at a confirm would otherwise also accept the review card
     behind it. The dialog draws its own Enter (`dlgOpen` in core.js), and Escape
     is the branch above. */
  if (dialogOpen()) return;
  /* **The search palette is the topmost thing while it is open**, over every
     overlay and card, so Escape is its. Its own field handles the rest. */
  // A menu floats over everything, the palette included, so Escape is its first.
  if (e.key === 'Escape' && menuOpen()) {
    e.preventDefault();
    closeMenu();
    return;
  }
  if (Rail.paletteOpen()) {
    if (e.key === 'Escape') {
      e.preventDefault();
      Rail.closePalette();
    }
    return;
  }
  /* MOD K opens it on the checkout you are in, with or without Shift. Plain
     Ctrl+K on Linux takes kill-to-end-of-line from the agent's input, and the
     Shift spelling is still there for whoever wants that back. */
  if (appMod(e) && !e.altKey && e.code === 'KeyK') {
    e.preventDefault();
    Rail.openSearch();
    return;
  }
  if (e.key === 'Escape' && !$('keyhelp').hidden) {
    e.preventDefault();
    closeLegend();
    return;
  }
  if (e.key === 'Escape' && Settings.isOpen()) {
    e.preventDefault();
    Settings.close();
    return;
  }
  if (e.key === 'Escape' && Automations.isOpen() && !Diff.state.open && !FileView.isOpen() && !Find.isOpen()) {
    e.preventDefault();
    Automations.escape();
    return;
  }
  // Last of the overlays, and it refuses to close when there is nothing behind
  // it — see `Open.close`.
  if (e.key === 'Escape' && Open.isOpen() && Open.close()) {
    e.preventDefault();
    return;
  }
  /* **Go to line: `g` in a viewer, the app modifier and G in a buffer.** A bare
     key belongs to the open overlay, but a bare `g` in a textarea is a letter, so
     the editor takes the chord the save beside it already uses. The pane on top
     answers: the file pane over the finder over the diff, as they stack. */
  {
    const typing = !!/** @type {HTMLElement} */ (e.target).closest?.('textarea, input, [contenteditable="true"]');
    const bare = e.key === 'g' && !e.ctrlKey && !e.altKey && !e.metaKey && !typing;
    const chord = (e.key === 'g' || e.key === 'G') && appMod(e) && !e.shiftKey && !e.altKey
      && Editor.isOpen() && typing;
    if ((bare || chord) && (Editor.isOpen() || FileView.isOpen() || Find.isOpen() || Diff.state.open)) {
      e.preventDefault();
      void goToLine();
      return;
    }
    // `b` for blame, in the two panes that draw a file's lines.
    if (e.key === 'b' && !e.ctrlKey && !e.altKey && !e.metaKey && !typing
        && !Editor.isOpen() && (FileView.isOpen() || Find.isOpen())) {
      e.preventDefault();
      toggleBlame();
      return;
    }
  }
  /* **Find in the file on screen: the app modifier and F.** The workspace-wide
     search is MOD Shift F, so the Shift widens the question from this file to
     every file — one key, two sizes of the same verb.

     Plain MOD+F rather than the Ctrl+Shift the contract defaults to, and it
     costs the terminal nothing: the binding is live only while the file overlay
     is up, and that overlay covers the pty it would otherwise shadow. */
  if (appMod(e) && (e.key === 'f' || e.key === 'F') && !e.shiftKey && !e.altKey && FileView.isOpen()
      && !inSplit(e)) {
    e.preventDefault();
    FileView.seek();
    return;
  }
  /* **The session under a diff or a file (#52): MOD ;, from anywhere in it.** Not
     a letter, because every Ctrl+letter is a key in the agent's input on Linux
     (Ctrl+J is its newline), and Ctrl+; sends the terminal nothing at all. Claimed
     in the terminal too, so the key that opened the split also collapses it. By
     `code`, like MOD ., so it is the same key on a layout where `;` needs Shift. */
  if (appMod(e) && !e.shiftKey && !e.altKey && e.code === 'Semicolon' && (FileView.isOpen() || Diff.state.open)) {
    e.preventDefault();
    Split.toggle();
    return;
  }
  /* MOD L puts a note on the selected lines (#52), in the file or the diff. Not
     from a text field: in the terminal, Ctrl+L is the agent's to redraw with. */
  if (appMod(e) && !e.shiftKey && !e.altKey && (e.key === 'l' || e.key === 'L') && (FileView.isOpen() || Diff.state.open)
      && !/** @type {HTMLElement} */ (e.target).closest?.('textarea, input, [contenteditable="true"]')) {
    e.preventDefault();
    if (FileView.isOpen()) FileView.noteSelection();
    else Diff.noteSelection();
    return;
  }
  /* One save chord for both overlays. It used to name the diff's editor, which
     was the only one; the buffer is `editor.js` now and either viewer can hold
     it, so the question is whether *anything* is open to write. */
  if ((e.metaKey || e.ctrlKey) && e.key === 's' && Editor.isOpen()) {
    e.preventDefault();
    void Editor.save();
    return;
  }
  /* MOD+Enter submits the form focus is in, the one way to from a textarea, where
     Enter is a newline. A form opts in: `data-form` on its root, `data-submit` on
     the button. Marked rather than found by walking up from the focus, because a
     walk from a terminal reaches the ask box's send button and answers for you. */
  if (e.key === 'Enter' && appMod(e) && !e.shiftKey) {
    const form = /** @type {HTMLElement} */ (e.target).closest?.('[data-form]');
    const go = /** @type {HTMLButtonElement | null | undefined} */ (form?.querySelector('[data-submit]'));
    if (go) {
      e.preventDefault();
      if (!go.disabled) go.click();
      return;
    }
  }
  /* A digit gives that answer in the ask box, from the agent's own terminal too: the
     box covers it, and the agent is stopped until you answer. Above the tabs, as the
     box is drawn. */
  if (/^[1-9]$/.test(e.key) && digitAnswers(e)) {
    e.preventDefault();
    return;
  }
  // The waiting prompts hang over the tabs, so they go first.
  if (e.key === 'Escape' && closeQueued) {
    e.preventDefault();
    closeQueued();
    return;
  }
  /* The Refine tab, over the terminal: its bare keys while it is up, and Esc back
     to the agent. Below the overlays, which cover it, and above the ask box's
     fold, so the pane you are reading is what Esc answers. */
  if (Refine.isOpen() && !Diff.state.open && !FileView.isOpen() && !Find.isOpen() && Refine.key(e)) {
    e.preventDefault();
    return;
  }
  if (Review.isOpen() && !Diff.state.open && !FileView.isOpen() && !Find.isOpen() && Review.key(e)) {
    e.preventDefault();
    return;
  }
  if (PrTab.isOpen() && !Diff.state.open && !FileView.isOpen() && !Find.isOpen() && PrTab.key(e)) {
    e.preventDefault();
    return;
  }
  /* Below the overlays and above the terminal, which is where the box itself
     sits. It folds rather than closes: `Esc` dismisses the topmost thing, and the
     topmost thing here is a panel over the pty, not the question in it. */
  if (e.key === 'Escape' && askShowing() && !Diff.state.open) {
    e.preventDefault();
    // Blur first, because folding out of a half-written free-text answer would
    // discard it.
    const writing = /** @type {HTMLElement} */ (e.target).closest?.('.oq textarea');
    if (writing) /** @type {HTMLElement} */ (e.target).blur();
    else foldOpenAsk();
    return;
  }
  /* The find overlay: bare keys are its while it is up, which is the contract's
     first line. `j`/`k` only once focus has left the query box — it is a text
     field, so the letters belong to what you are typing until Tab moves off it. */
  // In the split's terminal, Escape is the agent's: an interrupt, not a close.
  if (FileView.isOpen() && e.key === 'Escape' && !inSplit(e)) {
    e.preventDefault();
    // The find bar is the topmost thing in this overlay when it is up, so it is
    // what Escape dismisses — the same rule the legend and the menu follow above.
    if (FileView.closeSeek()) return;
    // One step back through the links a page led to, and out once there are none.
    void FileView.back();
    return;
  }
  if (Find.isOpen()) {
    if (e.key === 'Escape') { e.preventDefault(); void Find.close(); return; }
    const typingInFind = !!/** @type {HTMLElement} */ (e.target).closest?.('input, textarea');
    /* **Enter opens what the index is on, in the file pane.** A bare key belongs
       to the open overlay, and this one belongs here rather than to the query box:
       the search already runs as you type, so Enter had nothing else to mean.
       **Except in a buffer, and that is not caution.** This listener is on
       `window` in the capture phase and stops propagation once it has taken a
       key, so without the guard `Enter` never reaches an editor's textarea — you
       could not type a line break in either the finder's buffer or the file
       pane's, since `Find.isOpen()` is still true there. The `j`/`k` alias below
       has carried `typingInFind` from the start, so the file already held its own
       answer. */
    if (!typingInFind && e.key === 'Enter' && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey) {
      e.preventDefault();
      Find.openCurrent();
      return;
    }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp'
        || (!typingInFind && !e.ctrlKey && !e.altKey && !e.metaKey && (e.key === 'j' || e.key === 'k'))) {
      e.preventDefault();
      Find.step(e.key === 'ArrowDown' || e.key === 'j' ? 1 : -1);
      return;
    }
  }
  if (Diff.state.open) {
    // In the split's terminal, Escape is the agent's: an interrupt, not a close.
    if (e.key === 'Escape' && !inSplit(e)) { e.preventDefault(); void Diff.close(); return; }
    // j/k steps through the changeset, matching the review overlay's motion so
    // "next/previous in a list" is one idiom everywhere. Guarded on not-typing
    // because the diff hosts an editor. The modifier plus ←/→ stays as an alias — it was the
    // only binding before, so muscle memory keeps working; it was itself once
    // F7/⇧F7, one key doing two jobs by modifier.
    const typingInDiff = !!/** @type {HTMLElement} */ (e.target).closest?.('textarea, input, [contenteditable="true"]');
    if (!typingInDiff && !e.ctrlKey && !e.altKey && !e.metaKey && (e.key === 'j' || e.key === 'k')) {
      e.preventDefault();
      void Diff.step(e.key === 'j' ? 1 : -1);
      return;
    }
    /* `!altKey && !metaKey` for the reason the `j`/`k` branch above already has
       them: `ctrlKey` alone matches every chord that merely *contains* Ctrl, and
       one of those is the macOS "move the window to the next display" binding
       (`Ctrl+Option+Cmd+←/→`) — claimed, defaulted and stopped by a diff overlay
       that had no business with it (#20). A binding is the exact set of
       modifiers, never a subset. */
    /* **The app modifier, not Ctrl.** Ctrl+←/→ is how macOS switches Spaces, so
       the OS took it before the page ever saw it and the chord did nothing on a
       Mac. ⌘ there, Ctrl elsewhere, like every other app chord. In the editor ⌘←/→
       is line start and end on a Mac, so it stays the editor's. */
    if (appMod(e) && !(IS_MAC && typingInDiff)
        && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      e.preventDefault();
      void Diff.step(e.key === 'ArrowLeft' ? -1 : 1);
      return;
    }
  }
  /* Session switching is Ctrl+Tab on **both** platforms, the one place the app
     modifier does not apply. ⌘Tab is the macOS application switcher: the OS takes
     it before any app sees it, so binding it there would be a key that silently
     does nothing. Ctrl+Tab is safe to take on a Mac even though Ctrl is otherwise
     the terminal's, because Tab is `^I` and Ctrl+Tab is not a distinct control
     code — there is nothing to shadow. */
  if (e.key === 'Tab' && e.ctrlKey && !e.altKey && !e.metaKey) {
    e.preventDefault();
    switchSession(e.shiftKey ? -1 : 1);
    return;
  }
  // The app layer (see the header). Some of these knowingly shadow terminal keys
  // on Linux, so the block ends with a bare `return` — any combo it does not
  // claim falls through to the pty *without* preventDefault, which is what keeps
  // Ctrl+C an interrupt, Ctrl+D an EOF and Ctrl+S flow-control.
  if (appMod(e)) {
    const k = e.key.toLowerCase();
    // Ctrl+. first: two keys, and a key that sends no control code, so the pty
    // loses nothing. Ctrl+T and Ctrl+J looked right and are Claude Code's own.
    // By `code`, so it is the same key on a layout where `.` needs Shift.
    // Ctrl+` stays for whoever learned it, and Ctrl+Shift+T is the
    // terminal-emulator "new tab" key, in the Ctrl+Shift zone terminals leave
    // alone. A shell is a process in the drawer, so this is the third rung of the
    // same ladder as Ctrl+N / Ctrl+Shift+N.
    if ((!e.shiftKey && e.code === 'Period') || e.key === '`' || (e.shiftKey && k === 't')) {
      e.preventDefault(); void newShell(); return;
    }
    /* Find in files. Shift rather than plain, by the rule at the top of this
       handler: a plain `Ctrl+F` is readline's forward-char and the pty's to keep.
       The filename half of the same feature is Shift-Shift (see `doubleShift`),
       which spends no chord at all. */
    if (e.shiftKey && k === 'f') {
      e.preventDefault();
      void Find.open('text');
      return;
    }
    // Shift, not plain: Ctrl+D is EOF and still has to exit a shell.
    if (e.shiftKey && k === 'd') {
      e.preventDefault();
      void (Diff.state.open ? Diff.close() : Diff.open());
      return;
    }
    /* Ctrl+N keeps the "new" idiom every other app has trained into your fingers,
       and that is worth its one cost: it is readline's next-history, so a shell
       here walks history back with Ctrl+P but not forward. Weighed and accepted
       (see the TODO entry) rather than overlooked — the sole user does not use it,
       and a rebindable map is the real answer if that ever stops being true. */
    if (k === 'n') {
      e.preventDefault();
      if (e.shiftKey) {
        const main = mainWorkspace();
        if (main) void newSession(main.id);
      } else {
        // The rail's + is the named variant (Shift+click); a hotkey takes the
        // common case and lets Claude Code name it.
        void newWorktree(false);
      }
      return;
    }
    /* Step between checkouts, in rail order. `[` and `]` because they are the
       "previous / next of the same kind" pair every editor uses, and because the
       letters were spent — `Ctrl+Tab` steps sessions and stepping checkouts is the
       coarser move over the same list. Shift, like the rest of this layer.

       It moves the *selection*, because that is what the checkout is derived from:
       there is no "active checkout" to set. Landing on the newest live session in
       that checkout rather than on nothing, so the centre pane never blanks. */
    if (e.shiftKey && (e.key === '[' || e.key === ']' || e.key === '{' || e.key === '}')) {
      e.preventDefault();
      stepCheckout(e.key === '[' || e.key === '{' ? -1 : 1);
      return;
    }
    if (e.code === 'Space') {
      // The first session waiting on you — the one costing you the most, in any
      // checkout. Attention does not stop at the checkout you are looking at, and
      // since the attention bar went this chord is the only thing that crosses
      // them: the rail's amber dots say which rows need you, per checkout.
      e.preventDefault();
      const first = everySession().find((r) => isWaiting(r.session));
      if (first) setSelected(first.session.id);
      else toast('nothing waiting on you');
      return;
    }
    // Tab is deliberately not here: it is caught above, on Ctrl for both
    // platforms, because ⌘Tab belongs to the OS.
    // App zoom. '=' shares its key with '+'; '_' rides '-'; the numpad spells both.
    if (k === '=' || e.key === '+' || e.code === 'NumpadAdd') {
      e.preventDefault(); saveAppZoom(setAppZoom(appZoom + APP_ZOOM.step)); return;
    }
    if (k === '-' || e.code === 'NumpadSubtract') {
      e.preventDefault(); saveAppZoom(setAppZoom(appZoom - APP_ZOOM.step)); return;
    }
    if (e.key === '0' || e.code === 'Numpad0') {
      e.preventDefault(); saveAppZoom(setAppZoom(APP_ZOOM.def)); return;
    }
    /* The legend, on Ctrl+Shift+? rather than a bare `?`. It was bare first, and
       that was a straight violation of the rule at the top of this file: xterm's
       input is a `<textarea>`, so with a terminal focused — the normal state —
       the typing guard swallowed it and the legend was unreachable by keyboard.
       Dropping the guard would have been worse: `?` is a character you type.
       Matched on `code` because the key's name depends on the layout. */
    if (e.shiftKey && (e.code === 'Slash' || e.key === '?')) {
      e.preventDefault();
      toggleLegend();
      return;
    }
    return;
  }
}

/* A terminal sizes itself to its host, and the host changes size for more reasons
 * than any one event covers: a window resize, a column drag, a font-size step, or
 * a compositor handing the window back at a different size than it took it —
 * which is the one that left the centre pane short of full height until you
 * switched sessions. So watch the box rather than enumerate the causes.
 *
 * Coalesced to one refit per frame, and a refit that changes nothing sends
 * nothing. */
/** @type {ReturnType<typeof setTimeout> | null} */
let refitTimer = null;
function queueRefit() {
  // Settled, not per-frame: a drag or a compositor animation fires this dozens of
  // times, and fitting mid-flight is how a terminal ends up sized to a box that
  // is still moving.
  if (refitTimer) clearTimeout(refitTimer);
  refitTimer = setTimeout(() => {
    refitTimer = null;
    Term.refit();
  }, 120);
}

/* **Coming back to the window takes the geometry back.** A pty has one size and
   any number of clients; the last to speak wins and nobody tells the rest, so a
   second client — `mise run shot` is the one that does this in practice — can
   leave the agent pane painting at a fraction of its box, with nothing here aware
   of it. Nothing drifted means nothing sent: the fit is unchanged and the daemon
   drops a same-size resize. See `resize` in term.js. */
window.addEventListener('focus', () => Term.refit(true));

const hostObserver = new ResizeObserver(queueRefit);
for (const id of ['termwrap', 'drawerbody']) {
  const host = $(id);
  if (host) hostObserver.observe(host);
}
// Belt and braces for the focus case: if the window comes back with the same box
// but a parked renderer, nothing above fires and this costs nothing.
window.addEventListener('focus', queueRefit);
document.addEventListener('visibilitychange', queueRefit);

/* Both bottom panes are lists of links you follow out of the app, and what you
 * do out there (approve, comment, merge) is the very thing they list. Coming
 * back to a queue that still holds the review you just finished is the pane
 * lying until the next poll, so returning to the window pulses both pollers.
 *
 * Throttled, because alt-tabbing is not a reason to spend the GitHub budget, and
 * silent, because nobody asked for this one: the ↻ buttons stay the loud path. */
const RETURN_REFRESH_MS = 30_000;
let lastReturnRefresh = 0;
function refreshOnReturn() {
  if (document.hidden) return;
  if (Date.now() - lastReturnRefresh < RETURN_REFRESH_MS) return;
  lastReturnRefresh = Date.now();
  call('/api/prs/refresh').catch(() => {});
  call('/api/reviews/refresh').catch(() => {});
}
window.addEventListener('focus', refreshOnReturn);
document.addEventListener('visibilitychange', refreshOnReturn);

// ---------------------------------------------------------------------------
// Landing — the board's half of the splash hand-off
// ---------------------------------------------------------------------------

/* The splash is a `data:` page and the board is this one, so nothing animates across
   the navigation between them. The host marks the board's URL with `#splash` when it
   hands off, and the script in index.html's `<head>` turns that into `from-splash`
   on the root before the first paint, which shows `#landing` — a copy of the splash's
   last frame. This plays the rest: the name and status fade, the mark flies into
   `#brand`, and the overlay fades to the board.

   **It waits for the first snapshot**, so the board it uncovers is drawn rather than
   "connecting". The deadline is for the first-run screen, which has no checkout and
   so never receives one. */
const LANDING_DEADLINE_MS = 1500;
let landed = !document.documentElement.classList.contains('from-splash');
if (!landed) setTimeout(land, LANDING_DEADLINE_MS);

/** Fly the splash's mark into the titlebar and fade to the board. Once, and a no-op
 *  when this page was not opened from the splash. */
function land() {
  if (landed) return;
  landed = true;
  const overlay = $('landing');
  const from = overlay.querySelector('.landmark');
  const to = document.querySelector('#brand svg');
  if (!(from instanceof SVGElement) || !(to instanceof SVGElement)) {
    overlay.remove();
    document.documentElement.classList.remove('from-splash');
    return;
  }
  const a = from.getBoundingClientRect();
  const b = to.getBoundingClientRect();
  // The titlebar's own mark stays hidden until this one arrives on top of it, or the
  // two would be on screen at once for the whole flight.
  to.style.visibility = 'hidden';
  const finish = () => {
    to.style.visibility = '';
    overlay.remove();
    document.documentElement.classList.remove('from-splash');
  };
  const out = 'cubic-bezier(.16,1,.3,1)';
  for (const node of overlay.querySelectorAll('.wordmark, .landstatus')) {
    node.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 160, fill: 'forwards' });
  }
  overlay.animate([{ backgroundColor: '#101010' }, { backgroundColor: 'transparent' }],
    { duration: 260, delay: 120, fill: 'forwards' });
  from.style.transformOrigin = '0 0';
  const flight = from.animate([
    { transform: 'none' },
    { transform: `translate(${b.left - a.left}px, ${b.top - a.top}px) scale(${b.width / a.width})` },
  ], { duration: 480, easing: out, fill: 'forwards' });
  void flight.finished.then(finish, finish);
}

/* ---------------------------------------------------------------------------
   The mark, played by a click
   ---------------------------------------------------------------------------
   The ink prompt folds into the amber one, the amber one runs through the name and
   each letter goes the moment its tip reaches it, it comes back in from the left,
   the ink prompt forks out of it again, and the name is typed back in behind the
   cursor. The splash's own vocabulary, so a click replays the launch rather than
   inventing a second language for the mark.

   **The whole svg travels, and that is why it is still one svg.** The landing flies
   `#brand svg` into place, so splitting the mark would hand it half a logo. The
   cursor rides along hidden, since it is out for the whole trip. Web Animations
   rather than classes, because each letter's moment is measured from where it is
   drawn, which no stylesheet knows. */
const brandName = $('brand').querySelector('.brandname');
if (brandName) {
  // One span a letter, so each can go on its own; the word is still the same text.
  brandName.replaceChildren(...[...(brandName.textContent ?? '')].map((ch) => el('i', null, ch)));
}

function sweep() {
  const brand = $('brand');
  const mark = brand.querySelector('svg');
  const ink = brand.querySelector('.mk-ink:not(.mk-cur)');
  const cur = brand.querySelector('.mk-cur');
  const chars = [...brand.querySelectorAll('.brandname i')];
  if (!(mark instanceof SVGElement) || !ink || !cur || !chars.length) return;
  // Again from the start, the way a second press of a button would.
  for (const a of brand.getAnimations({ subtree: true })) a.cancel();
  if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
  const box = mark.getBoundingClientRect();
  // The amber prompt's tip, x 72 of 120 plus half its stroke, is the leading edge.
  const lead = box.left + box.width * (78.5 / 120);
  const out = (chars.at(-1)?.getBoundingClientRect().right ?? lead) - lead + 14;
  const SPEED = 0.42;                    // px per ms: quick, and each letter is seen to go
  const tOut = out / SPEED;
  // The ink prompt's offset onto the amber one, in the svg's own units.
  const ONTO = 'translateX(28px)';
  const spring = 'cubic-bezier(.34,1.56,.64,1)';

  // The fold: the ink prompt slides into the amber one, and one is left.
  const FOLD = 200;
  cur.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 80, fill: 'forwards' });
  ink.animate([{ transform: 'none', opacity: 1 }, { transform: ONTO, opacity: 0 }],
    { duration: FOLD, easing: 'cubic-bezier(.4,0,.6,1)', fill: 'forwards' });

  // The sweep, each letter gone the moment the tip reaches it.
  mark.animate([
    { transform: 'translateX(0)', opacity: 1 },
    { transform: `translateX(${out}px)`, opacity: 1, offset: 0.92 },
    { transform: `translateX(${out + 8}px)`, opacity: 0 },
  ], { duration: tOut, delay: FOLD, easing: 'linear', fill: 'forwards' });
  for (const c of chars) {
    const at = FOLD + Math.max(0, (c.getBoundingClientRect().left - lead) / SPEED);
    c.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 1, delay: at, fill: 'forwards' });
  }

  // Back in from the left as the amber prompt, landing with a small overshoot.
  const back = FOLD + tOut + 120;
  const LAND = 420;
  mark.animate([
    { transform: 'translateX(-34px)', opacity: 0 },
    { transform: 'translateX(-20px)', opacity: 1, offset: 0.3 },
    { transform: 'translateX(0)', opacity: 1 },
  ], { duration: LAND, delay: back, easing: spring, fill: 'forwards' });

  // The fork: the ink prompt springs back out of the amber one.
  const fork = back + LAND;
  const FORK = 440;
  ink.animate([
    { transform: ONTO, opacity: 0 },
    { transform: ONTO, opacity: 1, offset: 0.2 },
    { transform: 'none', opacity: 1 },
  ], { duration: FORK, delay: fork, easing: spring, fill: 'forwards' });

  /* The cursor, then the letters. One 38ms step between the cursor and the first
     letter read as the same moment, so the cursor waits LEAD at the prompt, and the
     letters keep their own beat. */
  const typed = fork + FORK - 80;
  const BEAT = 60;
  const LEAD = 220;
  cur.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 1, delay: typed, fill: 'forwards' });
  chars.forEach((c, n) => {
    c.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 1, delay: typed + LEAD + n * BEAT, fill: 'forwards' });
  });
  cur.animate([{ opacity: 1 }, { opacity: 0 }, { opacity: 1 }],
    { duration: 530, delay: typed + LEAD + chars.length * BEAT, iterations: 2, easing: 'steps(1, end)' });
}

/* The mark and the name play it, not the rest of the segment: `.brand` stretches
   across the strip, and that empty part is the window's to drag. A press that does
   not move never starts a drag, so the two never meet. Never over the landing, which
   is flying this same svg into place. */
$('brand').addEventListener('click', (e) => {
  if (!(/** @type {HTMLElement} */ (e.target).closest?.('svg, .brandname'))) return;
  if (document.documentElement.classList.contains('from-splash')) return;
  sweep();
});

// ---------------------------------------------------------------------------
// Live state
// ---------------------------------------------------------------------------

/* Announce a session crossing into "needs you" — the one signal the whole board
 *  is for, and the only thing nothing else says out loud — to a screen reader and
 *  to a backgrounded window. Polite (waits for a pause) and only on the transition
 *  in, so it never nags; the first snapshot seeds the set without speaking. */
/** @type {Set<string> | null} */
let waitingKnown = null;
function announceWaiting() {
  /* Every checkout, for the reason `everySession` gives — and the transition is
     measured against one set covering all of them, so a checkout being added
     does not make every session in it look newly waiting. */
  const all = everySession().map((r) => r.session);
  const now = new Set(all.filter(isWaiting).map((s) => s.id));
  const known = waitingKnown;
  if (known) {
    const fresh = [...now].filter((id) => !known.has(id));
    if (fresh.length) {
      const names = fresh.map((id) => {
        const s = all.find((x) => x.id === id);
        return s ? Rail.rowName(s, { id: s.workspace }) : id;
      });
      $('live').textContent = names.length === 1
        ? `${names[0]} needs you`
        : `${names.length} sessions need you`;
    }
  }
  waitingKnown = now;
}

/** Open the events socket for one checkout, and keep it open.
 *
 *  **One per checkout, each carrying that daemon's own token.** A checkout is a
 *  daemon, and a daemon only ever describes itself — there is no socket that could
 *  report on all of them, and the page composing N snapshots is what makes one
 *  rail over several checkouts possible.
 *
 *  **A path, not a row, and the distinction is the whole bug.** This used to take
 *  the row and close over it, arguing that a socket re-reading a global would
 *  re-aim itself after a blip and never heal. That is true of *which* checkout —
 *  and this does not read that. It re-reads the current row for the path it was
 *  given, which is the one thing that must not be frozen: a daemon that dies and
 *  starts again keeps its path and gets a new port and a new token, so the frozen
 *  row dialled a dead port every 1.5 seconds for the life of the page. The symptom
 *  was "reconnecting…" that never cleared, on a checkout the rail was drawing as
 *  live, with no session openable in it.
 *
 *  @param {string} path
 */
function connect(path) {
  /* **Looked up now, not captured when the socket was first opened.** A checkout's
     daemon can die and be started again at the same path, and the new process binds
     a fresh port and mints a fresh token — so a retry holding the row it was handed
     reconnects to a port nothing is listening on, for the life of the page. That is
     what "reconnecting…" that never clears was: the bar was telling the truth, and
     the thing behind it was dialling a dead number every 1.5 seconds. */
  const checkout = CHECKOUTS.find((c) => c.path === path);
  // Closed while a retry was pending. Nothing to connect to and nothing to retry.
  if (!checkout) { socketed.delete(path); return; }
  const sock = new WebSocket(
    `${checkout.wsBase}/ws/events?token=${encodeURIComponent(checkout.token)}`
  );
  // Connected (or reconnected): clear this checkout's drop, and the bar with it
  // once every checkout is back.
  sock.onopen = () => { dropped.delete(checkout.path); showConnBar(); };
  sock.onmessage = (ev) => {
    // Through `receive` so the snapshot and the clock it is measured against move
    // together; `snap` is a live binding, so every reader sees this.
    const state = JSON.parse(ev.data);
    receive(checkout, state);
    // The first snapshot has landed, so drop the "connecting" hold and let the
    // real board — empty or not — show. Idempotent after that.
    document.body.classList.add('ready');
    // And the splash's mark, if this page opened from it, can now land on a drawn board.
    land();
    // The board is now drawable, which is the moment the window stops looking
    // broken. Everything after it is the centre pane filling in.
    mark('snapshot');
    reportBoot();
    /* A session whose pty is gone keeps its scrollback until it is dismissed, so
       terminals are only torn down when the session disappears entirely.

       **Against the snapshot that just landed, and only this checkout's
       terminals.** A snapshot describes one daemon, so asking it about another
       checkout's terminal gets the wrong answer in both directions: it would tear
       down a live pane whose checkout simply did not report, and — because
       `proc:main:ng-watch` exists in every checkout — it would *keep* a pane that
       is gone because a different daemon still has one by that name. */
    const liveProcs = new Set(
      state.workspaces.flatMap((/** @type {import('./snapshot').WorkspaceView} */ w) => w.processes.map((/** @type {import('./snapshot').ProcessView} */ p) => `proc:${p.id}`))
    );
    for (const [key, entry] of [...terms]) {
      if (entry.checkout.path !== checkout.path) continue;
      const target = key.slice(key.indexOf('\u0000') + 1);
      if (target.startsWith('session:')) {
        const id = target.slice('session:'.length);
        const s = state.sessions.find((/** @type {import('./snapshot').SessionView} */ x) => x.id === id);
        if (!s) Term.close(checkout, target);
        // Respawned under the same id: the pane that saw the old one end goes back on.
        else if (s.alive) Term.revive(checkout, target);
      } else if (!liveProcs.has(target)) {
        // A shell that closed cleanly is gone from the snapshot; drop its
        // terminal rather than leaving a hidden host behind forever.
        Term.close(checkout, target);
      }
    }
    // The three panes describe one thing: the session you are in. The rail says
    // which, the centre shows its pty, the right pane its changes. So the
    // selection only ever points at something running — a session that finished
    // is not something to land on, and its scrollback is not what the centre is
    // for once it has stopped.
    if (selected) {
      const cur = snap.sessions.find((s) => s.id === selected);
      if (cur && !isArchived(cur)) returning = null;
      // Waiting its turn after a daemon restart reads as archived, and is not an end.
      const waits = !!cur && snap.resuming && returning === selected;
      if (!cur || (isArchived(cur) && !waits)) setSelected(null, true);
    }

    // Switch to a session we asked for as soon as the daemon reports it. `auto`,
    // because this is the app landing you on something it created for you: the
    // review overlay hands work to a session and keeps watching it, so a listener
    // reading this as "you went somewhere else" would close the screen that was
    // put up to report on it.
    if (pendingSelect && snap.sessions.some((s) => s.id === pendingSelect)) {
      const id = pendingSelect;
      setPendingSelect(null);
      setSelected(id, true);
      return;
    }

    if (!selected) {
      /* Default to whatever most needs you, among what is actually running —
         **across every checkout**, not only the first. A rail that lists several
         checkouts and lands you on an empty pane because checkout one happens to
         be idle is the blank pane this stage exists to remove. */
      const running = CHECKOUTS.flatMap((c) =>
        (snapshotOf(c.path)?.sessions ?? [])
          .filter((x) => !isArchived(x) && !isStopped(x))
          .map((x) => ({ checkout: c, session: x })));
      const landing = running.find((r) => isWaiting(r.session)) || running[0];
      if (landing) {
        setSelected(landing.session.id, true);
        Term.show(landing.checkout, `session:${landing.session.id}`, $('termwrap'));
      } else {
        Term.show(null, null, $('termwrap'));
      }
    }
    scheduleRender();
    announceWaiting();
    nudgeWebkitInput();
  };
  sock.onclose = () => {
    // A dropped socket is a condition, not an error: a quiet status that clears
    // itself on reconnect (see onopen), rather than a toast that — now that
    // errors persist — would linger after the daemon came back.
    dropped.add(path);
    showConnBar();
    const cur = currentSession();
    if (cur && !isArchived(cur) && activeCheckout().path === path) returning = cur.id;
    setTimeout(() => connect(path), 1500);
  };
}

/** The session you were in when its checkout's socket dropped, until it is back.
 *
 *  A daemon that died resumes its sessions one at a time, and one it has not reached
 *  is in the snapshot as archived. Without this the page took that for an ending and
 *  moved you to another session. Only for a session that was live at the drop, or one
 *  that really ends while the daemon is `resuming` would hold the pane.
 *
 *  @type {string | null} */
let returning = null;

/** Which checkouts' sockets are down right now.
 *
 *  **A set, not a flag.** With one socket "connected" and "dropped" were the same
 *  question; with one per checkout they are not, and a single flag meant the first
 *  checkout to reconnect cleared a bar that another checkout was still down
 *  behind. The rail's rows for that checkout would then be silently stale with
 *  nothing saying so — which is the one thing the bar exists to prevent.
 *
 *  @type {Set<string>}
 */
const dropped = new Set();

/** Show the dropped-connection bar while any checkout is down. */
function showConnBar() {
  // Only checkouts that are still open: one that was closed while its socket was
  // retrying must not hold the bar up forever.
  for (const path of [...dropped]) {
    if (!CHECKOUTS.some((c) => c.path === path)) dropped.delete(path);
  }
  $('connbar').hidden = dropped.size === 0;
}

/** Which checkouts already have an events socket, by path.
 *
 *  A set rather than a count, because the list changes by add and close and a
 *  second socket on one checkout would double every snapshot. Keyed on the path
 *  alone even though a restart changes the port: the socket is per checkout, and
 *  [`connect`] reads the current row every time it dials, so one entry here covers
 *  every process that ever serves that path. */
const socketed = new Set();

/** One events socket per open checkout, for any that does not have one yet. */
function connectAll() {
  for (const c of CHECKOUTS) {
    if (socketed.has(c.path)) continue;
    socketed.add(c.path);
    connect(c.path);
  }
}

/** The host's own socket: the checkout list, whenever it changes.
 *
 *  **The page's substituted list goes stale the moment anything happens** — a
 *  checkout added, closed, or restarted on a new port with a new token. A page
 *  holding the old token would be refused by the very checkout it is drawing, and
 *  reloading to find out would take every terminal in every checkout down with it.
 *
 *  So the list is reconciled in place: new checkouts get a socket, closed ones
 *  lose their terminals, and the rail redraws. Nothing else moves.
 */
/** A folder `orch open` named: switch to it when it is open, and otherwise open
 *  it the way the rail's Open project does, through the git question and the
 *  review.
 *
 *  @param {string} path */
function openProject(path) {
  const open = CHECKOUTS.find((c) => c.path === path);
  if (open) {
    enterCheckout(open);
    return;
  }
  void Open.reviewAndAdd(path);
}

function connectHost() {
  const sock = new WebSocket(
    `${HOST.wsBase}/ws/host?token=${encodeURIComponent(HOST.token)}`
  );
  sock.onmessage = (ev) => {
    const message = JSON.parse(ev.data);
    if (message.open) return openLink(message.open);
    if (message.project) return openProject(message.project);
    const { checkouts } = message;
    const open = new Set(checkouts.map((/** @type {import('./js/core.js').Target} */ c) => c.path));
    /* Only a checkout that closed. One whose daemon was restarted keeps its terminals:
       each dials the new address by itself (`address` in `term.js`), and closing them
       here left the pane you were in black, since nothing opens a terminal for a
       selection that did not change. */
    for (const [key, entry] of [...terms]) {
      if (!open.has(entry.checkout.path)) {
        Term.close(entry.checkout, key.slice(key.indexOf('\u0000') + 1));
      }
    }
    for (const path of [...socketed]) if (!open.has(path)) socketed.delete(path);
    setCheckouts(checkouts);
    // A colour picked in settings comes back this way; so does a project closed.
    Settings.refreshProjects();
    // A checkout that closed takes its drop with it.
    showConnBar();
    // A selection in a checkout that is gone points at nothing.
    if (selected && !currentSession()) setSelected(null, true);
    connectAll();
    scheduleRender();
  };
  // The host is the process serving this page: if its socket drops, the page is
  // talking to something that is going away. Retry anyway — a reload is worse.
  sock.onclose = () => setTimeout(connectHost, 1500);
}

/** A file an `orchestrator://` link named (`crates/orchd-serve/src/link.rs`).
 *
 *  The host has resolved the path already, so it compares with the resolved
 *  checkout and workspace paths the snapshots carry. The deepest workspace wins,
 *  as it does for a printed path, because a worktree sits inside its checkout.
 *
 *  @param {{ path: string, line: number }} file */
function openLink(file) {
  const abs = resolvePath(file.path);
  /** @type {{ checkout: import('./js/core.js').Target, workspace: string, rel: string } | null} */
  let best = null;
  for (const c of CHECKOUTS) {
    for (const w of snapshotOf(c.path)?.workspaces ?? []) {
      const root = resolvePath(w.path);
      if (!abs.startsWith(`${root}/`)) continue;
      const rel = abs.slice(root.length + 1);
      if (!best || rel.length < best.rel.length) best = { checkout: c, workspace: w.id, rel };
    }
  }
  if (!best) return toast(`${file.path} is not in an open checkout`, true);
  /* Into its checkout first, because the pane reads through whichever one is
     active. A session in the file's own workspace if there is one, so the rest of
     the board is about the same tree; otherwise the checkout's own landing. */
  const found = best;
  const here = (snapshotOf(found.checkout.path)?.sessions ?? [])
    .find((s) => s.workspace === found.workspace && !isArchived(s));
  if (here) setSelected(here.id);
  else enterCheckout(found.checkout);
  scheduleRender();
  void FileView.openLink(found.workspace, found.rel, file.line);
}

// ---------------------------------------------------------------------------
// Native window chrome
// ---------------------------------------------------------------------------


// WebKitGTK (the desktop webview) can leave its input region stale on first
// paint: on launch, clicking a rail row and grabbing the frameless resize edges
// both do nothing until a layout-changing DOM mutation (collapsing a drawer)
// forces a full repaint. Do that repaint ourselves, once, right after the first
// snapshot renders, so the first interaction already lands. A browser tab
// (chrome 'none') does not have the fault and is left alone.
let inputNudged = false;
function nudgeWebkitInput() {
  if (inputNudged || CHROME === 'none') return;
  inputNudged = true;
  const root = document.documentElement;
  root.style.transform = 'translateZ(0)';
  void root.offsetHeight; // force the relayout now, not at the next paint
  requestAnimationFrame(() => {
    root.style.transform = '';
    void root.offsetHeight;
    // A synthetic resize re-establishes the webview's hit regions and refits
    // the visible terminal, the same path the drawer toggle takes.
    window.dispatchEvent(new Event('resize'));
  });
}

function setupChrome() {
  document.body.dataset.chrome = CHROME;
  if (CHROME === 'none') return;

  // The webview opens no target=_blank windows and wires no shell, so external
  // links (review rows, PR rows, the update nudge) go nowhere on their own —
  // under WSLg especially. Route them through the daemon's OS opener. A browser
  // tab (chrome 'none') returns above and opens them natively.
  document.addEventListener('click', (e) => {
    const t = /** @type {HTMLElement} */ (e.target);
    const a = /** @type {HTMLAnchorElement} */ (t.closest && t.closest('a[target="_blank"]'));
    if (!a || !/^https?:/i.test(a.href || '')) return;
    e.preventDefault();
    call('/api/open', { url: a.href }).catch((err) => toast(err.message, true));
  });

  // **To the host, not to a checkout.** The window belongs to whatever serves
  // the page; a daemon has no window and answers `200 {}` to the route, so these
  // aimed at `LOCAL` were six buttons that silently did nothing under the app.
  const wcmd = (/** @type {string | undefined} */ cmd) => callHost(`/api/window/${cmd}`).catch((e) => toast(e.message, true));

  for (const b of /** @type {NodeListOf<HTMLElement>} */ (
    document.querySelectorAll('.wctl-btn'))) {
    b.addEventListener('click', () => void wcmd(b.dataset.cmd));
  }

  /** How far the pointer must travel before a press on a bar becomes a drag. */
  const DRAG_SLOP = 3;

  /* **Every header that sits where a titlebar sits drags the window.** The
     overlays did not: the diff, the file pane and the review cover the window's
     top and their headers did nothing when you pulled them, which reads as the
     window being stuck. Settings and help are sheets mid-window now, so their
     headers are not on the list. One listener on the document rather than one per bar, because the
     review builds its header at run time, after any pass over the page at boot.
     The guard below spares what is in them to press: buttons, the finder's box. */
  const TITLEBARS = '.top, .ov-head, .fnview-head';
  /* What a press inside a bar may land on without moving the window: its controls,
     and since the skin, **a splitter and a sheet**. The finder's divider hangs off
     the top of `.fnview-head`, so pulling it to resize the index dragged the window
     instead, and double-clicking it to reset the split maximised it. The finder is
     a sheet over the board now, not a pane under the titlebar, so its header sits
     mid-window where a window drag is a surprise.
     One list for the drag and the double-click, so the two cannot disagree. */
  const NOT_THE_BAR = 'button, input, a, kbd, .ctx-btn, .ctx-copy, .rowsplit, .colsplit, .overlay.find';
  {
    document.addEventListener('mousedown', (ev) => {
      // `addEventListener` promises the handler an `Event`; narrowing in the
      // parameter is what `strictFunctionTypes` refuses, so it happens here.
      const e = /** @type {MouseEvent} */ (ev);
      if (!/** @type {HTMLElement} */ (e.target).closest?.(TITLEBARS)) return;
      // Left button only, and only on the bar's own background: a drag that
      // swallowed clicks on the session name or the close button would make
      // the header unusable.
      if (e.button !== 0) return;
      if (/** @type {HTMLElement} */ (e.target).closest(NOT_THE_BAR)) return;
      // A press on a bar is a window gesture, never a text selection. Left to
      // its default, WebKit anchors one beside the bar and the drag swept it
      // across the panes, `user-select:none` on `.top` notwithstanding.
      e.preventDefault();
      // A double-click is the OS gesture for maximise, so it must not also
      // start a drag; the compositor keeps the drag alive past mouseup, which
      // would eat the second click.
      if (e.detail > 1) return;
      /* **A press is not a drag until the pointer moves, and on macOS asking too
         early crashes the app.** `start_dragging` posts a message the event loop
         drains later, and tao's `drag_window` then hands AppKit's *current* event
         to `performWindowDragWithEvent:`, which accepts nothing but a mouse event.
         So a request still queued when the next real event arrives is handed that
         one instead: press the header, press a key, and a keyDown reaches it. The
         Objective-C exception aborts the process, which on this app is the daemon
         and every session with it.
         tao does try to substitute a synthetic mouse-down, and **its guard does not
         fire**: `tao-0.35.3` compares the event type against `0x15`, which is 21,
         while `NSEventTypeApplicationDefined` is 15. Read from the vendored source.
         The shell refuses the call outright when AppKit is not on a mouse event
         (`desktop/src/main.rs`), which is the half that closes this; waiting for
         movement here is what keeps the request inside a gesture in the first
         place.
         Waiting for movement means the request is only ever sent mid-gesture, with
         the button down and AppKit dispatching mouse events. A plain click on a bar
         now asks for nothing at all, which is also what a click should do. */
      const from = { x: e.clientX, y: e.clientY };
      const stop = () => {
        window.removeEventListener('mousemove', moved);
        window.removeEventListener('mouseup', stop);
        // The native drag takes the mouse, so no `mouseup` is coming once it
        // starts; losing focus is what says the gesture left the page.
        window.removeEventListener('blur', stop);
      };
      const moved = (/** @type {MouseEvent} */ m) => {
        if (Math.abs(m.clientX - from.x) + Math.abs(m.clientY - from.y) < DRAG_SLOP) return;
        stop();
        void wcmd('start-drag');
      };
      window.addEventListener('mousemove', moved);
      window.addEventListener('mouseup', stop);
      window.addEventListener('blur', stop);
    });
    /* **A bar never starts a drag-and-drop, because on Wayland that kills the
       app.** Pulling the top bar crashed it twice, with WebKit in
       `gtk_drag_begin` beside the window move from the same press: GTK asserts
       `GDK_IS_WAYLAND_WINDOW`, then `Error 22 (Invalid argument) dispatching to
       Wayland display`, and exits with the daemon and every session in it. Not
       reproduced on demand, so this refuses the drag at `dragstart`, which WebKit
       asks before it calls into GTK, rather than fixing what GTK does with it. */
    document.addEventListener('dragstart', (e) => {
      if (/** @type {HTMLElement} */ (e.target).closest?.(TITLEBARS)) e.preventDefault();
    });
    document.addEventListener('dblclick', (e) => {
      if (!/** @type {HTMLElement} */ (e.target).closest?.(TITLEBARS)) return;
      if (/** @type {HTMLElement} */ (e.target).closest(NOT_THE_BAR)) return;
      void wcmd('toggle-maximize');
    });
  }

  for (const rz of /** @type {NodeListOf<HTMLElement>} */ (
    document.querySelectorAll('.rz'))) {
    rz.addEventListener('mousedown', (/** @type {MouseEvent} */ e) => {
      if (e.button !== 0) return;
      // Stop the browser starting a text selection that outlives the resize.
      e.preventDefault();
      void wcmd(`resize/${rz.dataset.edge}`);
    });
  }
}

// ---------------------------------------------------------------------------
// Column widths
// ---------------------------------------------------------------------------

/* The three-column grid is two CSS variables wide, so a drag is a variable
 * write and nothing re-renders. Widths are a preference of this browser, not
 * state the daemon owns, so they live in localStorage — same reasoning as the
 * rail's collapsed sections. */
/** @typedef {{ prop: string, key: string, def: () => number, min: number }} Col */

/** An undragged column's width: a share of the window plus a base, clamped, so a
 *  1440px laptop gets about 340px and a 2560px screen 387/410 without the centre
 *  paying for it on the small one. `:root`'s `clamp()` in `app.css` is the same
 *  line and the two have to agree: that one paints first and follows a resize on
 *  its own, this one is what a stored width is clamped against. */
const fluid = (/** @type {number} */ base, /** @type {number} */ vw,
  /** @type {number} */ floor, /** @type {number} */ ceil) =>
  () => Math.round(Math.min(ceil, Math.max(floor, base + (vw * window.innerWidth) / 100)));

/** @type {{ rail: Col, files: Col }} */
const COLS = {
  rail: { prop: '--rail', key: 'orch.railWidth', def: fluid(279.5, 4.2, 320, 440), min: 210 },
  files: { prop: '--files', key: 'orch.filesWidth', def: fluid(250, 6.25, 320, 470), min: 230 },
};
/* The centre pane holds a terminal; squeezing it to nothing to admire a wide
 * rail is not a layout anybody wants to be one drag away from. */
const CENTRE_MIN = 420;

/* Same idea on the other axis: the process drawer is one more variable, and the
 * terminal above it gets the same protection the centre column gets. */
const DRAWER = { prop: '--drawer', key: 'orch.drawerHeight', def: 210, min: 96 };
const TERM_MIN = 150;

/* A fluid default computes to its `clamp()` text, which parses as nothing, so the
   fallback is the same line worked out in JS. */
const colWidth = (/** @type {Col} */ col) =>
  parseInt(getComputedStyle(document.documentElement).getPropertyValue(col.prop), 10) || col.def();

/** Whether a column holds a width somebody dragged, rather than following the window. */
const colPinned = (/** @type {Col} */ col) => document.documentElement.style.getPropertyValue(col.prop) !== '';

/** Set a column, clamped so the centre always survives and so does the other one. */
function setCol(/** @type {Col} */ col, /** @type {number} */ px) {
  const other = col === COLS.rail ? COLS.files : COLS.rail;
  const room = window.innerWidth - CENTRE_MIN - colWidth(other);
  const width = Math.round(Math.max(col.min, Math.min(px, Math.max(col.min, room))));
  document.documentElement.style.setProperty(col.prop, `${width}px`);
  return width;
}

const drawerHeight = () =>
  parseInt(getComputedStyle(document.documentElement).getPropertyValue(DRAWER.prop), 10)
  || DRAWER.def;

/** Set the drawer height, clamped so the terminal above it stays usable. */
function setDrawer(/** @type {number} */ px) {
  const centre = document.querySelector('.center');
  const room = (centre ? centre.clientHeight : window.innerHeight) - TERM_MIN;
  const h = Math.round(Math.max(DRAWER.min, Math.min(px, Math.max(DRAWER.min, room))));
  document.documentElement.style.setProperty(DRAWER.prop, `${h}px`);
  return h;
}

/** xterm sizes itself to its host, and a column drag is not a window resize. */
function dragColumn(/** @type {HTMLElement} */ handle, /** @type {Col} */ col, /** @type {boolean} */ fromLeft) {
  handle.addEventListener('mousedown', (ev) => {
    const e = /** @type {MouseEvent} */ (ev);
    if (e.button !== 0) return;
    // The titlebar's own drag handler lives under this strip.
    e.preventDefault();
    e.stopPropagation();
    handle.classList.add('dragging');
    document.body.classList.add('col-resizing');

    const move = (/** @type {MouseEvent} */ ev) => setCol(col, fromLeft ? ev.clientX : window.innerWidth - ev.clientX);
    const done = () => {
      window.removeEventListener('mousemove', move);
      handle.classList.remove('dragging');
      document.body.classList.remove('col-resizing');
      try {
        localStorage.setItem(col.key, String(colWidth(col)));
      } catch (err) { /* private mode: the drag still worked for this session */ }
      // Once, at the end: fitting on every mousemove means a pty resize per
      // mouse event, and the terminal reflows fine on release.
      Term.refit();
    };
    window.addEventListener('mousemove', move);
    window.addEventListener('mouseup', done, { once: true });
  });

  // Back to following the window, not to whatever width it would have now.
  handle.addEventListener('dblclick', () => {
    document.documentElement.style.removeProperty(col.prop);
    try {
      localStorage.removeItem(col.key);
    } catch (err) { /* nothing to forget */ }
    Term.refit();
  });
}

/* The drawer's own drag. Not `dragColumn` with a flag: it reads clientY against
 * the centre pane rather than clientX against the window, and it has no sibling
 * column to leave room for. */
function dragDrawer(/** @type {HTMLElement} */ handle) {
  handle.addEventListener('mousedown', (ev) => {
    const e = /** @type {MouseEvent} */ (ev);
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    handle.classList.add('dragging');
    document.body.classList.add('row-resizing');

    // `.center` is in `index.html`, so a miss is the page and the code out of
    // step rather than a state to handle — the same argument `$` makes.
    const centre = /** @type {HTMLElement} */ (document.querySelector('.center'));
    const bottom = centre.getBoundingClientRect().bottom;
    const move = (/** @type {MouseEvent} */ ev) => setDrawer(bottom - ev.clientY);
    const done = () => {
      window.removeEventListener('mousemove', move);
      handle.classList.remove('dragging');
      document.body.classList.remove('row-resizing');
      try {
        localStorage.setItem(DRAWER.key, String(drawerHeight()));
      } catch (err) { /* private mode: the drag still worked for this session */ }
      Term.refit();
    };
    window.addEventListener('mousemove', move);
    window.addEventListener('mouseup', done, { once: true });
  });

  handle.addEventListener('dblclick', () => {
    setDrawer(DRAWER.def);
    try {
      localStorage.removeItem(DRAWER.key);
    } catch (err) { /* nothing to forget */ }
    Term.refit();
  });
}

/** The two panes at the foot of the side columns, and where each one's dragged
 *  height is remembered. No stored height means the pane fits its rows, which is
 *  what it did before it had a handle. */
const FOOT = { min: 60, snap: 24 };

/** Give a foot pane a height, or hand it back to its rows with `null`. */
function setFoot(/** @type {HTMLElement} */ block, /** @type {number | null} */ px) {
  if (px === null) {
    block.classList.remove('sized');
    block.style.removeProperty('--foot-h');
    return;
  }
  block.style.setProperty('--foot-h', `${Math.round(Math.max(FOOT.min, px))}px`);
  block.classList.add('sized');
}

/** Drag a foot pane taller than its rows, with a detent at the height that fits
 *  them.
 *
 *  **The detent is the way back.** Pixel-matching the old height by hand is not a
 *  thing anybody can do, so within `FOOT.snap` of it the pane lets go of the drag
 *  and fits its rows again — and keeps fitting them as rows come and go, which a
 *  stored number that happened to match would not.
 *
 *  The fit is measured at the press with the dragged height taken off, because
 *  it moves with the rows and is only true for the moment it is read.
 */
function dragFoot(/** @type {HTMLElement} */ handle, /** @type {HTMLElement} */ block, /** @type {string} */ key) {
  handle.addEventListener('mousedown', (ev) => {
    const e = /** @type {MouseEvent} */ (ev);
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    handle.classList.add('dragging');
    document.body.classList.add('row-resizing');

    const was = block.style.getPropertyValue('--foot-h');
    setFoot(block, null);
    const fit = block.getBoundingClientRect().height;
    if (was) setFoot(block, parseInt(was, 10));
    const bottom = block.getBoundingClientRect().bottom;
    const move = (/** @type {MouseEvent} */ ev) => {
      const h = bottom - ev.clientY;
      setFoot(block, Math.abs(h - fit) < FOOT.snap ? null : h);
    };
    const done = () => {
      window.removeEventListener('mousemove', move);
      handle.classList.remove('dragging');
      document.body.classList.remove('row-resizing');
      try {
        if (block.classList.contains('sized')) {
          localStorage.setItem(key, String(block.getBoundingClientRect().height));
        } else {
          localStorage.removeItem(key);
        }
      } catch (err) { /* private mode: the drag still worked for this session */ }
    };
    window.addEventListener('mousemove', move);
    window.addEventListener('mouseup', done, { once: true });
  });

  handle.addEventListener('dblclick', () => {
    setFoot(block, null);
    try {
      localStorage.removeItem(key);
    } catch (err) { /* nothing to forget */ }
  });

  let saved = 0;
  try {
    saved = Number(localStorage.getItem(key));
  } catch (err) { /* no storage: the pane fits its rows */ }
  if (saved) setFoot(block, saved);
}

function setupColumns() {
  for (const col of Object.values(COLS)) {
    const saved = Number(localStorage.getItem(col.key));
    if (saved) setCol(col, saved);
  }
  const savedDrawer = Number(localStorage.getItem(DRAWER.key));
  if (savedDrawer) setDrawer(savedDrawer);
  dragColumn($('splitl'), COLS.rail, true);
  dragColumn($('splitr'), COLS.files, false);
  dragDrawer($('splitd'));
  dragFoot($('splitpr'), $('prpane'), 'orch.prPaneHeight');
  dragFoot($('splitrv'), $('rvblock'), 'orch.reviewPaneHeight');
  // A window that got smaller can leave a stored size with no room for it. An
  // undragged column is left alone: pinning it here would stop it following the window.
  window.addEventListener('resize', () => {
    for (const col of Object.values(COLS)) if (colPinned(col)) setCol(col, colWidth(col));
    setDrawer(drawerHeight());
  });
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------


import * as Settings from './js/settings.js';
import * as Open from './js/open.js';

Settings.setup();
Automations.setup();
Voice.changed(() => Rail.render());
Voice.setup();
// Badges on or off redraws everything that wears one.
onBadgesChange(() => render());
setupColumns();
setupChrome();
connectAll();
connectHost();
/* The waiting clock has to tick even when nothing else changes — and ticking is
   all it does. This used to call `Rail.render()`, which opens with
   `replaceChildren`: the row under your pointer was destroyed and rebuilt every
   second, `:hover` was not re-targeted until the mouse moved, and a native
   `title` tooltip — which wants the pointer resting on one element for about half
   a second — arrived late or never. `tick` rewrites the duration strings in
   place. */
setInterval(() => { tick(); }, 1000);

/* **A host with no checkouts open is the screen this used to be a second
   application for.** First run lands here, and so does closing the last checkout,
   which is what `Host::close_checkout` means by staying symmetric down to the last
   one. Last, so the rail and the chrome are already up behind it. */
if (!CHECKOUTS.length) Open.showWelcome();

window.orchTeardown = teardown;
/* The macOS menu bar's Settings item. A native menu cannot reach a module, so
   `desktop/src/main.rs` evals this name; keep the two spellings together. It
   opens rather than toggles, because choosing Settings from a menu is never a
   request to close it. Absent on the splash and the first-run page, where the
   item therefore does nothing. */
window.orchSettings = Settings.open;
/* The macOS Help menu's "Orchestrator Help", evalled the same way: the legend,
   the app's help. Opens rather than toggles, like Settings above. */
window.orchHelp = () => {
  if ($('keyhelp').hidden) toggleLegend();
};
/* The macOS menu's Close, on ⌘W, evalled the same way. Tauri's own item closed
   the window, and with it the app, with nothing said. **It closes what has the
   keyboard**: the drawer's process, the same as its tab's ✕, or the session, the
   same as the header's ✕. Anywhere else (an overlay, settings, the rail) it does
   nothing, so it never stops a session you were not looking at. */
window.orchClose = () => {
  const at = document.activeElement;
  if (!at) return;
  if ($('drawerbody').contains(at)) return Drawer.closeShown();
  if ($('termwrap').contains(at)) {
    const s = currentSession();
    if (s) Rail.closeSession(s.id);
  }
};

