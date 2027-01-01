// What a session's row says: its name, its state in words, and its dot.
//
// **Nothing is imported here and nothing is remembered**, because two pages draw a row:
// this desktop's rail and the phone (`phone/js/list.js`). The phone has no snapshot, only
// the rows `session_list.rs` sends, so a row's project comes along as `of`. `core.js`
// binds that to the session's own checkout for every pane here.

/** What these read of a session, which is all a phone is sent.
 *  @typedef {Pick<import('../snapshot').SessionView, 'workspace' | 'title' | 'name' | 'state' | 'killed'
 *    | 'asleep' | 'queue' | 'refine' | 'review' | 'pass' | 'prs' | 'prs_unlinked'>} Row */
/** @typedef {Pick<import('../snapshot').PrView, 'number' | 'title' | 'url' | 'workspace' | 'session'
 *    | 'mergeable' | 'checks' | 'is_draft'>} Pr */
/** The PRs of the session's own project.
 *  @typedef {{ prs?: Pr[], prs_ended?: import('../snapshot').EndedPrView[] }} Prs */

/** Owed a resume you start: killed by a signal orchd did not send, or put to sleep
 *  for a fold or for being idle. Its row stays among the live ones, and the centre
 *  pane offers Resume rather than a terminal. */
export const isStopped = (/** @type {Row} */ s) =>
  (!!s.killed || s.asleep) && (s.state.state === 'archived' || s.state.state === 'exited');

export const isArchived = (/** @type {Row} */ s) =>
  (s.state.state === 'archived' || s.state.state === 'exited') && !s.killed && !s.asleep;

/** `spawn::PENDING_WORKTREE`: the workspace a worktree session sits in until
 *  `SessionStart` reports the name Claude Code gave it. */
const PENDING_WORKTREE = '\u2026creating';

/** A worktree Claude Code has not named yet (§2): the daemon knows the session
 *  before it knows where it lives. */
export const pending = (/** @type {Row} */ s) => s.workspace === PENDING_WORKTREE;

/** What the row calls itself.
 *
 *  In order of how much it tells you: the PR a pass is working on, the
 *  name Claude Code gave the conversation, then the workspace it sits in. The
 *  workspace is last because it is the coarsest — a worktree holds one session at a
 *  time, so its name says where, not which conversation.
 *
 *  The placeholder workspace id is the daemon's own bookkeeping, so a worktree
 *  still being cut says what is happening instead. */
export function rowName(/** @type {Row} */ s, /** @type {Prs} */ of) {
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
    const pr = (of.prs || []).find((p) => p.number === s.pass?.pr);
    const called = s.name || pr?.title;
    const label = s.pass.command === 'review' ? `Review #${s.pass.pr}` : `#${s.pass.pr}`;
    return called ? `${label} ${called}` : label;
  }
  return s.title || s.workspace || '';
}

/** The PR a row's words are about, if they are about one: a session parked on
 *  its PR, or one asleep with a PR. Asleep, the PR is the news, and the moon
 *  dot already says it sleeps. */
export function wordsPr(/** @type {Row} */ s, /** @type {Prs} */ of) {
  return handedToPr(s, of) || (s.asleep && isStopped(s) ? prOf(s, of) || endedOf(s, of) : null);
}

/** A session whose refinement waits on you: the agent sits in `orch wait` and questions
 *  are open (`web/js/refine.js`). Claude Code ends the turn while that wait runs in
 *  the background, so without this the rail read "idle" for an agent that
 *  is blocked on you — and "working" before the wait moved to the background. */
export function refineWaiting(/** @type {Row} */ s) {
  return !!(s.queue.waiting && s.refine && !s.refine.finished && s.refine.open > 0);
}

/** The same for a walkthrough: a question is open on its Review tab, or the review is
 *  done and waits for you to read it. */
export function reviewWaiting(/** @type {Row} */ s) {
  return !!(s.queue.waiting && s.review && (s.review.open > 0 || s.review.ready));
}

/** What a session is doing, in the rail's words.
 *
 *  **Short by default, because the name is what you scan.** The state sits on the
 *  name's line and every word of it is width the name loses, so the rail says
 *  `question`, not `asked a question`, and a PR that is merely open or waiting on
 *  its checks is just its number: the ring already says PR, and only a state you
 *  act on earns words. `full` is the sentence, for the tooltip. */
export function stateLabel(/** @type {Row} */ s, /** @type {Prs} */ of, full = false) {
  if (refineWaiting(s)) return `refine · ${s.refine?.open} open`;
  if (reviewWaiting(s)) return !full ? 'question' : s.review?.open ? 'asked a question' : 'the review is ready for you';
  const handed = wordsPr(s, of);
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
export function dotClass(/** @type {Row} */ s, /** @type {Prs} */ of) {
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
  const parked = handedToPr(s, of);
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

export function stateClass(/** @type {Row} */ s, /** @type {Prs} */ of) {
  const k = s.state.state;
  if (refineWaiting(s) || reviewWaiting(s)) return 'blocked';
  if (k === 'build_failing' || k === 'error') return 'build';
  // Killed is the error colour; sleeping is not an error, so it takes none.
  if (isStopped(s)) return s.killed ? 'build' : '';
  // The same severity the dot takes, so the words and the dot cannot disagree.
  const parked = handedToPr(s, of);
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

/** What a PR is doing, in the two or three words a row has space for. */
export function prState(/** @type {Pr | import('../snapshot').EndedPrView | import('../snapshot').SessionPr} */ p) {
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

/** The PR a session's work belongs to, whether by branch or by its pass. */
export function prOf(/** @type {Row} */ s, /** @type {Prs} */ of) {
  /* **The session's own checkout, not the one you are looking at.** `snap` is the
     active checkout and the rail draws rows for every open one, so reading it here
     meant a workspace id that exists in two checkouts — `main` does, always — took
     the other checkout's PR. It was wrong before this too, through
     `prForWorkspace`; the ring makes it visible on far more rows, so it is fixed
     rather than inherited. */
  if (s.pass) {
    return (of.prs || []).find((p) => p.number === s.pass?.pr) || null;
  }
  /* **The session's own PRs, the worst of them, when it has any.** Matched by
     workspace, an agent that cut a second branch lost its open PR the moment the
     tree moved on, and the rail fell back to whichever had merged. The workspace
     rule stays for a session the daemon has not credited with a PR yet. */
  if (s.prs.length) {
    const open = s.prs.map((k) => (of.prs || []).find((p) => p.number === k.number));
    return open.filter((p) => !!p).sort((a, b) => prRank(a) - prRank(b))[0] || null;
  }
  // Not one you took off: "unlink all" left `prs` empty, and this fallback drew
  // the workspace's PR straight back onto the row.
  return (of.prs || [])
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
export function endedOf(/** @type {Row} */ s, /** @type {Prs} */ of) {
  // The session's own checkout, for the reason `prOf` gives.
  const ended = of.prs_ended || [];
  if (s.pass) return ended.find((p) => p.number === s.pass?.pr) || null;
  if (s.prs.length) {
    // The newest that ended, from the ended list or the session's own memory of it.
    for (const k of [...s.prs].reverse()) {
      if ((of.prs || []).some((p) => p.number === k.number)) continue;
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
export function hasPr(/** @type {Row} */ s, /** @type {Prs} */ of) {
  return !!(prOf(s, of) || endedOf(s, of));
}

/** The whole class list for a session's dot, wherever it is drawn.
 *
 *  **One function rather than a spelling each.** The rail row and the context bar
 *  both paint a dot from `dotClass`, and the two had drifted: the bar wrote
 *  `'dot ' + dotClass(s, of)` and so missed the ring entirely, while the CSS that
 *  colours these states was scoped to the rail and so missed the bar. `.sdot` is
 *  what says "this dot speaks `dotClass`'s vocabulary" — the PR pane and the
 *  review queue use the same class names for different things.
 */
export function sessionDot(/** @type {Row} */ s, /** @type {Prs} */ of) {
  return `dot sdot ${dotClass(s, of)}${hasPr(s, of) ? ' ring' : ''}`;
}

/** Stopped at something only an answer in its pane moves: the daemon's
 *  `TurnReason::awaits_an_answer`. A line typed there would be taken as the answer. */
export const awaitsAnswer = (/** @type {Row} */ s) =>
  s.state.state === 'your_turn'
  && (s.state.reason === 'asked_a_question' || s.state.reason === 'needs_permission' || s.state.reason === 'needs_sign_in');

/** A stopped session whose work sits on a PR is not waiting on you *here* — the
 *  next move is on the PR, and the PR's own state is the useful thing to show.
 *  A question or a permission prompt is still about this session, so those keep
 *  the amber and their own words. */
export function handedToPr(/** @type {Row} */ s, /** @type {Prs} */ of) {
  if (s.state.state !== 'your_turn') return null;
  if (awaitsAnswer(s)) return null;
  return prOf(s, of) || endedOf(s, of);
}

/** Where a PR sorts when one has to speak for several: the worst first, in the
 *  order the dot paints them. */
function prRank(/** @type {Pr} */ p) {
  if (p.mergeable === 'CONFLICTING' || p.checks === 'failing') return 0;
  if (p.checks === 'pending') return 1;
  if (p.is_draft) return 3;
  return 2;
}
