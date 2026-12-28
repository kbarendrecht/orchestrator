// The review queue pane.
//
// The first seam to become a real module: five names, one of which leaves. What
// it needs from elsewhere is now an import list rather than an assumption about
// what happens to be in scope.
import { $, activeCheckout, arrive, waited, call, caret, CHROME, clock, compactAge, confirmBox, copyRow, el, foldPane, icon, keyActivate, openMenu, QUEUE_MAX, reason, refreshButton, rollCount, quietState, GLYPH, safeHref, snap, toast, unchanged } from './core.js';
import { badgeKey, badgesShown, checkoutBadge } from './badges.js';

/** Above this many, the press asks first.
 *
 *  **Ask rather than cap.** A hard cap opens the first N and drops the rest with
 *  nothing said, which is the silent truncation this codebase keeps writing rules
 *  against. The question states the number before it happens, and the head already
 *  shows that number two elements to the left, so it is not a surprise.
 */
const ASK_ABOVE = 8;

/** The word in the head that switches between every PR and the ones that asked
 *  for you. A word rather than a glyph, because what it says is the state. */
function requestedToggle() {
  const t = el('span', 'rvfilter', requestedOnly ? 'asked' : 'all');
  t.setAttribute('role', 'button');
  t.title = requestedOnly
    ? 'Only PRs that asked for your review · click for every open PR'
    : 'Every open PR · click for only the ones that asked for your review';
  t.setAttribute('aria-pressed', String(requestedOnly));
  keyActivate(t);
  t.onclick = (e) => {
    e.stopPropagation();               // the header's own click folds the pane
    requestedOnly = !requestedOnly;
    try {
      localStorage.setItem(REQUESTED_KEY, requestedOnly ? '1' : '0');
    } catch (err) { /* private mode: it still switched for this session */ }
    renderReviews();
  };
  return t;
}

/** Open every actionable review, one press.
 *
 *  **Grey, like the refresh beside it.** Nothing in this header is coloured, and
 *  amber means "needs you" everywhere else in this UI (§9) — a control wearing it
 *  would be claiming a state. The count is not on the glyph either: it is in the
 *  tooltip, the same way the refresh says "Refresh now", and the head spells it
 *  out in words two elements to the left.
 *
 *  **Absent in a browser tab**, and that is the whole of the popup-blocker answer.
 *  A tab returns before `app.js`'s external-link handler, so the rows open
 *  natively and this button would mean one `window.open` per row: the first lands
 *  inside the gesture and the browser drops the rest *without telling the page*.
 *  One press, one tab, four reviews lost. A button that cannot work is worse than
 *  no button, and ⌘-clicking the rows still does the job there.
 */
function openAllButton(/** @type {import('../repo').Review[]} */ rows) {
  // Drawn, not typed — the same reason the refresh glyph beside it is an SVG.
  const btn = icon('openall', 1.5, 'M6.2 2.5h7.3v7.3', 'M13.5 2.5 7 9', 'M11 9.6v3.9H2.5V5h3.9');
  btn.setAttribute('role', 'button');
  // Dead rather than gone on an empty queue, so the header keeps its shape between
  // polls instead of the refresh jumping sideways every time the last row clears.
  const none = !rows.length;
  btn.setAttribute('aria-disabled', String(none));
  const what = none ? 'No reviews to open' : `Open all ${rows.length} reviews`;
  btn.title = what;
  btn.setAttribute('aria-label', what);
  if (none) return btn;
  keyActivate(btn);
  btn.onclick = async (e) => {
    e.stopPropagation();               // the header's own click toggles the pane
    if (rows.length > ASK_ABOVE && !await confirmBox(
      `Open ${rows.length} reviews in your browser?`, { ok: 'Open', danger: false },
    )) return;
    try {
      // One call, not one per row: `api::open_urls` says why the count has to come
      // back from one place. In the queue's own order, which the daemon keeps by
      // spacing the hand-offs out.
      const r = await call('/api/open-all', { urls: rows.map((x) => x.url) });
      if (r.opened < rows.length) toast(`opened ${r.opened} of ${rows.length}`, true);
    } catch (err) {
      toast(err instanceof Error ? err.message : String(err), true);
    }
  };
  return btn;
}

/** Walk through every PR the pane shows. The daemon keeps a few prepared and starts
 *  the next when you finish one (`walk.rs`), so one press does not start them all.
 *  While it runs the press stops it: nothing more starts, and what is open stays. */
function walkButton(/** @type {import('../snapshot').WalkView} */ walk, /** @type {number} */ count, /** @type {boolean} */ narrow) {
  const btn = icon('openall walkall', 1.5, 'M5 3.5a1.5 1.5 0 1 1-3 0a1.5 1.5 0 1 1 3 0',
    'M14 12.5a1.5 1.5 0 1 1-3 0a1.5 1.5 0 1 1 3 0', 'M5 3.5h5.5a2.2 2.2 0 0 1 0 4.5h-5a2.2 2.2 0 0 0 0 4.5H11');
  btn.setAttribute('role', 'button');
  const none = !walk.running && !count;
  btn.setAttribute('aria-disabled', String(none));
  btn.setAttribute('aria-pressed', String(walk.running));
  const what = walk.running
    ? 'Walking through reviews. Click to start no more.'
    : none ? 'No reviews to walk through' : `Walk through all ${count} reviews`;
  btn.title = what;
  btn.setAttribute('aria-label', what);
  if (none) return btn;
  keyActivate(btn);
  btn.onclick = (e) => {
    e.stopPropagation();               // the header's own click toggles the pane
    // The answer is in the list, so a folded pane opens to show it.
    if (!walk.running) showReviews = true;
    void setWalk(!walk.running, narrow);
  };
  return btn;
}

async function setWalk(/** @type {boolean} */ on, /** @type {boolean} */ narrow) {
  try {
    await call('/api/reviews/walk', { on, requested_only: narrow });
  } catch (err) {
    toast(reason(err), true);
  }
}

/** How the walk stands, over the rows it works through. The rows themselves spin
 *  while theirs starts; this says the rest, and why one did not start.
 *  @param {import('../snapshot').WalkView} walk */
function walkLine(walk) {
  const box = el('div', 'walkline');
  const parts = [
    walk.starting.length ? `${walk.starting.length} starting` : '',
    walk.ready ? `${walk.ready} open` : '',
    walk.todo ? `${walk.todo} to go` : '',
  ].filter(Boolean);
  const say = box.appendChild(el('div', 'walksay', `Walkthrough: ${parts.join(', ')}`));
  say.setAttribute('role', 'status');
  const stop = say.appendChild(el('button', 'qstate-a', 'Stop'));
  stop.type = 'button';
  stop.title = 'Start no more. What is open stays open.';
  stop.onclick = () => void setWalk(false, false);
  if (walk.trouble) box.appendChild(el('div', 'walkbad', walk.trouble, walk.trouble));
  return box;
}

let showReviews = true;
let showBlockedReviews = false;
/* **Every open PR, or only those that asked for you.** The built-in queue lists
   them all and marks each one `requested`, so this is a filter over rows already
   here rather than a second fetch. Remembered per browser, like the pane sizes. */
const REQUESTED_KEY = 'orch.reviewsRequestedOnly';
let requestedOnly = false;
/** The PRs whose review is being started. A start fetches the head and cuts a
 *  tree before the session exists, seconds with nothing on the rail, so the row
 *  says so until the daemon answers. */
const starting = new Set();
/** The PRs whose review session exists but whose agent has not said anything
 *  yet. The start above returns once the tree is cut, and the agent takes another
 *  ten seconds to boot: the row keeps spinning through both. */
const booting = () => snap.sessions
  .filter((s) => s.pass?.command === 'review' && s.state.state === 'starting')
  .map((s) => s.pass?.pr);
try {
  requestedOnly = localStorage.getItem(REQUESTED_KEY) === '1';
} catch (e) { /* no storage: the queue opens on every PR */ }

/* **The pane is rebuilt only when it would come out different.**
 *
 * The daemon pushes a whole snapshot on every state change — `notify` is called
 * from about seventy places, and three running sessions measured at ~7 pushes a
 * second — and `render()` calls this on each one. `replaceChildren` then destroys
 * the row under the pointer seven times a second: `:hover` is re-targeted on
 * every rebuild so the highlight strobes, and a click whose mousedown and mouseup
 * land on two different elements is never delivered, which is the review row that
 * does not open when you click it. The rail's waiting clock was moved off
 * `Rail.render()` for this same reason, and this is the same fault one pane over. */
const headDrawn = { sig: null, name: 'review-head' };
const listDrawn = { sig: null, name: 'review-list' };

/* **The head and the list are guarded apart, because a refresh only moves the
   head.** A poll flips `reviews_polling` on and then off again, and the counter
   it finishes on is what stops the spinner — three pushes that change the head
   and, when the queue came back the same, nothing at all in the list. Guarded
   together, each of those took the row out from under the pointer, which is a
   review link that does not open *while the queue is reloading*, exactly when you
   are most likely to be reaching for one. */

/** Why this row is in your queue, when there is a reason worth the width.
 *
 *  Not the blockers: a blocked row carries a red ✕ where the dot is, with the
 *  blockers on its tooltip, and the same words again at the end of the row were
 *  the width the title is clipped for. */
function reviewReason(/** @type {import('../repo').Review} */ r) {
  if (r.needs_re_review) return 're-requested';
  if (r.is_draft) return 'draft';
  if (r.prio === 0) return 'prio stopper';
  if (r.prio === 1) return 'prio';
  if (r.prio === 3) return 'team';
  return '';
}

/** Start the review of `n`, the row saying so until the session exists. A second
 *  press while it starts would land on the same review, so it only says that.
 *  The selection stays where it is: a review runs on its own, and you go to it
 *  when it asks for you. */
async function startReview(/** @type {number} */ n) {
  if (starting.has(n)) return toast(`#${n} is already starting`);
  starting.add(n);
  renderReviews();
  try {
    await call(`/api/pr/${n}/review`);
    toast(`reviewing ${n}`);
  } catch (e) {
    toast(reason(e), true);
  } finally {
    starting.delete(n);
    renderReviews();
  }
}

/** The shown count at the last draw, and the checkout and filter it was for. A
 *  drop to zero only counts against the same key, so a checkout switch, the
 *  filter toggle or the first poll never reads as the queue being worked off. */
let lastShown = /** @type {{ key: string, n: number } | null} */ (null);

const CONFETTI = ['--attn', '--work', '--ok', '--bad', '--co-1', '--co-3', '--co-5'];

/** A burst out of the pane for an emptied queue. On `body`, so the pane's paint
 *  signature never sees it, and each piece removes itself when it lands. */
function confetti(/** @type {HTMLElement} */ from) {
  if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
  const box = from.getBoundingClientRect();
  const css = getComputedStyle(document.documentElement);
  for (let i = 0; i < 40; i++) {
    const bit = el('div', 'confetti');
    bit.style.left = `${box.left + Math.random() * box.width}px`;
    bit.style.top = `${box.top + Math.min(box.height, 60) / 2}px`;
    bit.style.background = css.getPropertyValue(/** @type {string} */ (CONFETTI[i % CONFETTI.length]));
    document.body.appendChild(bit);
    const dx = (Math.random() - 0.5) * 260;
    const up = 120 + Math.random() * 180;
    const spin = (Math.random() - 0.5) * 1080;
    const run = bit.animate([
      { transform: 'translate(0,0) rotate(0deg)', opacity: 1, easing: 'cubic-bezier(.2,.7,.4,1)' },
      { transform: `translate(${dx * 0.6}px,${-up}px) rotate(${spin / 2}deg)`, opacity: 1, offset: 0.35, easing: 'cubic-bezier(.5,0,.9,.6)' },
      { transform: `translate(${dx}px,${box.height / 2 + 40}px) rotate(${spin}deg)`, opacity: 0 },
    ], { duration: 1300 + Math.random() * 400 });
    run.onfinish = () => bit.remove();
  }
}

function renderReviews() {
  const block = $('rvblock');
  const head = $('rvhead');
  const list = $('rvlist');
  const rv = snap.reviews;

  /* **Nothing at all when there is no queue to show, and the daemon decides that.**
     `ReviewState::Off` means no `reviews_command` *and* no GitHub repository — the
     one case where the pane would be chrome around a question nobody asked. It was
     `!snap.repos?.upstream` for one commit, which was wrong in a way the daemon
     could have said: `reviews::fetch` runs a configured command *before* it looks
     at the repo, so a checkout with its own queue and a non-GitHub remote had its
     rows deleted from the window while the daemon went on fetching them.

     The block is emptied before it is hidden, and its band cleared with it: two
     checkouts open and the pane would otherwise keep the other one's rows and the
     other one's colour behind a `hidden` that only stops it being read. */
  if (rv && rv.state === 'off') {
    // Once, not on every render. `render()` reaches this several times a second
    // while an agent works, and the six writes below change nothing after the
    // first — including two that null the paint guards this module exists for.
    lastShown = null;
    if (!block.hidden) {
      head.replaceChildren();
      list.replaceChildren();
      headDrawn.sig = null;
      listDrawn.sig = null;
      block.hidden = true;
    }
    return;
  }
  block.hidden = false;

  block.classList.toggle('closed', !showReviews);
  /* The same badge the PR pane wears, for the same reason it wears it: this pane
     answers for one checkout — the one you are in — and it sits below a scroller,
     so the header that would have said which has scrolled away. The two panes are
     a pair (yours bottom-left, your colleagues' bottom-right) and one of them
     saying which checkout it means while the other does not is the pair
     disagreeing about a question they both answer. */
  const owner = badgesShown() ? activeCheckout() : null;
  /* Whether there is an age to show, not what it says: the text itself is a
     `data-clock` node that `tick` rewrites in place once a second, and
     `paintSig` drops `reviews_age_ms` for exactly that reason.
     `snap.reviews_poll` earns its place: `refreshButton` clears the spinner it
     started when that counter moves, and it can only do that when it is built. */
  const hasAge = snap.reviews_age_ms != null && !snap.reviews_polling;
  const drawHead = !unchanged(headDrawn, [showReviews, rv,
    snap.reviews_poll ?? 0, !!snap.reviews_polling, hasAge, requestedOnly, snap.walk, owner && badgeKey(owner)]);
  const spinning = new Set([...starting, ...booting(), ...(snap.walk?.starting ?? [])]);
  const drawList = !unchanged(listDrawn, [showReviews, showBlockedReviews, rv, requestedOnly, [...spinning], snap.walk]);
  if (!drawHead && !drawList) return;
  if (drawHead) head.replaceChildren();
  const late = drawList && waited(list);
  if (drawList) list.replaceChildren();
  head.setAttribute('aria-expanded', String(showReviews));
  if (drawHead) {
    head.appendChild(caret());
    /* One word, because two of them wrapped (#37). `REVIEW QUEUE` is uppercase
       and tracked at .16em, which made it the widest fixed thing in a pane that
       can be dragged to 230px — and `PRs` in the mirroring pane bottom-left is
       already one word. The pane is still the review queue everywhere else. */
    head.appendChild(el('span', 'eyebrow', 'Reviews'));
    if (owner) head.appendChild(checkoutBadge(owner));
  }
  const count = el('span', 'rvcount');

  const refresh = refreshButton('review', snap.reviews_poll ?? 0, '/api/reviews/refresh',
    snap.reviews_polling);

  if (!rv || rv.state !== 'ok') {
    /* Never an empty queue: a broken command reads as broken (§6b). Startup is not
       broken and says so differently.

       **`off` is not among these any more.** It used to draw a head and a line
       reading "no GitHub repository for this checkout"; the whole pane is now
       simply absent in that case — the block above returns before this — because a
       pane explaining that it does not apply is the chrome a fresh install reads as
       a fault. The compiler agrees: `rv.state` cannot be `'off'` here. */
    // A failed poll breaks the run, so its recovery to zero is not a celebration.
    lastShown = null;
    const pending = !rv || rv.state === 'pending';
    // `reason` belongs to the degraded variant alone; the others simply have none.
    const why = rv && 'reason' in rv ? rv.reason : '';
    if (drawHead) {
      /* **A fault says so once, in the pane, not in the head as well.** The empty
         state below names it and offers the retry; the head keeps its age and the
         raw cause in its tooltip. Pending has no state to show and says so. */
      if (pending) count.appendChild(el('span', null, 'polling…'));
      /* The failed poll's own age: `reviews_fetched` is stamped on a degraded poll
         too, so this says how long ago it last tried, the same line the PR pane
         and a healthy queue show. Pending has no poll to date. */
      if (hasAge && !pending) count.appendChild(clock('prage', snap.reviews_age_ms, ' ago', ''));
      head.appendChild(count);
      head.appendChild(refresh);
      head.title = why;
      head.onclick = () => foldPane(block, () => { showReviews = !showReviews; renderReviews(); });
    }
    if (drawList) {
      list.appendChild(pending
        ? quietState({ glyph: null, title: 'Waiting for the first poll' })
        : quietState({
          glyph: GLYPH.fault,
          title: 'Reviews unavailable',
          action: { label: 'Try again', run: () => /** @type {HTMLElement | null} */ (document.querySelector('#rvhead .rvrefresh'))?.click() },
        }));
    }
    return;
  }

  /* Only where the source says which rows asked: the built-in queue does, a
     configured command does not, and a filter that cannot be honoured is not
     offered at all. */
  const all = [...(rv.actionable || []), ...(rv.blocked || [])];
  /* **Offered only where it would narrow something.** The source has to say which
     rows asked — the built-in does, a configured command does not — and there has
     to be a row it would drop. A queue configured `requested_only` is every row
     asking for you, so the word would sit there promising a filter that removes
     nothing, which reads as a broken control rather than an empty answer. */
  const filterable = all.some((r) => r.requested != null) && all.some((r) => !r.requested);
  const narrow = filterable && requestedOnly;
  const rows = (rv.actionable || []).filter((r) => !narrow || r.requested);
  const blocked = (rv.blocked || []).filter((r) => !narrow || r.requested);
  const shownKey = `${activeCheckout().path}|${narrow}`;
  if (lastShown?.key === shownKey && lastShown.n > 0 && !rows.length) confetti(block);
  lastShown = { key: shownKey, n: rows.length };
  if (drawHead) {
    /* The number alone. `waiting` named what the rows under it already are, and
       the dot that joins it to the age was doing the joining either way — so the
       word cost a third of the header's text and said nothing. `clear` stays,
       because a bare `0` is not an answer. */
    // Keyed like `lastShown`: a count that now counts another checkout is not a change.
    count.appendChild(rollCount(el('span', rows.length ? 'n' : null), rows.length, `reviews:${shownKey}`, 'clear'));
    // The same line, and the same clock, the PR pane shows. Hidden mid-poll so it
    // does not flicker to "0s ago" and back.
    if (hasAge) count.appendChild(clock('prage', snap.reviews_age_ms, ' ago', ' · '));
    head.appendChild(count);
    if (filterable) head.appendChild(requestedToggle());
    if (CHROME !== 'none') head.appendChild(openAllButton(rows));
    if (snap.walk) head.appendChild(walkButton(snap.walk, rows.length, narrow));
    head.appendChild(refresh);
    head.onclick = () => foldPane(block, () => { showReviews = !showReviews; renderReviews(); });
  }
  if (!drawList) return;
  if (snap.walk?.running) list.appendChild(walkLine(snap.walk));

  // The file-count column only earns its width once the source emits it.
  const anyFiles = [...rows, ...blocked].some((r) => r.changed_files != null);

  const rowFor = (/** @type {import('../repo').Review} */ r, /** @type {boolean} */ dim) => {
    // Rows are anchors, so ⌘-click and copy-link behave, and the browser
    // already holds the GitHub session (§6b).
    const a = el('a', 'rvrow' + (dim ? ' dim' : ''));
    // The conversation tab: what a reviewer needs first is the description and
    // what has already been said, not a wall of diff with none of the context.
    a.href = safeHref(r.url);
    a.target = '_blank';
    a.rel = 'noreferrer';
    /* Grey unless it is a re-review: the source only sets `needsReReview` for
     * rows in *your* queue, so it is the one thing here that is waiting on you
     * rather than on a colleague. Amber is the legend's "needs you" (§9).
     * It cannot tell a personal re-request from a team one — `prio` splits that
     * only for first requests.
     * A `prio` or `prio stopper` label outranks both: red, because that queue is
     * somebody's release waiting on you.
     *
     * **A blocker is red too, and it was grey.** `conflicts` or `failing checks`
     * came through as a word in the reason column beside a dot that looked
     * exactly like a healthy row's, so the one thing you can see from across the
     * pane said nothing. Same red as `prio` by its own name rather than by
     * reusing that class: they mean different things — one is urgent *for you*,
     * this one is broken and not yours — and a palette that ever splits them
     * should not have to find the call sites first. Which blocker it is stays in
     * the reason column and on the dot's own tooltip, because red cannot spell
     * "conflicts". */
    const blocked = r.blockers && r.blockers.length;
    /* **Amber is `prio === 2`: somebody named you.** The built-in queue only ever
       emits 2 or 3, so this is the whole of its colour — amber when the request
       carries your name, grey when it went to a team you happen to be in. That is
       the legend's "needs you" (§9) meaning what it says: a team request is
       waiting on the team.
       The two arms above it survive for a configured command, which may still
       emit the label ranks and a re-review; the built-in never does. */
    /* **A blocked row gets a ✕, not the dot**, whatever its prio: a red dot is
       also what `prio` draws, and "urgent for you" and "broken, not yours yet"
       looked identical from across the pane. One mark for every blocker, the
       review's pick; which one it is stays on the tooltip. */
    // A review being started spins where the dot was, and says nothing more: the
    // row's own words stay put.
    if (spinning.has(r.number)) {
      const spin = el('span', 'rvspin');
      spin.title = 'starting review';
      spin.setAttribute('aria-label', 'starting review');
      a.appendChild(spin);
    } else if (blocked) {
      const x = icon('rvx', 1.8, 'M4.5 4.5l7 7M11.5 4.5l-7 7');
      x.title = r.blockers.join(', ');
      a.appendChild(x);
    } else {
      const dot = r.prio <= 1 ? ' prio'
        : r.needs_re_review ? ' blocked'
          : r.prio === 2 ? ' attn' : '';
      a.appendChild(el('span', 'dot' + dot));
    }
    // Age, not the PR number: how long it has waited is what tells you to pick
    // it up. The whole row already links to the PR, so the number earns nothing.
    const age = el('span', 'num', compactAge(r.age_hours || 0));
    age.title = `#${r.number}`;
    a.appendChild(age);
    a.appendChild(el('span', 'ttl', r.title, r.title));
    a.appendChild(el('span', 'who', r.author, r.author));
    // File count stands in for review cost — 37 files is a different
    // commitment from 1 — but an empty column just steals width from the title.
    if (anyFiles) a.appendChild(el('span', 'fc', r.changed_files != null ? String(r.changed_files) : '·'));
    const why = reviewReason(r);
    if (why) a.appendChild(el('span', 'why', why));
    /* `review` starts a pane on a detached tree at the PR's head, with the review
       skill typed, or the repo's own `review_prompt` when it set one. A second
       press lands on the review already running. The number below is what the row
       leaves out, for a branch name, a `gh` command or a reply. */
    a.oncontextmenu = (ev) => openMenu(ev, [
      ['review', null, () => void startReview(r.number)],
      copyRow('copy PR number', String(r.number)),
    ]);
    return a;
  };

  // Bounded like the PR pane's, and for the same reason `QUEUE_MAX` gives: the
  // head above still counts every one.
  for (const r of rows.slice(0, QUEUE_MAX)) list.appendChild(rowFor(r, false));
  if (!rows.length) {
    list.appendChild(quietState({ glyph: GLYPH.inbox, title: narrow ? 'Nothing asked of you' : 'Nothing to review' }));
  }

  // Blocked on conflicts or red checks: waiting on their author, not on you.
  // Sunk rather than dropped, because sometimes you still want to look — but
  // folded, so they do not pad the queue you actually work from.
  if (blocked.length) {
    const t = el('button', 'rvfold');
    t.setAttribute('aria-expanded', String(showBlockedReviews));
    t.appendChild(caret());
    t.appendChild(el('span', null, `${blocked.length} not reviewable`));
    t.title = blocked.map((r) => `#${r.number} — ${r.blockers.join(', ')}`).join('\n');
    t.onclick = () => { showBlockedReviews = !showBlockedReviews; renderReviews(); };
    list.appendChild(t);
    if (showBlockedReviews) {
      for (const r of blocked.slice(0, QUEUE_MAX)) list.appendChild(rowFor(r, true));
    }
  }
  if (late) arrive(list);
}

export { renderReviews as render };
