use anyhow::{bail, Context as _, Result};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use tokio::sync::{broadcast, Notify, RwLock};
use uuid::Uuid;

use crate::config::Config;
use crate::git;
use crate::model::*;
use crate::pty::pid_alive;

/// The one refusal for a session id nothing knows.
///
/// **A function because it was eighteen copies of one sentence** — seventeen in
/// `api.rs` and one in `relocate.rs` — and the `orch` CLI and the SPA both match on
/// what it says. Not an axum extractor, which is the shape this looks like it wants
/// and is not: the handlers differ in whether they take the read lock or the write
/// one, and nearly all of them hold the guard across the work that follows, so an
/// extractor could only prove the id exists and leave every caller to look it up
/// again under its own lock.
pub fn no_such_session(id: SessionId) -> anyhow::Error {
    crate::model::Refusal::Missing(format!("no such session {id}")).into()
}

#[derive(Debug, Clone, Serialize, Default)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct Repos {
    /// Where PRs are opened, e.g. `acme/monorepo`.
    pub upstream: Option<String>,
    /// Where branches are pushed, e.g. `you/monorepo` (§6's fork flow).
    pub fork: Option<String>,
}

/// What [`AppState::pr_head`] found about a PR's head.
#[derive(Debug, Default, Clone)]
pub struct PrHead {
    /// Why the local branch named like the head is not this PR's, if it is not.
    pub refusal: Option<String>,
    /// The remote the head repository is, to fetch a missing branch from.
    pub from: Option<String>,
}

/// A run's session has ended.
///
/// Published by [`crate::spawn::watch_session_exit`], which owns the only
/// `pty.wait()` and is therefore the one place a run's end is learned.
#[derive(Debug, Clone)]
pub struct RunExit {
    pub session: SessionId,
    /// What the session was. The command decides who is owed the news.
    pub pass: Pass,
}

/* **Who settles a finished run, told rather than known.**

`spawn` owns the pty, so it is where an exit is learned — and it used to settle
the run itself, by name: `fix_pr::settle`, `fix_pr::start`, and `triage`'s
predicates. That is why `spawn` imported the two modules that call `spawn_run` to
start a run in the first place, and it is the last mutual pair the module ratchet
held.

Inverted here rather than hooked onto `RunSpec`, which is the obvious shape and is
wrong: `RunSpec` is neither persisted nor in `spawn::Carried`, and `auto_resume`
rebuilds a run's session from its `Pass` alone — so a fix run resumed after a
restart would have no hook left and would never settle. This is installed once per
process by the composition root (`orchd_serve::start`), which already wires the
pollers, so a resume finds it exactly as the first spawn did.

A plain `fn` returning a boxed future rather than a channel, so the call keeps its
place in the exit sequence: `settle` used to run before `release_main` and the
hand-off after, and a queue would have made both "some time later". */
pub type RunObserver =
    fn(Arc<AppState>, RunExit) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// How long `notify` waits before the records reach disk.
///
/// A second: long enough that a burst of hooks is one write, short enough that a
/// crash costs a second of bookkeeping rather than a conversation. Nothing waits
/// on it — the snapshot goes out immediately either way.
const PERSIST_COALESCE: std::time::Duration = std::time::Duration::from_secs(1);

pub struct AppState {
    /// The config as it was read at start. The fields [`Settings::needs_restart`]
    /// names are read from here, because the running daemon is built on them.
    ///
    /// [`Settings::needs_restart`]: crate::config::Settings::needs_restart
    pub cfg: Config,
    /// The settings as last saved, which the rest are read from through
    /// [`AppState::settings`] so a save applies them without a restart.
    ///
    /// A `std` lock, because every reader clones and lets go: nothing holds it
    /// across an await.
    settings: std::sync::RwLock<crate::config::Settings>,
    pub repos: Repos,
    /// The story link the tracker implies, set once at boot when it can be
    /// found ([`crate::story`]). [`AppState::story_link`] reads it after Settings.
    pub story_default: std::sync::OnceLock<crate::config::StoryLink>,
    /// Random per-start token embedded in the served SPA and required on the
    /// WebSocket and every mutating endpoint (§12).
    pub token: String,
    /// Named resources currently held by a run (§7 rule 2), taken through
    /// [`AppState::try_claim`] and given back by the [`Claim`]'s `Drop`.
    ///
    /// A `std` mutex beside `inner` rather than a field inside it, because a `Drop`
    /// cannot await. When this lived in `inner` the release was a spawned task, and
    /// a claim taken straight after a `?` returned was refused as still held: the
    /// lock lagged its own guard by one scheduler hop. Never held across an await,
    /// so a blocking lock is the right one.
    pub locks_held: std::sync::Mutex<HashSet<String>>,
    /// A record write is already scheduled; see [`Self::persist_soon`].
    persist_pending: std::sync::atomic::AtomicBool,
    /// One writer at a time. `persist_soon` clears `persist_pending` *before* the
    /// write (so a change arriving during it schedules another flush rather than
    /// being lost), which means two flushes can overlap — and two writers of the
    /// same file are two chances to leave the older snapshot on disk. Serialised
    /// here rather than by trying to make the flag do both jobs.
    persist_writing: tokio::sync::Mutex<()>,
    /// Which sessions the last written `sessions.json` knows about; see
    /// [`Self::persist_when_due`].
    persisted_ids: std::sync::atomic::AtomicU64,
    /// Who to tell when a run's session ends. See [`RunObserver`].
    ///
    /// Empty in a unit test, and that is the degradation on purpose: a test that
    /// spawns a session is not testing what a fix run's exit means.
    run_observer: std::sync::OnceLock<RunObserver>,
    pub inner: RwLock<Inner>,
    /// Held for the length of a swap, so two of them cannot interleave.
    ///
    /// Not a nicety. A swap chooses *who travels* from a snapshot of session state
    /// — by branch, before anything moves — and a relocation already in flight is
    /// mutating exactly that: the conversation is killed, its record is rebuilt
    /// under the same id, and for the moment in between it matches neither tree.
    /// A second swap taken in that window finds nobody to carry and moves a branch
    /// on its own, and the conversation lands in a checkout its branch has already
    /// left. Reproduced by pressing the button twice: two swaps eleven seconds
    /// apart cancelled each other's branches out and left the session in main with
    /// its branch back in the worktree.
    ///
    /// One flag rather than one per workspace, because every swap involves main:
    /// two of them are never independent.
    ///
    /// **Private, and [`AppState::move_main`] is the only way to it.** Six paths
    /// move main's branch, each took this by hand, and one did not: a swap and an
    /// `open PR` could each move main at once. Every function that moves the
    /// branch now asks for the [`MainMove`] this hands out, so forgetting the lock
    /// is a compile error rather than a race found later.
    swapping: tokio::sync::Mutex<()>,
    /// Main is going back to its base, and nobody may claim it until it is there.
    ///
    /// **The move lock alone could not say so.** `park_main` decides main is
    /// empty, takes [`AppState::move_main`] and then runs git for a while; a
    /// session pressed into main in that window claims it through `claim_main`,
    /// which never took the move lock — so the park switched main under an agent
    /// that had just started. Set by [`AppState::reserve_main_for_park`] in the
    /// same critical section as the check, read by `claim_main` under that lock.
    parking_main: std::sync::atomic::AtomicBool,
    /// Fired when a park lets go of main, so a claim that arrived during it can go
    /// on rather than be refused. See `claim_main`.
    park_done: tokio::sync::Notify,
    /// Sessions that have claimed main and are still starting: between the claim
    /// and the record their spawn inserts, which is the time `mise env` takes.
    /// Held by [`StartingInMain`], which `claim_main` hands back.
    starting_in_main: std::sync::Mutex<HashSet<SessionId>>,
    /// Held for the length of a reconcile sweep, so two of them cannot overlap.
    ///
    /// One sweep is seven git runs per workspace and there are as many workspaces
    /// as you keep worktrees — 447 child processes over 64 of them on the machine
    /// this was measured on. Two sweeps at once is that twice, for an answer that
    /// is the same both times, and the second one is pure contention with the
    /// first. It became possible the moment the boot sweep stopped blocking
    /// `start`: the PR poller reconciles on its own first tick, which is
    /// immediately, so boot and poll now race by construction.
    ///
    /// `try_lock`, never `lock`: a sweep that arrives while one is running has
    /// nothing to add, so it is dropped rather than queued behind a job whose
    /// result it would only overwrite with the same numbers.
    pub sweeping: tokio::sync::Mutex<()>,
    /// Held across a `git worktree add`, so two of the daemon's own never overlap.
    ///
    /// **`git worktree add -b <branch> <remote-ref>` writes `.git/config`** — the
    /// upstream tracking for the new branch — and git takes `.git/config.lock`
    /// to do it and **does not retry**. A second add landing inside that window
    /// fails outright with `could not lock config file .git/config: File exists`,
    /// and the create fails with it.
    ///
    /// Nothing made two of them overlap until the spare pool did. It cuts a tree
    /// in the background at boot, so a create arriving in the first seconds of a
    /// daemon's life now races it by construction — which is exactly what
    /// `mise run app-check` does, and it took `bundle` red on one run of a commit
    /// while passing on another run of the same one.
    ///
    /// `lock`, not `try_lock`, unlike [`Self::sweeping`]: a create that arrives
    /// while another is running still has to happen, so it queues. The wait it can
    /// inherit is a whole cut — about 4.7 seconds on the monorepo — and that is
    /// the price of the pool being allowed to work in the background at all.
    pub cutting: tokio::sync::Mutex<()>,
    /// Held for the whole of a spare's cut, from the name to the pool entry.
    ///
    /// **What a claim waits on when the pool is empty** (#73). [`Self::cutting`]
    /// is not that: the spare enters the pool after the cut lets go of it, so a
    /// claim that waited there could still find the pool empty and cut a second
    /// tree, queued behind the first, while the first sat unused.
    pub spare_cut: tokio::sync::Mutex<()>,
    /// How many overlap and stack comparisons run at once, daemon-wide (#74).
    /// See `refresh_overlaps`.
    pub comparing: tokio::sync::Semaphore,
    /// Set the moment shutdown begins.
    ///
    /// A session's exit watcher cannot otherwise tell "you closed this pane" from
    /// "the app is going down", and the two want opposite things: closing the last
    /// session in main parks the checkout back on its base branch, while a restart
    /// must leave it exactly where auto-resume will expect to find it.
    pub shutting_down: std::sync::atomic::AtomicBool,
    /// Set once [`Self::restore_sessions`] has the previous run's records in
    /// memory. Until then the session map is empty because nothing was read yet,
    /// not because there are no sessions, and a `persist` writes that `[]` over the
    /// file boot is about to load. Any `notify` before the load does that, and the
    /// agent probe did, on every start where it beat the upstream fetch.
    pub restored: std::sync::atomic::AtomicBool,
    /// Sessions auto-resume is going to bring back and has not reached yet (#33).
    ///
    /// **A session waiting its turn is not live, and `was_live` is read off live
    /// state.** Auto-resume spawns one at a time with a stagger, so for the first
    /// ten seconds of a start most of the set has no process — and a shutdown in
    /// that window wrote `was_live: false` for every one of them, which is the flag
    /// the *next* start filters on. One quit during the window, and the rail opened
    /// with fewer sessions; three restarts in thirty seconds, which is what an
    /// in-app update does, and it opened with none. The records and the transcripts
    /// were never touched — only the one bit that says "bring this back".
    ///
    /// So the intent outlives the state: an id is in here from the moment
    /// auto-resume decides to resume it until its spawn has answered, and
    /// [`AppState::session_records`] writes `was_live: true` for anything still in
    /// it. A failed spawn stays in — the next start should try again rather than
    /// forget the session, and the pre-filters have already dropped the ones no
    /// start can fix (a `cwd` that is gone, a conversation with no turn).
    ///
    /// **Any spawn or exit of the session ends the intent**, not only auto-resume's
    /// own success — see [`AppState::resume_settled`]. Once something else has
    /// started or stopped it, the session's own state is the truth, and an id left
    /// in here forced `true` over it for the life of the process.
    pub pending_resume: std::sync::Mutex<std::collections::HashSet<SessionId>>,
    /// True while auto-resume is still working through `pending_resume`.
    ///
    /// Which session holds main is only in memory, so until auto-resume reaches the
    /// session that was in main, main reads as empty — and "open in main", a fix-pr
    /// worktree or a new session in main could take it, moving the branch that
    /// session is about to come back to. So a pending session in main holds main
    /// while this is set. Cleared when auto-resume is done, so a resume that failed
    /// does not hold main for the life of the process.
    pub auto_resuming: std::sync::atomic::AtomicBool,
    /// The file pane's preview tokens, keyed by token. For the life of the process:
    /// one per page, so the map grows by the pages somebody previewed and no more.
    pub previews: std::sync::Mutex<HashMap<String, PreviewGrant>>,
    /// Fan-out of state snapshots to connected SPAs.
    pub events: broadcast::Sender<String>,
    /// How the SPA should draw its top bar.
    ///
    /// Fixed at startup rather than set when the window attaches: the webview
    /// begins loading the instant it is built, so a chrome decided afterwards
    /// would race the very first paint and lose, intermittently.
    pub chrome: crate::window::Chrome,
    /// Pulsed whenever an interaction is answered. Every waiting long poll wakes
    /// and re-checks its own question; there are only ever a handful of waiters,
    /// and one notify beats a channel per question.
    pub answered: Arc<Notify>,
    /// Pulsed whenever a Send, or an item sent at once, makes something waiting for
    /// an agent. Every open `orch wait` wakes and looks at its own queue, the same
    /// shape as [`Self::answered`].
    pub queue_sent: Arc<Notify>,
    /// How many `orch wait` calls each session has open right now. Memory only: a
    /// wait is a live connection, and a restart has ended every one.
    ///
    /// **A plain mutex, outside `inner`, so a dropped wait can count itself out
    /// synchronously.** It lived in `inner`, and the guard's `Drop` spawned a task
    /// to take the async lock: in the full suite that decrement sometimes never ran,
    /// and a session read as waiting forever. A drop cannot await, so the counter
    /// it changes must not need to.
    pub queue_waiting: std::sync::Mutex<HashMap<SessionId, u32>>,
    /// Pulsed by the refresh button to make the review poller fetch now rather
    /// than wait out the rest of its period.
    pub review_refresh: Arc<Notify>,
    /// The same, for the PR poller.
    pub pr_refresh: Arc<Notify>,
}

/// One poller's progress, as the page's refresh button and "as of" age read it.
#[derive(Debug, Default)]
pub struct Poll {
    /// Bumped once per completed poll, success or not, so the refresh button
    /// can spin until the fetch its click triggered has landed rather than until
    /// the next unrelated re-render.
    pub landed: u64,
    /// A fetch is in flight right now. `landed` says one finished, which is what
    /// stops the spinner; this is what starts it when nobody pressed the button.
    pub running: bool,
    /// What the pane's "as of" age counts from.
    pub fetched: Option<SystemTime>,
}

impl Poll {
    pub fn land(&mut self) {
        self.landed = self.landed.wrapping_add(1);
        self.running = false;
    }

    fn age_ms(&self, now: SystemTime) -> Option<u64> {
        self.fetched
            .and_then(|t| now.duration_since(t).ok().map(|d| d.as_millis() as u64))
    }
}

/// How many changed files a workspace reports before the pane starts counting
/// instead of listing.
///
/// Not a display preference — a bound on the snapshot. `changed` is cloned per
/// workspace into every snapshot and `notify` builds one per tool call (
/// `post_tool_use` calls it once per call), so the list's length is multiplied by
/// the busiest loop in the daemon. Measured at ~155-200 bytes a file: 500 costs
/// about 80 KB, 5,000 costs 0.8 MB, and the second number is what an agent that
/// wiped a repository actually produced — several times a second, which took the
/// whole app down.
///
/// Well past what anyone reads down. The number exists so the *pane* stays useful
/// on a big branch, not so the list stays complete.
pub const CHANGED_CAP: usize = 500;

/// What one pass of git said about a tree, carried off the blocking thread.
///
/// A struct rather than a seven-wide tuple: every field here is `Option`, several
/// are numbers, and `(_, _, _, Some(x), _, _)` at the far end is how the wrong
/// two get swapped without anything failing to compile.
struct Measured {
    divergence: Option<(u32, u32)>,
    rebasing: bool,
    branch: Option<String>,
    unpushed: Option<u32>,
    base: Option<String>,
    changed: Option<(Vec<crate::model::DiffFile>, u32)>,
}

#[derive(Default)]
pub struct Inner {
    pub workspaces: HashMap<WorkspaceId, Workspace>,
    pub sessions: HashMap<SessionId, Session>,
    pub prs: Vec<crate::forge::Pr>,
    /// PRs the poll used to report and no longer does, with what became of each.
    ///
    /// **Memory only, and deliberately.** It is a note about the session you are
    /// looking at right now — "that merged, the worktree can go" — and after a
    /// restart the PR is simply gone, which is what every build before this did.
    /// Persisting it would mean deciding when a merged PR stops being news, and
    /// nothing in the product can answer that.
    ///
    /// Newest first, capped: see `remember_ended`.
    pub prs_ended: Vec<crate::forge::EndedPr>,
    /// When a workspace last gave a branch away ([`AppState::forget_branch`]), so a
    /// `reconcile` that read the tree before that cannot hand it back.
    pub released: HashMap<(WorkspaceId, String), std::time::Instant>,
    /// PRs that have left the open poll and have not said what became of them.
    ///
    /// `(number, head_ref)`. **Asked again on every poll while the branch is still
    /// a workspace's**, which is what bounds it: the question only matters for a
    /// PR that still has a row, and the entry goes when the worktree does. Asking
    /// exactly once instead was the first shape and it loses the answer — a search
    /// that lags by one tick, or any poll between the disappearance and the merge,
    /// spends the only attempt.
    pub pending_outcome: Vec<(u64, String)>,
    /// Files two workspaces both changed, one entry per pair and file
    /// ([`crate::overlap`]). Rebuilt for a workspace each time it reconciles, so a
    /// pair is fresh whenever either side moved. Memory only: every reconcile
    /// after a restart measures it again.
    pub overlaps: Vec<crate::overlap::Pair>,
    /// Pairs of workspaces where one branch is built on the other, keyed like the
    /// overlaps, ordered by id ([`crate::overlap::stack_of`]). Their overlap is a
    /// restack, not a conflict to settle. Memory only, like the overlaps.
    pub stacks: HashMap<(String, String), crate::overlap::Stack>,
    /// Pairs that share files and are **not** a stack, with both heads they were
    /// asked at: `[a, b]`, keyed like [`Self::stacks`].
    ///
    /// **The no is kept as well as the yes** (#74). Only a stack was remembered, so
    /// every reconcile of either side asked `stack_of` again of each pair that
    /// shared a file and was not one, `git cherry` and all. On a checkout with
    /// twenty worktrees that was a thousand slow git calls a minute, the same pair
    /// asked from both sides in the same second, and a cut that took ten times as
    /// long. Asked again only when a head moves. Memory only.
    ///
    /// **Not the upstream**, though `stack_of` reads it, because a moving upstream
    /// does not turn a no into a yes: what it adds can only take commits *out* of
    /// a stack (a lower branch that landed is not one to sit on). And the upstream
    /// moves on every fetch of a busy repo, so keying on it put back the very peak
    /// the report measured after each fetch, where a branch far behind pays 25 to 40
    /// seconds of `git cherry` a pair.
    pub not_stacked: HashMap<(String, String), [String; 2]>,
    /// The files git cannot merge between a workspace and the upstream ref, with
    /// what its tree measured when that was asked ([`UpstreamStamp`]). Only for a
    /// workspace somebody works in that is behind. Memory only, like the overlaps.
    pub upstream_conflicts: HashMap<String, (UpstreamStamp, Vec<String>)>,
    /// The lower head each upper workspace was last restacked onto by itself,
    /// or tried: one attempt per head (`AppState::restack_when_safe`).
    pub restack_tried: HashMap<String, String>,
    /// Workspaces a stack rebase is working through right now, which the
    /// one-branch restack leaves alone until it is done.
    pub stack_rebasing: HashSet<String>,
    /// Which branch of a pair is the lower one, by branch names in order:
    /// remembered across restarts (`store::StackDirection`), because once both
    /// branches have moved past their shared commit git cannot tell again.
    /// `None` until read at the first refresh.
    pub stack_dirs: Option<HashMap<(String, String), String>>,
    /// Branches stacked on a PR that just merged, waiting to be moved onto the
    /// base (`AppState::restack_after_merge`).
    pub merged_under: Vec<crate::model::MergedUnder>,
    /// PRs whose head is **not** the local branch of the same name, with why —
    /// `git::HeadCheck::refusal` as the last PR poll found it, and kept in step by
    /// every fresh read ([`AppState::pr_head`]).
    ///
    /// A cache for the snapshot only, which cannot run git: it maps each PR row to
    /// a tree and a session by head ref, and a same-named branch of somebody
    /// else's is neither. Every flow that acts on a PR asks fresh instead.
    pub foreign_heads: HashMap<u64, String>,
    /// Your own GitHub login, from the PR poll's `viewer { login }`. The vendored
    /// prompts take it as `{{LOGIN}}`.
    pub viewer: Option<String>,
    /// Last poll failure. A broken poller must read as broken, never as "no
    /// open PRs".
    pub pr_error: Option<String>,
    /// What the agent said on its way out, when a session died before it could
    /// have a turn and we did not stop it.
    ///
    /// **Board-level rather than on the row, because the row is deleted.** A
    /// turnless session is forgotten by design — `spawn::watch_session_exit` says
    /// why — so a notice hung on it would go with it, which is exactly the silence
    /// this exists to end: a `claude` that cannot start takes the pane, the row and
    /// the worktree with it and leaves nothing on screen at all. It is state rather
    /// than an event because it is one: a binary that will not run will not run for
    /// the next press either, until somebody fixes the machine. Cleared by the
    /// first session that reaches a turn.
    pub agent_error: Option<String>,
    /// The agents this checkout's `PATH` has, in [`crate::agent::Agent::ALL`]'s
    /// order. Claude Code alone until the boot probe answers, which is what the
    /// board offered before there was a choice.
    pub agents: Vec<crate::agent::Agent>,
    /// The agent a new session gets when nobody names one: the one named last.
    /// Persisted ([`crate::store::save_last_agent`]), so a restart keeps it.
    pub last_agent: crate::agent::Agent,
    /// What the boot preflight found — see [`crate::machine::check`].
    ///
    /// Set once, by the caller that ran the check, and never changed: every one of
    /// these is a fact about the machine that a running daemon cannot fix. Here
    /// rather than in `AppState::new`'s signature because it is not what a daemon
    /// is *built* from — the check runs before the state exists, and a fourth
    /// constructor argument would be threaded through every test that makes one.
    pub machine: Vec<crate::machine::Warning>,
    /// The open-PR poll's progress, for the refresh button and the pane's age.
    pub pr_poll: Poll,
    pub token_source: Option<crate::forge::TokenSource>,
    pub reviews: crate::reviews::ReviewState,
    /// The review queue's poll, the same three facts as `pr_poll`.
    pub reviews_poll: Poll,
    /// Files rewritten through the diff editor, and which sessions have been
    /// told. Conflict detection on save protects you from the agent; this is
    /// the other direction, which is the one that loses work silently.
    pub human_edits: HashMap<PathBuf, HumanEdit>,
    pub automation: Durable<crate::model::AutomationStore>,
    /// The worktree cut in flight, and what its scripts are saying. Cleared to
    /// `running: false` when they finish, and left there — the last create's output
    /// is what the pane shows while the session it belongs to boots.
    pub create_run: Option<crate::model::CreateRun>,
    /// A newer GitHub release than the running build, if the update poller has
    /// found one. Surfaced to the SPA as a dismissible nudge, with a button when
    /// mise is what installed us.
    pub update: Option<crate::model::UpdateInfo>,
    /// The app's own upgrade, while it runs and after it ends. The sibling of
    /// `upgrade_run`, kept apart from it because both can be in flight at once and
    /// a shared slot would let one report the other's outcome.
    pub self_upgrade_run: Option<crate::model::UpgradeRun>,
    /// A newer Claude Code than the one installed, if the agent poller has found
    /// one. Unlike `update` this one is actionable in place: upgrading cannot
    /// disturb a running session, so the SPA offers a button rather than a link.
    pub agent_update: Option<crate::model::AgentUpdate>,
    /// An agent upgrade in flight, or the failure one left behind. Deliberately
    /// not a workspace process — see `update::UpgradeRun`.
    pub upgrade_run: Option<crate::model::UpgradeRun>,
    /// Workspaces the spare pool is holding: cut, based and waiting for the next
    /// unnamed create. See [`crate::spare`].
    ///
    /// **In `Inner` so that taking one is atomic with everything else the write
    /// lock protects.** A claim reads the id and removes it in a single critical
    /// section, because the thing that used to refuse a second claimant was `git
    /// worktree add` failing on an existing path — and a claim does no git at all.
    pub spare: Durable<crate::store::SpareStore>,
    /// What each session has staged and sent ([`crate::queue`]), keyed by session id.
    ///
    /// **Here rather than on the session**, because a resume rebuilds the session
    /// record from `spawn::Carried` and would drop it; a map keyed by the id a
    /// resume keeps survives that with nothing to carry. Changed only through
    /// [`Inner::with_queue`], which writes the session's file. A session with
    /// nothing queued has no entry.
    pub queues: Durable<HashMap<SessionId, crate::queue::Queue>>,
    /// Each session's grill ([`crate::grill`]), keyed like [`Self::queues`] and for
    /// the same reason. Changed only through [`Inner::with_grill`].
    pub grills: Durable<HashMap<SessionId, crate::grill::Board>>,
    /// A grill the page started whose round 1 the agent has not written yet, by its
    /// topic. Cleared by `orch grill new`. **In memory only**: a restart forgets it,
    /// which costs the spinner and nothing else, because the skill line is already
    /// in the agent's hands. Without it the tab had nothing to show for the minute
    /// the agent spends reading, and a second click started a second grill.
    pub grill_starts: HashMap<SessionId, String>,
    /// The page each session shows on its Preview tab ([`crate::shown`]), relative
    /// to its directory. Changed only through [`Inner::show_page`].
    pub shown: Durable<HashMap<SessionId, crate::shown::Shown>>,
    /// Conversations in this checkout's directories that the daemon did not start.
    /// See [`crate::store::ExternalConversation`].
    ///
    /// Polled rather than derived, because the answer is a `read_dir` per
    /// workspace and a snapshot is built for every hook, every keystroke's worth of
    /// state change and every notify. `store::find_transcript` records what one
    /// such scan per session per snapshot would cost: a scan a second, forever.
    pub external: Vec<crate::store::ExternalConversation>,
}

/// Proof that the holder has the one lock every move of main's branch takes.
///
/// Only [`AppState::move_main`] makes one. The runtime's movers of main take it by
/// reference — `carry::move_out` and `move_out_carrying`, `carry::move_back`,
/// `carry::switch_main_to_pr` and `relocate`'s `undo_swap` — so a new path into any
/// of them without the lock does not compile. Every mover lives in `carry` or
/// `relocate`, so those two files are where to look for the next one. **The git
/// functions underneath are not covered**: they live in `orchd-base`, below this
/// type, and are called directly only by the swap and `park_main`, which take the
/// guard themselves. A new caller of those is the one case this cannot catch.
/// Given back on drop.
pub struct MainMove<'a> {
    _held: tokio::sync::MutexGuard<'a, ()>,
}

/// A session that has claimed main and is still starting, until its spawn returns.
///
/// **Marked, not inferred.** "Claimed, with no record yet" was the first reading
/// of this, and it missed a resume: a resume keeps its id, so the stopped record
/// is still there while it starts, and the window stayed open for exactly the
/// sessions most likely to come back into main. A guard the claim hands back is
/// the one thing that knows a start is in progress, and dropping it — the spawn
/// returning, failed or not — is the one thing that ends it.
pub struct StartingInMain<'a> {
    app: &'a AppState,
    session: SessionId,
}

impl std::fmt::Debug for StartingInMain<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("StartingInMain")
            .field(&self.session)
            .finish()
    }
}

impl Drop for StartingInMain<'_> {
    fn drop(&mut self) {
        self.app
            .starting_in_main
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.session);
    }
}

/// Main reserved for a park. See [`AppState::reserve_main_for_park`].
pub struct ParkReservation<'a> {
    app: &'a AppState,
}

impl Drop for ParkReservation<'_> {
    fn drop(&mut self) {
        self.app
            .parking_main
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.app.park_done.notify_waiters();
    }
}

/// Who is in a workspace. See [`AppState::occupancy`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Occupancy {
    /// Sessions that occupy it now ([`occupies`]), oldest first.
    pub live: Vec<SessionId>,
    /// A session coming back, which holds its tree as much: see
    /// [`AppState::waiting`].
    pub waiting: Option<SessionId>,
}

impl Occupancy {
    /// Whoever a refusal should name: the oldest live session, else the one
    /// coming back.
    pub fn holder(&self) -> Option<SessionId> {
        self.live.first().copied().or(self.waiting)
    }

    pub fn is_empty(&self) -> bool {
        self.live.is_empty() && self.waiting.is_none()
    }
}

/// Whether a session occupies its workspace: its state is live, and its process
/// is not known to be dead.
///
/// **A dead pid does not count, and a missing one does.** The first is §8b: after
/// a crash the in-memory state is exactly what cannot be trusted, and teardown
/// asks this before it deletes a tree. The second is a session the spawn has
/// recorded before its pty exists — `insert_and_spawn` writes `pid: None` first —
/// and treating that as nobody let two presses inside the window both pass.
pub fn occupies(s: &Session) -> bool {
    s.state.is_live() && s.pid.is_none_or(pid_alive)
}

/// Releases a lock taken with [`AppState::try_claim`] when it goes out of scope.
///
/// A guard rather than a release at each exit, because the work these protect has
/// several `?` between the claim and the finish and every one of them would
/// otherwise leak the lock — which, for a once-per-PR lock, means the button never
/// works again until a restart.
///
/// The one guard for every named lock. `api.rs` carried a second copy of this for
/// the post lock, and both released through a spawned task; see
/// [`AppState::locks_held`] for why the release is synchronous now.
pub struct Claim {
    app: Arc<AppState>,
    lock: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Ok(mut held) = self.app.locks_held.lock() {
            held.remove(&self.lock);
        }
    }
}

/// A cheap stand-in for "which sessions exist": their count, and their ids mixed
/// together. Two different sets colliding would delay one write by a second, which
/// is why a hash is enough and a clone of every id is not needed.
///
/// Free rather than a method, so `persist` can compute it from the guard it already
/// holds instead of taking the lock a second time — the two reads disagreeing is
/// what made a brand-new session's record read as already written.
fn mixed_session_ids(inner: &Inner) -> u64 {
    let mut mixed = inner.sessions.len() as u64;
    for id in inner.sessions.keys() {
        let (hi, lo) = id.as_u64_pair();
        mixed = mixed.rotate_left(7) ^ hi ^ lo;
    }
    mixed
}

impl Inner {
    /// Refuse an agent this checkout cannot run.
    ///
    /// **Every spawn asks, not only a new one.** A resume, a fork, a restart and
    /// auto-resume continue a conversation in the agent that holds it, and only
    /// the new-session path used to check: the rest opened a pane that died with
    /// `command not found`, and a restart killed the session first. A turnless
    /// pane that dies is forgotten with its worktree, so the one sentence about it
    /// was in the log.
    pub fn installed(&self, agent: crate::agent::Agent) -> Result<(), crate::model::Refusal> {
        if self.agents.contains(&agent) {
            Ok(())
        } else {
            Err(crate::model::Refusal::Missing(format!(
                "{agent} is not on this checkout's PATH"
            )))
        }
    }

    /// Record what became of a PR the poll has stopped reporting.
    ///
    /// **Replaces rather than appends on a repeat**, because a PR can end twice:
    /// closed, reopened, merged. The last answer is the true one, and two rows for
    /// one number would be the rail arguing with itself.
    ///
    /// Capped at [`ENDED_MAX`], newest first. The cap is what stops a long-lived
    /// daemon on a busy repo from carrying every PR it ever saw; the rail only
    /// ever draws the handful whose worktrees are still here.
    pub fn remember_ended(&mut self, ended: crate::forge::EndedPr) {
        // The sessions keep it past the ten this list holds, and past a restart.
        for s in self.sessions.values_mut() {
            for p in s.prs.iter_mut().filter(|p| p.number == ended.number) {
                p.outcome = Some(ended.outcome);
                // A PR the session only knew by number, from a record older than
                // the list: the answer names it.
                if p.title.is_empty() {
                    p.title.clone_from(&ended.title);
                }
                if p.url.is_empty() {
                    p.url.clone_from(&ended.url);
                }
            }
        }
        self.prs_ended.retain(|p| p.number != ended.number);
        self.prs_ended.insert(0, ended);
        self.prs_ended.truncate(ENDED_MAX);
    }

    /// Write each session's open PR onto it, matched by branch.
    ///
    /// By the session's own branch rather than its workspace, because the
    /// workspace is what a swap or a reap changes and the branch is what the
    /// conversation was about. A head the checkout cannot vouch for
    /// (`foreign_heads`) is skipped: a fork's PR on a same-named branch is not
    /// this session's. Called after every successful poll; the notify that
    /// follows the poll writes the records.
    ///
    /// Every branch the session held, not only the one it started on, so an agent
    /// that opens a second PR gets it on its record: each is appended to
    /// `Session::prs` once and refreshed while open. `Session::pr` stays the last
    /// one seen, for the archive row.
    pub fn note_session_prs(&mut self) {
        for s in self.sessions.values_mut() {
            // A record from before the list knew only `pr`: that one is the start
            // of it, named once the poll or `session_prs_to_ask` answers for it.
            if s.prs.is_empty() {
                if let Some(n) = s.pr.filter(|n| !s.prs_unlinked.contains(n)) {
                    s.prs.push(crate::model::SessionPr {
                        number: n,
                        title: String::new(),
                        url: String::new(),
                        outcome: None,
                    });
                }
            }
            let heads: Vec<&str> = s
                .branch
                .iter()
                .chain(s.branches.iter())
                .map(String::as_str)
                .collect();
            if heads.is_empty() {
                continue;
            }
            let mut found: Vec<&crate::forge::Pr> = self
                .prs
                .iter()
                .filter(|p| {
                    heads.contains(&p.head_ref.as_str())
                        && !self.foreign_heads.contains_key(&p.number)
                        && !s.prs_unlinked.contains(&p.number)
                })
                .collect();
            // Opened order is number order on one repo.
            found.sort_by_key(|p| p.number);
            for p in &found {
                match s.prs.iter_mut().find(|k| k.number == p.number) {
                    Some(k) => {
                        k.title.clone_from(&p.title);
                        k.url.clone_from(&p.url);
                        // Open in the poll again, so a reopened PR is open again.
                        k.outcome = None;
                    }
                    None => s.prs.push(crate::model::SessionPr {
                        number: p.number,
                        title: p.title.clone(),
                        url: p.url.clone(),
                        outcome: None,
                    }),
                }
            }
            /* A PR added by hand is on no branch the session held, so the match
            above never names it: refreshed by number instead, from the same poll. */
            for k in s.prs.iter_mut() {
                if let Some(p) = self.prs.iter().find(|p| p.number == k.number) {
                    k.title.clone_from(&p.title);
                    k.url.clone_from(&p.url);
                    k.outcome = None;
                }
            }
            // Number order is opened order on one repo, and the poll finds them one
            // at a time rather than oldest first.
            s.prs.sort_by_key(|k| k.number);
            if let Some(p) = found.last() {
                s.pr = Some(p.number);
            }
        }
    }

    /// Add PRs to a session by number, take some off, or clear them all: the
    /// app's PR menu and `orch pr`. The list afterwards, in number order.
    ///
    /// **Taking one off is remembered** (`Session::prs_unlinked`), because the
    /// poll links every PR on a branch the session held and would put it straight
    /// back. Adding takes a number off that list again. An added PR is named from
    /// the poll when it is open; one the poll does not hold is named by
    /// `session_prs_to_ask` on the next poll, the way an older record's is.
    pub fn edit_session_prs(
        &mut self,
        id: crate::model::SessionId,
        add: &[u64],
        remove: &[u64],
        clear: bool,
    ) -> anyhow::Result<Vec<crate::model::SessionPr>> {
        if add.iter().chain(remove).any(|n| *n == 0) {
            anyhow::bail!("a PR number starts at 1");
        }
        let open = &self.prs;
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or_else(|| no_such_session(id))?;
        let gone: Vec<u64> = if clear {
            s.prs.iter().map(|p| p.number).collect()
        } else {
            remove.to_vec()
        };
        for n in gone {
            s.prs.retain(|p| p.number != n);
            if !s.prs_unlinked.contains(&n) {
                s.prs_unlinked.push(n);
            }
            if s.pr == Some(n) {
                s.pr = None;
            }
        }
        for &n in add {
            s.prs_unlinked.retain(|k| *k != n);
            if s.prs.iter().any(|p| p.number == n) {
                continue;
            }
            let polled = open.iter().find(|p| p.number == n);
            s.prs.push(crate::model::SessionPr {
                number: n,
                title: polled.map(|p| p.title.clone()).unwrap_or_default(),
                url: polled.map(|p| p.url.clone()).unwrap_or_default(),
                outcome: None,
            });
        }
        s.prs.sort_by_key(|p| p.number);
        // `pr` is the last one seen, for the archive row: the newest still linked.
        if s.pr.is_none() {
            s.pr = s.prs.last().map(|p| p.number);
        }
        Ok(s.prs.clone())
    }

    /// Live sessions' PRs that are neither in the poll nor known to have ended.
    ///
    /// **The PRs that ended while the daemon was down.** `outcomes_to_ask` only
    /// sees a PR leave the open list between two polls of one run, and the ended
    /// list is memory, so after a restart a merged PR was simply gone from its
    /// session. The caller asks each number once per run (`asked`), so a PR the
    /// forge will not answer for costs one request, not one per poll.
    pub fn session_prs_to_ask(
        &self,
        fresh: &[crate::forge::Pr],
        asked: &mut HashSet<u64>,
    ) -> Vec<u64> {
        let mut out = Vec::new();
        for s in self.sessions.values().filter(|s| s.state.is_live()) {
            for p in s.prs.iter().filter(|p| p.outcome.is_none()) {
                if !fresh.iter().any(|f| f.number == p.number) && asked.insert(p.number) {
                    out.push(p.number);
                }
            }
        }
        out
    }

    /// Branches of live sessions with no PR known on them, to ask the forge about.
    ///
    /// **A PR that opened and ended between two runs left no number to ask
    /// about**, only the branch it was on. Each branch is asked once per run
    /// (`asked`); one with an open PR in the poll needs no question.
    pub fn session_heads_to_ask(
        &self,
        fresh: &[crate::forge::Pr],
        asked: &mut HashSet<String>,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for s in self.sessions.values().filter(|s| s.state.is_live()) {
            for b in s.branch.iter().chain(s.branches.iter()) {
                if fresh.iter().any(|p| &p.head_ref == b) {
                    continue;
                }
                if asked.insert(b.clone()) {
                    out.push(b.clone());
                }
            }
        }
        out
    }

    /// An ended PR found by its branch: onto every session that held the branch,
    /// in number order, and into the ended list like any other.
    pub fn note_ended_on_head(&mut self, ended: crate::forge::EndedPr) {
        for s in self.sessions.values_mut() {
            let held = (s.branch.as_deref() == Some(ended.head_ref.as_str())
                || s.branches.contains(&ended.head_ref))
                && !s.prs_unlinked.contains(&ended.number);
            if held && !s.prs.iter().any(|p| p.number == ended.number) {
                let at = s.prs.partition_point(|p| p.number < ended.number);
                s.prs.insert(
                    at,
                    crate::model::SessionPr {
                        number: ended.number,
                        title: ended.title.clone(),
                        url: ended.url.clone(),
                        outcome: Some(ended.outcome),
                    },
                );
            }
        }
        self.remember_ended(ended);
    }

    /// A PR merged: every live session whose workspace shares a file with the
    /// workspace that held its branch is told to rebase, through its inbox.
    /// Returns those sessions, for the caller to deliver to once the lock is gone.
    ///
    /// **This is where the CI conflict happens**, not when the two trees first
    /// collided: the second PR is now behind a base that already has the other
    /// half. Said once, at the merge, while the files are still listed: the
    /// overlap goes the next time either side reconciles.
    pub fn tell_overlaps_merged(
        &mut self,
        ended: &crate::forge::EndedPr,
        base: &str,
    ) -> Vec<SessionId> {
        let Some(merged) = self
            .workspaces
            .values()
            .find(|w| {
                w.branches.contains(&ended.head_ref)
                    || w.tree.branch.as_deref() == Some(ended.head_ref.as_str())
            })
            .map(|w| w.id.clone())
        else {
            return Vec::new();
        };
        let mut told = Vec::new();
        /* **A branch stacked on it moves onto the base**, which is a restack with
        an exact cut rather than a "rebase now" to work out: queued here and done
        off this lock (`AppState::restack_after_merge`), so it is not in the note
        below either. */
        let uppers: Vec<crate::model::MergedUnder> = self
            .stacks
            .iter()
            .filter_map(|((a, b), st)| {
                let (lower, upper) = if st.lower_is_a { (a, b) } else { (b, a) };
                (lower == &merged).then(|| crate::model::MergedUnder {
                    upper: upper.clone(),
                    number: ended.number,
                    stack: st.clone(),
                })
            })
            .collect();
        let queued: std::collections::HashSet<String> =
            uppers.iter().map(|m| m.upper.clone()).collect();
        self.merged_under.extend(uppers);
        let others: Vec<String> = self
            .overlaps
            .iter()
            // A file that merges cleanly is not a reason to stop and rebase.
            .filter(|p| p.involves(&merged) && self.real_conflict(p))
            .map(|p| p.other(&merged).to_string())
            .filter(|ws| !queued.contains(ws))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        for ws in others {
            let files: Vec<String> = self
                .overlaps
                .iter()
                .filter(|p| p.involves(&merged) && p.other(&merged) == ws && self.real_conflict(p))
                .map(|p| format!("- {}", p.found.path))
                .collect();
            for s in self
                .sessions
                .values_mut()
                .filter(|s| s.workspace == ws && s.state.is_live())
            {
                s.inbox.push(format!(
                    "orchd: PR #{} ({}) just merged, and it changed files you changed too:\n{}\n\
                     Rebase onto {base} now, before you build further on the old base, and \
                     settle the conflicts in your own tree.",
                    ended.number,
                    ended.title,
                    files.join("\n")
                ));
                told.push(s.id);
            }
        }
        told
    }

    /// Forget an ended PR, for the one case that un-ends: a reopened number
    /// coming back in the poll. Without this the row would keep saying `closed`
    /// about a PR that is open again, and the open list and the ended list would
    /// both claim it.
    pub fn forget_ended(&mut self, number: u64) {
        self.prs_ended.retain(|p| p.number != number);
        self.pending_outcome.retain(|(n, _)| *n != number);
    }

    /// Which vanished PRs are still worth asking about, and queue the new ones.
    ///
    /// Called with the poll's fresh list. A PR that left it joins the queue; one
    /// that came back leaves it, open and ended both. What is returned is every
    /// queued number whose head branch a workspace still holds — the bound on this
    /// whole mechanism, since a PR with no worktree left has no row to tell.
    pub fn outcomes_to_ask(&mut self, fresh: &[crate::forge::Pr]) -> Vec<u64> {
        for p in fresh {
            self.forget_ended(p.number);
        }
        let gone: Vec<(u64, String)> = self
            .prs
            .iter()
            .filter(|p| !fresh.iter().any(|f| f.number == p.number))
            .map(|p| (p.number, p.head_ref.clone()))
            .collect();
        for entry in gone {
            if !self.pending_outcome.iter().any(|(n, _)| *n == entry.0) {
                self.pending_outcome.push(entry);
            }
        }
        // The worktree is what makes this worth a request. Dropped here rather than
        // when the worktree goes, because this is the one place that walks the list.
        let held = |branch: &String| {
            self.workspaces
                .values()
                .any(|w| w.branches.contains(branch))
        };
        self.pending_outcome.retain(|(_, head)| held(head));
        self.pending_outcome.iter().map(|(n, _)| *n).collect()
    }
}

/// How many ended PRs to carry. Ten is more than the open list ever shows and far
/// more than have worktrees still on disk.
const ENDED_MAX: usize = 10;

impl Inner {
    /// Whether a workspace's tree can have changed since it was last measured,
    /// which is what the timer sweep measures and what the snapshot carries in
    /// full.
    ///
    /// **One rule for both, because they answer one question.** A tree changes
    /// when something works in it: a live session, a process in its drawer. Main
    /// is always in, because the context bar reads it with nothing selected, and
    /// so is one never measured, which has nothing to show yet. Everything else
    /// was measured and holds still: on the monorepo this is developed against,
    /// 194 of 200 workspaces.
    pub fn is_active_workspace(&self, id: &str) -> bool {
        id == crate::model::MAIN
            || self
                .sessions
                .values()
                .any(|s| s.workspace == id && s.state.is_live())
            || self.workspaces.get(id).is_some_and(|w| {
                !w.tree.measured
                    || w.processes
                        .iter()
                        .any(|p| p.pty.as_ref().is_some_and(|h| h.is_alive()))
            })
    }

    /// How far `workspace`'s branch is toward merging, from its PR in the poll.
    pub fn progress(&self, workspace: &str) -> Progress {
        let branch = self
            .workspaces
            .get(workspace)
            .and_then(|w| w.tree.branch.as_deref());
        let pr = branch.and_then(|b| {
            self.prs
                .iter()
                .find(|p| p.head_ref == b && !self.foreign_heads.contains_key(&p.number))
        });
        Progress::of(pr)
    }

    /// Every branch built on `workspace`, through each stack it is the lower
    /// half of and theirs in turn, nearest first: a branch always comes after
    /// the one it is built on.
    ///
    /// **Members only, by the rule lowers already follow** ([`Self::counts_as_lower`]:
    /// somebody works in it, or its branch has an open PR). An idle tree that only
    /// carries a branch's commits is no stack, and "Rebase the stack" rebased and
    /// force-pushed such trees, or refused the whole button over a dirty one.
    pub fn uppers_of(&self, workspace: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut level = vec![workspace.to_string()];
        while !level.is_empty() {
            let mut next = Vec::new();
            for ((a, b), st) in &self.stacks {
                let (lower, upper) = if st.lower_is_a { (a, b) } else { (b, a) };
                if level.contains(lower)
                    && upper != workspace
                    && !found.contains(upper)
                    && self.counts_as_lower(upper)
                {
                    found.push(upper.clone());
                    next.push(upper.clone());
                }
            }
            next.sort();
            level = next;
        }
        found
    }

    /// The branch at the bottom of the stack `workspace` is in: itself when it
    /// is built on nothing.
    pub fn stack_bottom(&self, workspace: &str) -> String {
        let mut at = workspace.to_string();
        let mut seen = HashSet::new();
        while let Some((lower, _)) = self.stacked_on(&at) {
            if !seen.insert(at.clone()) {
                break;
            }
            at = lower;
        }
        at
    }

    /// Where `workspace` sits in its stack: 1 for a base with a branch on it that
    /// `live` accepts, one more per branch under it, at most 3, 0 for none.
    pub fn stack_level(&self, workspace: &str, live: impl Fn(&str) -> bool) -> u8 {
        let mut depth = 1u8;
        let mut at = workspace.to_string();
        let mut seen = HashSet::new();
        while let Some((lower, _)) = self.stacked_on(&at) {
            if !seen.insert(at.clone()) || depth >= 3 {
                break;
            }
            depth += 1;
            at = lower;
        }
        if depth > 1 || self.uppers_of(workspace).iter().any(|u| live(u)) {
            depth
        } else {
            0
        }
    }

    /// Every branch `workspace` is built on, through each stack it is the upper
    /// half of and theirs in turn.
    fn lowers_of(&self, workspace: &str) -> HashSet<String> {
        let mut found = HashSet::new();
        let mut next = vec![workspace.to_string()];
        while let Some(ws) = next.pop() {
            for ((a, b), st) in &self.stacks {
                let (lower, upper) = if st.lower_is_a { (a, b) } else { (b, a) };
                if upper == &ws && found.insert(lower.clone()) {
                    next.push(lower.clone());
                }
            }
        }
        found
    }

    /// Whether the overlap `p` is a conflict the two sides have to settle.
    ///
    /// **Not within a stack**, which is a restack. **And not on a file of a
    /// branch both are built on**: two branches stacked on one lower branch
    /// carry its files, and when that branch moves on, the two hold different
    /// versions of them. Measured: three sessions on one lower branch showed 12
    /// and 24 conflicting files, every one of them the lower branch's. That is
    /// two stale copies, which a restack of each fixes, not a dispute between
    /// the two.
    pub fn real_conflict(&self, p: &crate::overlap::Pair) -> bool {
        if !p.found.conflict || self.stacked(p) {
            return false;
        }
        /* **Not with a detached checkout**: it has no branch, so it opens no PR
        and has no merge to fail. A QA checkout of a story was told it conflicted
        with another session's PR, about work it will never merge. */
        let on_branch = |id: &str| {
            self.workspaces
                .get(id)
                .and_then(|w| w.tree.branch.as_deref())
                .is_some_and(|b| b != "HEAD")
        };
        if !on_branch(&p.a) || !on_branch(&p.b) {
            return false;
        }
        let (la, lb) = (self.lowers_of(&p.a), self.lowers_of(&p.b));
        !la.intersection(&lb).any(|l| {
            self.workspaces
                .get(l)
                .is_some_and(|w| w.tree.changed.iter().any(|f| f.path == p.found.path))
        })
    }

    /// How many files git cannot merge between `upper` and the branch it is
    /// stacked on, `lower`: what a restack onto it would stop on, or, with
    /// nothing new under it, what an older copy of the lower branch disagrees on.
    pub fn stack_conflicts(&self, upper: &str, lower: &str) -> u32 {
        let n = self
            .overlaps
            .iter()
            .filter(|p| p.found.conflict && p.involves(upper) && p.other(upper) == lower)
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// Whether `lower` is under `upper` by fact: containment showed it, and it is
    /// remembered by branch (`stack_dirs`, which only a proved direction enters).
    /// Otherwise the direction is a guess from the branches' ages: the daemon's
    /// own restack refuses to act on that, and what it tells an agent or a person
    /// says "probably".
    pub fn direction_proved(&self, lower: &str, upper: &str) -> bool {
        let branch = |id: &str| self.workspaces.get(id).and_then(|w| w.tree.branch.clone());
        let (Some(lb), Some(ub)) = (branch(lower), branch(upper)) else {
            return false;
        };
        let pair = sorted_pair(&lb, &ub);
        self.stack_dirs
            .as_ref()
            .and_then(|d| d.get(&pair))
            .is_some_and(|l| *l == lb)
    }

    /// Whether the overlap `p` is between two branches of one stack, which is a
    /// restack rather than a conflict to settle.
    pub fn stacked(&self, p: &crate::overlap::Pair) -> bool {
        self.stacks.contains_key(&(p.a.clone(), p.b.clone()))
    }

    /// The stack `workspace` sits on top of, as the lower workspace and the stack.
    /// On a branch built on two (on one that is itself built on another), the
    /// nearer one: the lower branch with the most commits.
    ///
    /// **Only among lower branches somebody is working in, or that are in
    /// review.** Idle worktrees carry the same commits (the tree a branch was first
    /// written in, an old copy of it), and one of those was picked as "nearer" and
    /// then dropped by the snapshot's live check: the row showed no stack although
    /// a live one was there, on all three sessions it was reported on. A branch
    /// with an open PR is the other exception: its session is often closed while
    /// it waits for review, and that is when the merge order matters most.
    pub fn stacked_on(&self, workspace: &str) -> Option<(String, &crate::overlap::Stack)> {
        self.stacks
            .iter()
            .filter_map(|((a, b), s)| {
                let (lower, upper) = if s.lower_is_a { (a, b) } else { (b, a) };
                (upper == workspace && self.counts_as_lower(lower)).then(|| (lower.clone(), s))
            })
            .max_by_key(|(_, s)| s.lower_commits)
    }

    /// Whether `workspace` can be the branch a stack is shown on: somebody works
    /// in it, or its branch has an open PR. See [`Self::stacked_on`].
    pub fn counts_as_lower(&self, workspace: &str) -> bool {
        self.has_live_session(workspace)
            || self
                .workspaces
                .get(workspace)
                .and_then(|w| w.tree.branch.as_deref())
                .is_some_and(|b| {
                    self.prs
                        .iter()
                        .any(|p| p.head_ref == b && !self.foreign_heads.contains_key(&p.number))
                })
    }

    /// Whether a session that is not archived works in this workspace.
    ///
    /// Narrower than [`Self::is_active_workspace`] on purpose: an overlap is only
    /// worth saying while somebody can still act on both sides, and main or a
    /// drawer process with nobody in it is not that.
    pub fn has_live_session(&self, id: &str) -> bool {
        self.sessions
            .values()
            .any(|s| s.workspace == id && s.state.is_live())
    }

    /// Which workspace an absolute path belongs to, without taking the lock.
    ///
    /// The body of [`AppState::workspace_for_path`], which delegates here. Split
    /// out because a caller that already holds the write guard cannot ask the
    /// `AppState` version for the answer: `RwLock` is not reentrant, so the read
    /// it takes would deadlock against the write it is called under.
    pub fn workspace_for_path(&self, path: &Path) -> Option<WorkspaceId> {
        self.workspaces
            .values()
            .filter(|w| path.starts_with(&w.path))
            .max_by_key(|w| w.path.as_os_str().len())
            .map(|w| w.id.clone())
    }

    /// The workspace that has `head_ref` checked out **now**, among those `allow`
    /// accepts.
    ///
    /// **Not the branch set.** `Workspace::branches` is every branch a tree has
    /// ever held, and only a swap ever removes one, so asking it "who has this
    /// branch" answered with history: main parked off a PR branch and went on
    /// claiming the PR, and the row's session button then took you to whoever was
    /// in main next, working on something else.
    ///
    /// Ordered by id, because `workspaces` is a `HashMap`: two trees on one branch
    /// is rare, and a tie that changes its answer on a rehash is worse than either
    /// answer.
    pub fn workspace_on(
        &self,
        head_ref: &str,
        allow: impl Fn(&Workspace) -> bool,
    ) -> Option<WorkspaceId> {
        self.workspaces
            .values()
            .filter(|w| allow(w) && w.tree.branch.as_deref() == Some(head_ref))
            .min_by(|a, b| a.id.cmp(&b.id))
            .map(|w| w.id.clone())
    }

    /// The live session whose conversation is about `head_ref`.
    ///
    /// By [`Session::branch`], the branch the conversation is about, rather than by
    /// who is in the tree: that is what a swap already carries sessions by, and the
    /// PR row's button promises "the session on this branch". The newest wins when
    /// several share one, which is main with sharing on.
    ///
    /// **And the session's own PR list, where a person edited it.** A session
    /// that unlinked PR `number` is never the answer, even on its branch; and with
    /// nobody on the branch, a session that lists the PR (one linked by hand) is.
    /// The branch stays first: a session also lists the PRs of branches it has
    /// since left, and the one working on the branch now is who the row means.
    /// The row and the session used to disagree exactly where somebody had
    /// corrected one of them.
    pub fn session_on(&self, head_ref: &str, number: u64) -> Option<SessionId> {
        let live = || self.sessions.values().filter(|s| s.state.is_live());
        live()
            .filter(|s| s.branch.as_deref() == Some(head_ref) && !s.prs_unlinked.contains(&number))
            .max_by_key(|s| (s.created_at, s.id))
            .or_else(|| {
                live()
                    .filter(|s| s.prs.iter().any(|p| p.number == number))
                    .max_by_key(|s| (s.created_at, s.id))
            })
            .map(|s| s.id)
    }

    /// The PR by number, as the last poll saw it.
    pub fn pr(&self, number: u64) -> Option<&crate::forge::Pr> {
        self.prs.iter().find(|p| p.number == number)
    }

    /// Mutating the stores that outlive the daemon.
    ///
    /// `sessions.json` is written by every `notify()`, so a session record cannot be
    /// changed without being persisted. `automation` and `spare` had no
    /// such guarantee: each was durable only because every mutation site remembered
    /// to call the matching `store::save_*` afterwards. That held, but it made
    /// durability a property of the caller's memory — and a lost automation write in
    /// particular defeats the one-run-per-PR cap rather than merely losing a label.
    ///
    /// So the write lives with the mutation. `why` is the caller's own context, kept
    /// because "could not persist automation" is far less useful than knowing which
    /// PR and which moment. The closure returns whether it changed anything, so a
    /// no-op does not rewrite the file.
    ///
    /// Reads still go straight at the fields: they are many, harmless, and requiring
    /// an accessor for each would be noise. It is *mutation* that has to carry the
    /// write with it.
    /// [`crate::model::AutomationStore::take_back`], carrying its own write.
    pub fn take_back_fix_run(
        &mut self,
        pr: u64,
        session: crate::model::SessionId,
        why: &str,
    ) -> Result<(), crate::model::SessionId> {
        let mut out = Ok(());
        self.with_automation(why, |a| match a.take_back(pr, session) {
            Ok(wrote) => wrote,
            Err(other) => {
                out = Err(other);
                false
            }
        });
        out
    }

    pub fn with_automation(
        &mut self,
        why: &str,
        f: impl FnOnce(&mut crate::model::AutomationStore) -> bool,
    ) -> bool {
        let changed = f(&mut self.automation.0);
        if changed {
            if let Err(e) = crate::store::save_automation(&self.automation) {
                tracing::error!("could not persist automation ({why}): {e:#}");
            }
        }
        changed
    }

    /// One session's queue, and the write that keeps its file agreeing with it.
    ///
    /// `f` answers whether it changed anything; only then is the file written.
    /// A queue left empty loses its entry and its file. A failed write is logged,
    /// not returned: the change stands in memory, and the next change writes the
    /// whole queue again.
    pub fn with_queue<R>(
        &mut self,
        id: SessionId,
        why: &str,
        f: impl FnOnce(&mut crate::queue::Queue) -> (R, bool),
    ) -> R {
        let queue = self.queues.0.entry(id).or_default();
        let (out, changed) = f(queue);
        if changed {
            if let Err(e) = crate::queue::save(id, queue) {
                tracing::error!("could not persist the queue of {id} ({why}): {e:#}");
            }
        }
        if queue.items.is_empty() {
            self.queues.0.remove(&id);
        }
        out
    }

    /// One session's grill, and the write that keeps its file agreeing with it.
    ///
    /// `f` gets the board, or `None` when the session has none, and may put one
    /// there; it answers whether it changed anything. A failed write is logged, as
    /// in [`Self::with_queue`].
    pub fn with_grill<R>(
        &mut self,
        id: SessionId,
        why: &str,
        f: impl FnOnce(&mut Option<crate::grill::Board>) -> (R, bool),
    ) -> R {
        let mut board = self.grills.0.remove(&id);
        let (out, changed) = f(&mut board);
        if let Some(b) = board {
            if changed {
                if let Err(e) = crate::grill::save(id, &b) {
                    tracing::error!("could not persist the grill of {id} ({why}): {e:#}");
                }
            }
            self.grills.0.insert(id, b);
        }
        out
    }

    /// Set the page a session shows, and write it. A failed write is logged, as in
    /// [`Self::with_queue`].
    pub fn show_page(&mut self, id: SessionId, path: String) -> crate::shown::Shown {
        let opened = self.shown.0.get(&id).map_or(0, |s| s.opened) + 1;
        let page = crate::shown::Shown { path, opened };
        if let Err(e) = crate::shown::save(id, &page) {
            tracing::error!("could not persist the shown page of {id}: {e:#}");
        }
        self.shown.0.insert(id, page.clone());
        page
    }

    /// The spare pool's ids, and the write that keeps `spare.json` agreeing with
    /// them. A pool that failed to persist costs one abandoned tree after the next
    /// restart, never a session.
    pub fn with_spare(
        &mut self,
        why: &str,
        f: impl FnOnce(&mut crate::store::SpareStore) -> bool,
    ) -> bool {
        let changed = f(&mut self.spare.0);
        if changed {
            if let Err(e) = crate::store::save_spare(&self.spare) {
                tracing::warn!("could not save spare.json ({why}): {e:#}");
            }
        }
        changed
    }
}

/// How long a [`HumanEdit`] is kept before [`AppState::record_human_edit`] prunes
/// it. See there for why a bound at all.
const HUMAN_EDIT_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone)]
pub struct HumanEdit {
    pub at: SystemTime,
    /// Sessions already interrupted about this edit. Each is told exactly once,
    /// so the retry after re-reading goes through.
    pub told: std::collections::HashSet<SessionId>,
}

/// A store that is on disk as well as in memory.
///
/// **Read through it freely; the only way to change it is an `Inner::with_*`.**
/// `Deref` and deliberately no `DerefMut` is how that is said to the compiler:
/// every reader goes on writing `inner.automation.get(pr)` unchanged, and
/// `inner.automation.insert(…)` outside this module stops compiling.
///
/// The rule it replaces was a paragraph — "mutating a durable store carries its
/// own write" — and the failure it guards is the quiet one: a record changed in
/// memory and never written, which looks correct until a restart drops it. There
/// were no offenders when this went in, which is the argument for it rather than
/// against: nothing would have reported the first one.
#[derive(Debug, Default, Clone)]
pub struct Durable<T>(T);

impl<T> Durable<T> {
    /// Wrap what was just read off disk. The only other writer is a `with_*`.
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

impl<T> std::ops::Deref for Durable<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl AppState {
    /// Hold the records' write lock, so a test can make the next `notify` stop
    /// inside its persist and land an abort there.
    #[cfg(test)]
    pub(crate) async fn hold_persist(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.persist_writing.lock().await
    }

    /// Whether the session has an `orch wait` open now.
    pub fn waiting_on_queue(&self, id: SessionId) -> bool {
        self.queue_waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .is_some_and(|n| *n > 0)
    }

    /// The settings as last saved. A copy, so the lock is never held past the
    /// line that reads it.
    /// The story link a ref opens through: the one set in Settings, else the one
    /// the tracker implies. `None` leaves a ref as plain text.
    pub fn story_link(&self) -> Option<crate::config::StoryLink> {
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .story_link
            .clone()
            .filter(|s| s.usable())
            .or_else(|| self.story_default.get().cloned())
    }

    pub fn settings(&self) -> crate::config::Settings {
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Take a saved `next` in place of the current settings, and say whether
    /// the daemon has to restart for all of it to apply.
    pub fn replace_settings(&self, next: crate::config::Settings) -> bool {
        let restart = crate::config::Settings::of(&self.cfg).needs_restart(&next);
        *self
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
        restart
    }

    /// Hand the boot preflight's findings to the state, once.
    ///
    /// Separate from the constructor because the check runs *before* the state
    /// exists — it reads the config and the machine, not the daemon — and because
    /// nothing else ever writes this: a missing `gh` is missing until somebody
    /// installs one, and this daemon will not see that happen.
    pub async fn set_machine_warnings(&self, warnings: Vec<crate::machine::Warning>) {
        self.inner.write().await.machine = warnings;
    }

    /// Find which agents this checkout can run, through its own environment.
    ///
    /// The checkout's `PATH` and not the daemon's, because that is the one a session
    /// gets: a repo that pins Codex through mise has it on no other `PATH`, and a
    /// launcher-started daemon has hardly any `PATH` at all. Once, at boot, for the
    /// same reason as the preflight: an agent installed later is a restart away.
    pub async fn probe_agents(self: &Arc<Self>) {
        let (main, source) = (self.cfg.main_checkout.clone(), self.cfg.env_source);
        // The last pick is read here too, off the runtime: `AppState::new` runs on
        // a tokio worker, where a `std::fs` read is not allowed.
        let (found, last) = crate::proc::run_blocking("looking for the agents", move || {
            let env = crate::env_source::read(source, &main);
            let found = crate::agent::Agent::ALL
                .into_iter()
                .filter(|a| crate::pty::which(a.program(), &main, &env, &[]).is_ok())
                .collect::<Vec<_>>();
            (found, crate::store::load_last_agent(), env)
        })
        .await
        .map(|(found, last, env)| {
            // Asked now, while nothing waits on it: the hook trust is an
            // `app-server` round trip, cached after the first, and otherwise the
            // first Codex spawn of every start paid it before its pane opened.
            // Detached, because auto-resume waits on this probe and must not wait
            // on that round trip as well.
            if found.contains(&crate::agent::Agent::Codex) {
                let main = self.cfg.main_checkout.clone();
                // A refusal here is the one every Codex spawn will give, so it is
                // said once at boot too, where the reason is easiest to find.
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = crate::codex::flags(&main, &env, &[]) {
                        tracing::warn!("Codex sessions will be refused: {e:#}");
                    }
                });
            }
            (found, last)
        })
        .unwrap_or_default();
        tracing::info!(?found, "agents on this checkout's PATH");
        let mut inner = self.inner.write().await;
        inner.last_agent = last;
        if !found.is_empty() {
            inner.agents = found;
        }
        drop(inner);
        self.notify().await;
    }

    /// The agent a new session gets: the one asked for, which is then remembered,
    /// or the one asked for last.
    ///
    /// Refuses one this checkout does not have, because the alternative is a pane
    /// that opens and dies with `command not found`.
    pub async fn agent_for(
        &self,
        asked: Option<crate::agent::Agent>,
    ) -> Result<crate::agent::Agent, crate::model::Refusal> {
        let mut inner = self.inner.write().await;
        let Some(agent) = asked else {
            return Ok(self.default_agent(&inner));
        };
        inner.installed(agent)?;
        if inner.last_agent != agent {
            inner.last_agent = agent;
            tokio::task::spawn_blocking(move || {
                if let Err(e) = crate::store::save_last_agent(agent) {
                    tracing::warn!("could not remember the agent: {e:#}");
                }
            });
        }
        Ok(agent)
    }

    /// What a session started without naming an agent runs: the configured
    /// default when it is installed, else the one picked last.
    fn default_agent(&self, inner: &Inner) -> crate::agent::Agent {
        let installed = |a: &crate::agent::Agent| inner.agents.contains(a);
        // The last pick is a fallback, not a promise: it defaults to Claude Code,
        // and a checkout with only Codex on PATH would start `claude` and die.
        // The field alone: `settings()` clones all of them, and this runs per snapshot.
        let configured = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .default_agent;
        configured
            .filter(installed)
            .or(Some(inner.last_agent).filter(installed))
            .or(inner.agents.first().copied())
            .unwrap_or(inner.last_agent)
    }

    /// Change one thing on one session under the write lock; a session that is
    /// gone is not an error. The shape every hook handler has, written once.
    pub async fn with_session<R>(
        &self,
        id: SessionId,
        f: impl FnOnce(&mut Session) -> R,
    ) -> Option<R> {
        let mut inner = self.inner.write().await;
        inner.sessions.get_mut(&id).map(f)
    }

    /// Which workspace a session believes it is in, if the daemon still has it.
    ///
    /// Read rather than changed, and under the *read* lock: a hook that only
    /// wants to know whether this session is still on the pending placeholder
    /// should not queue behind writers to find out.
    pub async fn session_workspace(&self, id: SessionId) -> Option<String> {
        self.inner
            .read()
            .await
            .sessions
            .get(&id)
            .map(|s| s.workspace.clone())
    }

    pub fn new(cfg: Config, token: String, chrome: crate::window::Chrome) -> Arc<Self> {
        let (events, _) = broadcast::channel(64);
        let mut workspaces = HashMap::new();
        workspaces.insert(
            MAIN.to_string(),
            Workspace {
                id: MAIN.to_string(),
                path: cfg.main_checkout.clone(),
                kind: WorkspaceKind::Main,
                branches: HashSet::new(),
                processes: Vec::new(),
                occupant: None,
                tree: Default::default(),
                banked: None,
            },
        );
        let repos = Repos {
            /* **`cfg.repo` first, the same order [`crate::resolve_repo`] uses.** It
            did not, and the two then disagreed: a checkout that pins its repo in
            config polled that repo while the snapshot reported no upstream at all,
            so the pane naming it had nothing to name. Found by hiding the forge
            panes on this field and watching them vanish from a checkout whose PRs
            were being fetched. */
            /* The one ladder, shared with `resolve_repo` and `api::repo_of`. It was
            written out here instead, and the three then disagreed — most visibly
            once the SPA began hiding two panes on this field while the pollers used
            another answer. */
            upstream: crate::forge::upstream_repo(
                &cfg.main_checkout,
                &cfg.upstream_remote,
                cfg.repo.as_deref(),
            )
            .map(|(o, n)| format!("{o}/{n}")),
            fork: crate::forge::remote_url(&cfg.main_checkout, "origin")
                .and_then(|u| crate::forge::repo_from_remote(&u))
                .map(|(o, n)| format!("{o}/{n}")),
        };
        Arc::new(AppState {
            settings: std::sync::RwLock::new(crate::config::Settings::of(&cfg)),
            cfg,
            repos,
            token,
            story_default: std::sync::OnceLock::new(),
            locks_held: std::sync::Mutex::new(HashSet::new()),
            persist_pending: std::sync::atomic::AtomicBool::new(false),
            persist_writing: tokio::sync::Mutex::new(()),
            persisted_ids: std::sync::atomic::AtomicU64::new(0),
            run_observer: std::sync::OnceLock::new(),
            inner: RwLock::new(Inner {
                workspaces,
                sessions: HashMap::new(),
                prs: Vec::new(),
                prs_ended: Vec::new(),
                pending_outcome: Vec::new(),
                overlaps: Vec::new(),
                stacks: HashMap::new(),
                not_stacked: HashMap::new(),
                upstream_conflicts: HashMap::new(),
                restack_tried: HashMap::new(),
                stack_rebasing: HashSet::new(),
                stack_dirs: None,
                merged_under: Vec::new(),
                foreign_heads: HashMap::new(),
                spare: Default::default(),
                queues: Default::default(),
                grills: Default::default(),
                grill_starts: HashMap::new(),
                shown: Default::default(),
                viewer: None,
                pr_error: None,
                agent_error: None,
                agents: vec![crate::agent::Agent::Claude],
                last_agent: crate::agent::Agent::default(),
                machine: Vec::new(),
                pr_poll: Poll::default(),
                token_source: None,
                reviews: Default::default(),
                reviews_poll: Poll::default(),
                human_edits: HashMap::new(),
                automation: Default::default(),
                create_run: None,
                update: None,
                self_upgrade_run: None,
                agent_update: None,
                upgrade_run: None,
                external: Vec::new(),
                released: HashMap::new(),
            }),
            swapping: tokio::sync::Mutex::new(()),
            parking_main: std::sync::atomic::AtomicBool::new(false),
            park_done: tokio::sync::Notify::new(),
            starting_in_main: std::sync::Mutex::new(HashSet::new()),
            sweeping: tokio::sync::Mutex::new(()),
            cutting: tokio::sync::Mutex::new(()),
            spare_cut: tokio::sync::Mutex::new(()),
            comparing: tokio::sync::Semaphore::new(2),
            shutting_down: std::sync::atomic::AtomicBool::new(false),
            restored: std::sync::atomic::AtomicBool::new(false),
            pending_resume: std::sync::Mutex::new(std::collections::HashSet::new()),
            auto_resuming: std::sync::atomic::AtomicBool::new(false),
            previews: std::sync::Mutex::new(HashMap::new()),
            events,
            chrome,
            answered: Arc::new(Notify::new()),
            queue_sent: Arc::new(Notify::new()),
            queue_waiting: std::sync::Mutex::new(HashMap::new()),
            review_refresh: Arc::new(Notify::new()),
            pr_refresh: Arc::new(Notify::new()),
        })
    }

    /// Re-read this checkout's transcript directories for conversations the daemon
    /// did not start, and publish what changed.
    ///
    /// One body for the poller and for the button, deliberately: the fold rescans
    /// when you open it, and two copies of "which directories, which filter, what
    /// counts as changed" is how the list you are looking at comes to disagree with
    /// the count on the caret you opened.
    ///
    /// Notifies only on a change. The common answer is the previous answer, and a
    /// notify pushes a whole snapshot to every connected page.
    pub async fn rescan_external(self: &Arc<Self>) -> usize {
        let (workspaces, known, previous) = {
            let inner = self.inner.read().await;
            (
                inner
                    .workspaces
                    .values()
                    .map(|w| (w.id.clone(), w.path.clone()))
                    .collect::<Vec<_>>(),
                // Codex's ids as well as the daemon's: a Codex session the daemon
                // started is filed under the id Codex chose, and without this it
                // would be listed as somebody else's conversation.
                inner
                    .sessions
                    .values()
                    .flat_map(|s| {
                        let theirs = s
                            .agent_session_id
                            .as_deref()
                            .and_then(|t| Uuid::parse_str(t).ok());
                        std::iter::once(s.id).chain(theirs)
                    })
                    .collect::<std::collections::HashSet<_>>(),
                inner.external.clone(),
            )
        };
        // `std::fs` off the runtime, which is the rule every directory read here
        // follows.
        let scanned = crate::proc::run_blocking("scanning for outside conversations", move || {
            crate::store::external_conversations(&workspaces, &known, &previous)
        })
        .await;
        /* A scan that did not answer is not an empty archive. `unwrap_or_default`
        here emptied the fold on a panicked or cancelled blocking task, and the
        next poll a minute later put it back — a list that vanishes and returns
        is worse than one that is a minute stale, and it is the daemon's own
        fault either way. */
        let found = match scanned {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!("could not scan for outside conversations: {e:#}");
                return self.inner.read().await.external.len();
            }
        };
        let n = found.len();
        // Scoped, so the write guard is not held across the notify below.
        let changed = {
            let mut inner = self.inner.write().await;
            let changed = inner.external != found;
            if changed {
                inner.external = found;
            }
            changed
        };
        if changed {
            self.notify().await;
        }
        n
    }

    /// Push a fresh snapshot to every connected SPA. State is small enough that
    /// a whole snapshot beats a delta protocol nobody can debug.
    pub async fn notify(self: &Arc<Self>) {
        self.persist_when_due().await;
        let snapshot = self.snapshot().await;
        if let Ok(json) = serde_json::to_string(&snapshot) {
            let _ = self.events.send(json);
        }
    }

    /// Start reporting on a worktree cut, and clear whatever the last one said.
    ///
    /// The three create helpers live here rather than beside the scripts they
    /// report on, because `state` may not import `spawn` or `worktree` — the same
    /// reason [`crate::model::CreateRun`] is a `model` shape.
    pub async fn create_begin(self: &Arc<Self>, name: &str) {
        self.inner.write().await.create_run = Some(crate::model::CreateRun {
            name: name.to_string(),
            running: true,
            ..Default::default()
        });
        self.notify().await;
    }

    /// Name the script that is running now.
    pub async fn create_step(self: &Arc<Self>, step: &str) {
        {
            let mut inner = self.inner.write().await;
            let Some(run) = inner.create_run.as_mut() else {
                return;
            };
            run.step = step.to_string();
        }
        self.notify().await;
    }

    /// Append what a script just said.
    ///
    /// A batch rather than a line, because the caller coalesces: a chatty script
    /// must not push a snapshot per line down every socket.
    pub async fn create_lines(self: &Arc<Self>, lines: Vec<String>) {
        {
            let mut inner = self.inner.write().await;
            let Some(run) = inner.create_run.as_mut() else {
                return;
            };
            for line in lines {
                run.push(line);
            }
        }
        self.notify().await;
    }

    /// Note a step that did not succeed.
    ///
    /// Only ever set, never cleared: a later step succeeding does not undo an
    /// earlier one having failed, and this note is what explains a tree that came
    /// up half-configured. A worktree hook is never fatal, so the cut carries on
    /// past it and this is a mark on the output rather than a terminal state.
    pub async fn create_failed(self: &Arc<Self>, why: String) {
        {
            let mut inner = self.inner.write().await;
            let Some(run) = inner.create_run.as_mut() else {
                return;
            };
            if run.failed.is_none() {
                run.failed = Some(why);
            }
        }
        self.notify().await;
    }

    /// The scripts are done.
    pub async fn create_end(self: &Arc<Self>) {
        {
            let mut inner = self.inner.write().await;
            let Some(run) = inner.create_run.as_mut() else {
                return;
            };
            run.running = false;
        }
        self.notify().await;
    }

    /// The **worktree** holding this branch, if one does.
    ///
    /// Main is never the answer, even when it has this ref checked out: a fix or a
    /// review run sent there would rebase and force-push the one tree every
    /// worktree is cut from.
    ///
    /// A read of the head poller's cache, so up to two seconds stale. Fine for a
    /// worktree, which nothing is cut from; main is git's to answer, and
    /// [`crate::locate::locate_pr`] is where the two are put in order.
    pub async fn worktree_holding(&self, head_ref: &str) -> Option<String> {
        self.inner
            .read()
            .await
            .workspace_on(head_ref, |w| !w.is_main())
    }

    /// Whether PR `pr`'s head may be taken for the local branch of its name, read
    /// fresh, and the remote to fetch it from when it is not local.
    ///
    /// **Every PR flow asks this before it maps the PR onto a tree**, because the
    /// three lookups that do the mapping — [`Self::worktree_holding`],
    /// [`Inner::workspace_on`], `git::locate_branch` — know a branch only by name,
    /// and a PR's head is a repository *and* a name. `git::HeadCheck` has the rule.
    /// A PR not in the poll answers "nothing known", which is the old behaviour.
    pub async fn pr_head(&self, pr: u64) -> PrHead {
        let head = {
            let inner = self.inner.read().await;
            inner
                .pr(pr)
                .map(|p| (p.head_ref.clone(), p.head_repo.clone()))
        };
        let Some((head_ref, head_repo)) = head else {
            return PrHead::default();
        };
        let main = self.cfg.main_checkout.clone();
        let check = crate::proc::run_blocking("reading whose branch a PR's head is", move || {
            crate::git::HeadCheck::read(&main)
        })
        .await
        .unwrap_or_default();
        let head = PrHead {
            refusal: check.refusal(&head_ref, head_repo.as_deref()),
            from: check.fetch_from(head_repo.as_deref()),
        };
        let mut inner = self.inner.write().await;
        match &head.refusal {
            Some(why) => inner.foreign_heads.insert(pr, why.clone()),
            None => inner.foreign_heads.remove(&pr),
        };
        head
    }

    /// Push a worktree's branch, with a lease, against the configured base.
    ///
    /// The base read is a git run too, so it rides the same blocking hop as the
    /// push. Here rather than in `api` because a question about the daemon's own
    /// state is not an HTTP question: the review's posting flow pushes, and it
    /// should not have to call a handler module to do it.
    pub async fn push_branch(
        &self,
        path: std::path::PathBuf,
        branch: String,
    ) -> anyhow::Result<()> {
        let (main, upstream, protect) = (
            self.cfg.main_checkout.clone(),
            self.cfg.base(),
            self.cfg.protect_base,
        );
        crate::proc::run_blocking("the push", move || {
            // Off, the base is no different from any branch, as in the hook.
            let base = protect.then(|| upstream.checkout_branch(&main)).flatten();
            crate::git::push_with_lease(&path, &branch, base.as_deref())
        })
        .await?
    }

    /// The resume set as it stands: one record per session, live state included.
    ///
    /// Shutdown takes this **before** it kills anything, because `was_live` is read
    /// off session state and the exit watchers are about to rewrite it. Writing this
    /// verbatim afterwards is what lets the kills be awaited at all — see
    /// `orchd_serve::Server::shutdown`, which is the only caller.
    pub async fn session_records(&self) -> Vec<crate::store::SessionRecord> {
        self.records_of(&*self.inner.read().await)
    }

    /// Every session as a record, with auto-resume's intent folded in.
    ///
    /// **Both writers go through here, and that is the point** (#33). Shutdown is
    /// one of them; the ordinary `persist` is the other, and it runs on a timer
    /// while auto-resume is still staggering its spawns. Overriding in shutdown
    /// alone would have fixed the graceful quit and left the same loss behind a
    /// crash or a hard kill — the file on disk would already say `was_live: false`
    /// for everything not yet reached.
    fn records_of(&self, inner: &Inner) -> Vec<crate::store::SessionRecord> {
        /* Poisoned only if a holder panicked while editing the set, and the set is
        two operations long — but a lost resume is the whole of #33, so read through
        the poison rather than lose it here. */
        let pending = self
            .pending_resume
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner
            .sessions
            .values()
            .map(|s| {
                let mut r = crate::store::SessionRecord::of(s);
                // Auto-resume means to bring this one back and has not got to it
                // yet, so the record has to say so — see `pending_resume`.
                if pending.contains(&s.id) {
                    r.was_live = true;
                }
                r
            })
            .collect()
    }

    /// Write the records now if the *set* of sessions changed, and soon otherwise.
    ///
    /// The split is a contract, not an optimisation. A record has to exist as soon
    /// as its session does: the e2e agent waits to see itself in `sessions.json`
    /// before it speaks, `restore` reads that file and nothing else, and a session
    /// created a moment before a crash is one the rail cannot offer to resume.
    /// Everything *else* a notify carries — a state flip, a title, a waiting clock
    /// — is a field on a record that already exists, and those are what arrive
    /// dozens at a time.
    async fn persist_when_due(self: &Arc<Self>) {
        let now = self.session_ids().await;
        if now != self.persisted_ids.load(std::sync::atomic::Ordering::SeqCst) {
            self.persist().await;
        } else {
            self.persist_soon();
        }
    }

    /// A cheap stand-in for "which sessions exist" — see [`mixed_session_ids`].
    async fn session_ids(&self) -> u64 {
        mixed_session_ids(&*self.inner.read().await)
    }

    /// Ask for the records to be written, soon and at most once a second.
    ///
    /// `notify` used to write them **before every snapshot**, and it is called from
    /// about seventy places — every hook, every poll, every state change. That is a
    /// serialise-and-write of the whole record set, tens of kilobytes once a
    /// session board has been used for a while, on a tokio worker thread, several
    /// times a second while an agent is working.
    ///
    /// Coalescing costs at most a second of records on a *crash*. An ordinary exit
    /// loses nothing: `orchd_serve::Server::shutdown` captures the resume set before it
    /// kills anything and writes that set itself, and the flush below always writes
    /// the state as it is when it runs rather than as it was when the flag was set.
    /// What it buys is that a burst of hooks writes the file once rather than ten
    /// times.
    fn persist_soon(self: &Arc<Self>) {
        // Already scheduled: the pending flush will see whatever this change made,
        // because it reads the records when it runs.
        if self
            .persist_pending
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let app = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PERSIST_COALESCE).await;
            app.persist_pending
                .store(false, std::sync::atomic::Ordering::SeqCst);
            app.persist().await;
        });
    }

    /// Session records are written on every state change, so a daemon that dies
    /// unexpectedly still leaves something to resume from (§2).
    async fn persist(&self) {
        /* **Nothing writes live state once shutdown has begun.** Shutdown captures
        the resume set before it kills anything and writes that set verbatim at
        the end, precisely because every dying pty wakes an exit watcher that
        flips `was_live` to false. Without this the last word on disk belonged to
        whichever watcher ran last, or to a `persist_soon` timer landing a second
        later — and auto-resume then restored nothing.

        This is what replaced "no await point after the kills". The rule cost
        shutdown its `SIGHUP` → `SIGKILL` escalation, since escalating means
        waiting. */
        if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst)
            || !self.restored.load(std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        // Serialised, so two overlapping flushes cannot write this file at once.
        let _writing = self.persist_writing.lock().await;
        /* **The records and the id hash come from one guard.** They used to be two
        reads: the records under one, then `session_ids()` taking the lock again.
        A session inserted between them was hashed into "already persisted"
        while its record was not in the set just written — so
        `persist_when_due` read the set as unchanged and *deferred* the write
        that had to be immediate, which is the one thing its contract promises
        (the e2e agent waits to see itself in `sessions.json` before speaking). */
        let (records, ids) = {
            let inner = self.inner.read().await;
            // `records_of`, not `SessionRecord::of`: a session auto-resume has not
            // reached yet is not live and still has to be written as one (#33).
            (self.records_of(&inner), mixed_session_ids(&inner))
        };
        // Recorded before the write, and unconditionally: a failed write is not a
        // reason to keep answering "the set changed" and writing on every notify.
        self.persisted_ids
            .store(ids, std::sync::atomic::Ordering::SeqCst);
        // Off the runtime: this serialises every record and writes the file, tens
        // of kilobytes once a board has been used, and it hangs off `notify` —
        // about seventy call sites.
        let written = crate::proc::run_blocking("persisting the session records", move || {
            crate::store::save(&records)
        })
        .await;
        match written {
            Ok(Err(e)) | Err(e) => {
                tracing::warn!("could not persist session records: {e:#}")
            }
            Ok(Ok(())) => {}
        }
    }

    /// Bring back the previous run's sessions, all of them archived.
    ///
    /// Records for workspaces that no longer exist are kept: the transcript is
    /// still readable, and dropping them would silently lose the history.
    pub async fn restore_sessions(&self, records: Vec<crate::store::SessionRecord>) {
        let mut inner = self.inner.write().await;
        for r in records {
            let mut s = r.restore();
            // A worktree session's recorded path can name a directory Claude Code
            // never wrote to; see `store::find_transcript`. Corrected once here,
            // where it costs one scan per restored session at startup, rather than
            // per snapshot forever.
            crate::store::pin_transcript(s.id, &s.cwd, &mut s.transcript_path);
            // Records written before the daemon read titles have none, and an
            // archived session never fires the `Stop` that would fill one in. Its
            // conversation is over, so the answer cannot change: read it once here
            // rather than leaving the whole archive reading as worktree names.
            if s.title.is_none() {
                s.title = crate::store::ai_title(s.id, &s.cwd, s.transcript_path.as_deref());
            }
            inner.sessions.entry(s.id).or_insert(s);
        }
        // After the records, so each store is read for every session that exists.
        // Reads only: the sweep of gone sessions' files is the boot's, in
        // `orchd-serve`, because tests share one config dir.
        let known: HashSet<SessionId> = inner.sessions.keys().copied().collect();
        inner.queues = Durable::new(crate::queue::load_all(&known));
        inner.grills = Durable::new(crate::grill::load_all(&known));
        inner.shown = Durable::new(crate::shown::load_all(&known));
        self.restored
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// What the SPA receives, built after every hook and every state change.
    ///
    /// **Timed, and logged when slow.** Nothing else measured work inside the
    /// daemon: every slow git call was logged, while one snapshot of a
    /// 306-workspace checkout took 8.7 seconds and the log said nothing at all.
    /// The line names the sizes, because the size of the checkout is what makes
    /// a snapshot slow, and the wait for the lock apart from the work, because a
    /// slow holder of the lock and a slow snapshot have different fixes.
    pub async fn snapshot(&self) -> Snapshot {
        let asked = std::time::Instant::now();
        let inner = self.inner.read().await;
        let waited = asked.elapsed();
        let started = std::time::Instant::now();
        let snapshot = self.snapshot_from(&inner);
        let built = started.elapsed();
        if waited + built >= SLOW_SNAPSHOT {
            tracing::info!(
                workspaces = inner.workspaces.len(),
                sessions = inner.sessions.len(),
                overlaps = inner.overlaps.len(),
                stacks = inner.stacks.len(),
                "slow snapshot: built in {}ms, after {}ms waiting for the lock",
                built.as_millis(),
                waited.as_millis()
            );
        }
        snapshot
    }

    /// The snapshot, over state the caller holds. Split from [`Self::snapshot`] so
    /// the time spent building it can be told from the time spent waiting for the
    /// lock, and so a test can time the work alone.
    pub fn snapshot_from(&self, inner: &Inner) -> Snapshot {
        let now = SystemTime::now();

        let mut sessions: Vec<SessionView> = inner
            .sessions
            .values()
            .map(|s| {
                let queue = self.cfg.grill_preview.then(|| {
                    let waiting = self.waiting_on_queue(s.id);
                    inner
                        .queues
                        .get(&s.id)
                        .map(|q| q.counts(waiting))
                        .unwrap_or(crate::queue::Counts {
                            waiting,
                            ..Default::default()
                        })
                });
                let grill = self
                    .cfg
                    .grill_preview
                    .then(|| {
                        // A start outlives nothing: a session that stopped before its
                        // agent wrote round 1 never will.
                        let starting = s
                            .state
                            .is_live()
                            .then(|| inner.grill_starts.get(&s.id))
                            .flatten();
                        crate::grill::Summary::of(inner.grills.get(&s.id), starting)
                    })
                    .flatten();
                let preview = self
                    .cfg
                    .grill_preview
                    .then(|| inner.shown.get(&s.id).cloned())
                    .flatten();
                SessionView::of(s, now, queue, grill, preview)
            })
            .collect();
        // BuildFailing → YourTurn (longest wait first) → Working → Automation →
        // Archived (§9). The waiting duration is the number to optimise down.
        sessions.sort_by(|a, b| {
            a.rank
                .cmp(&b.rank)
                .then(b.waiting_ms.unwrap_or(0).cmp(&a.waiting_ms.unwrap_or(0)))
                .then(a.created_ms.cmp(&b.created_ms))
        });

        /* Asked once per workspace: the predicate walks every session, and it
        was asked twice per workspace on every push. */
        let active_ids: std::collections::HashSet<&str> = inner
            .workspaces
            .keys()
            .filter(|id| inner.is_active_workspace(id))
            .map(String::as_str)
            .collect();
        let active = |id: &str| active_ids.contains(id);
        let live_ids: std::collections::HashSet<&str> = inner
            .workspaces
            .keys()
            .filter(|id| inner.has_live_session(id))
            .map(String::as_str)
            .collect();
        let mut workspaces: Vec<WorkspaceView> = inner
            .workspaces
            .values()
            .map(|w| WorkspaceView {
                id: w.id.clone(),
                path: w.path.to_string_lossy().into_owned(),
                kind: w.kind.clone(),
                is_main: w.is_main(),
                occupant: w.occupant,
                held_by: if w.is_main() {
                    self.main_holder(inner)
                } else {
                    None
                },
                /* Sorted, because a `HashSet` hands them back in whatever order
                the last rehash left — and the page compares snapshots by their
                JSON text to decide whether to repaint. A reorder that says
                nothing new then tears down every session row and every PR row
                under the pointer. Measured: one rail rebuild in 35 idle
                seconds, this and nothing else. */
                branches: {
                    let mut b: Vec<String> = w.branches.iter().cloned().collect();
                    b.sort();
                    b
                },
                processes: w
                    .processes
                    .iter()
                    .map(|p| ProcessView {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        kind: p.kind.clone(),
                        health: p.health.clone(),
                        cwd: p.cwd.to_string_lossy().into_owned(),
                        alive: p.pty.as_ref().map(|h| h.is_alive()).unwrap_or(false),
                        exit_code: p.pty.as_ref().and_then(|h| h.exit_code()),
                        busy: !p.is_managed()
                            && p.pty.as_ref().is_some_and(|h| h.running_a_command()),
                    })
                    .collect(),
                // A managed process that died stays in `processes` as a dead tab
                // with its own restart button, so matching on the name — not on
                // liveness — is what keeps it from being listed twice.
                stopped_processes: self
                    .cfg
                    .processes_for(&w.id)
                    .iter()
                    .filter(|spec| !w.processes.iter().any(|p| p.name == spec.name))
                    .map(|spec| spec.name.clone())
                    .collect(),
                banked: w.banked.as_ref().map(|b| BankedView {
                    files: b.files,
                    at: crate::git::wip_ref(&w.id),
                }),
                branch: w.tree.branch.clone(),
                /* **In full only where it can be moving.** The lists were 486 KB of
                a 775 KB snapshot, for 200 workspaces, and every push carried all of
                them to a page that draws one. An idle workspace's list is held
                here unchanged and handed over by `/api/workspace/:id/changed`
                when its pane asks; `changed_omitted` says to ask. */
                changed: if active(&w.id) {
                    w.tree.changed.clone()
                } else {
                    Vec::new()
                },
                changed_omitted: !active(&w.id) && !w.tree.changed.is_empty(),
                changed_total: w.tree.changed_total,
                changed_since: w.tree.base.clone(),
                behind: w.tree.divergence.0,
                ahead: w.tree.divergence.1,
                unpushed: w.tree.unpushed,
                rebasing: w.tree.rebasing,
                measured: w.tree.measured,
                // Sent for every workspace, idle or not: it is a handful of rows,
                // and the rail marks a row whose pane is not open. Only between two
                // workspaces with a live session each: an archived or sessionless
                // side is nobody's to settle, and a side that has gone is dropped
                // here rather than at teardown. And only a conflict: a file both
                // changed that git merges cleanly is nothing anybody has to do.
                overlaps: inner
                    .overlaps
                    .iter()
                    // The cheap tests first: `real_conflict` walks the stacks, and
                    // run over every pair for every workspace it made one snapshot
                    // of a 306-workspace checkout take 8.7 seconds.
                    .filter(|p| p.involves(&w.id) && live_ids.contains(w.id.as_str()))
                    .filter(|p| live_ids.contains(p.other(&w.id)))
                    .filter(|p| inner.real_conflict(p))
                    .map(|p| OverlapView {
                        path: p.found.path.clone(),
                        with: p.other(&w.id).to_string(),
                        conflict: p.found.conflict,
                        told: inner.sessions.values().any(|x| {
                            x.workspace == w.id
                                && x.state.is_live()
                                && x.told_overlaps.contains(&(
                                    p.found.path.clone(),
                                    p.other(&w.id).to_string(),
                                    true,
                                ))
                        }),
                    })
                    .collect(),
                // The upper side of a stack: what it is built on, and how far the
                // lower branch has moved past it. Only between live sessions, as
                // above.
                stacked_on: inner
                    .stacked_on(&w.id)
                    .filter(|(lower, _)| {
                        live_ids.contains(w.id.as_str()) && inner.counts_as_lower(lower)
                    })
                    .map(|(lower, s)| {
                        let conflicts = inner.stack_conflicts(&w.id, &lower);
                        StackView {
                            proved: inner.direction_proved(&lower, &w.id),
                            conflicts,
                            stale: s.behind == 0 && conflicts > 0,
                            upstream: inner
                                .upstream_conflicts
                                .get(&w.id)
                                .map_or(0, |(_, f)| u32::try_from(f.len()).unwrap_or(u32::MAX)),
                            on: lower,
                            behind: s.behind,
                            base_behind: {
                                let bottom = inner.stack_bottom(&w.id);
                                inner
                                    .workspaces
                                    .get(&bottom)
                                    .filter(|_| bottom != w.id)
                                    .map_or(0, |b| b.tree.divergence.0)
                            },
                        }
                    }),
                stack_level: if live_ids.contains(w.id.as_str()) {
                    inner.stack_level(&w.id, |id| live_ids.contains(id))
                } else {
                    0
                },
                /* **Not on the upper half of a stack**, where it is the stack's to
                settle from the bottom, and its agent is never told to rebase onto
                upstream alone (`upstream_note`). Shown there as a conflict, it
                offered "Tell it now" for a note that does not exist, and the press
                answered "nothing new to tell". The Stacked card carries the count
                instead (`StackView::upstream`). */
                upstream_conflicts: inner
                    .upstream_conflicts
                    .get(&w.id)
                    .filter(|_| live_ids.contains(w.id.as_str()))
                    .filter(|_| inner.stacked_on(&w.id).is_none())
                    .map(|(_, files)| files.clone())
                    .unwrap_or_default(),
            })
            .collect();
        workspaces.sort_by(|a, b| b.is_main.cmp(&a.is_main).then(a.id.cmp(&b.id)));

        // A PR belongs to the tree that has its head checked out, and to the
        // session whose conversation is about it — two lookups, because after a
        // tree is deleted under a live session the second can answer without the
        // first.
        let mut prs: Vec<PrView> = inner
            .prs
            .iter()
            .map(|p| {
                // A head that is some other repository's branch of the same name
                // belongs to no tree and no conversation here.
                if inner.foreign_heads.contains_key(&p.number) {
                    return PrView {
                        pr: p.clone(),
                        rank: p.rank(),
                        workspace: None,
                        session: None,
                        press: inner.press_for(p, None),
                    };
                }
                let session = inner.session_on(&p.head_ref, p.number);
                let workspace = inner.workspace_on(&p.head_ref, |_| true).or_else(|| {
                    session
                        .and_then(|id| inner.sessions.get(&id))
                        .map(|s| s.workspace.clone())
                });
                PrView {
                    pr: p.clone(),
                    rank: p.rank(),
                    workspace,
                    session,
                    press: inner.press_for(p, session),
                }
            })
            .collect();
        prs.sort_by(|a, b| a.rank.cmp(&b.rank).then(b.pr.number.cmp(&a.pr.number)));

        // The same branch-set lookup the open PRs get, for the same reason: the
        // head ref is the only thing tying a PR to a workspace.
        let prs_ended: Vec<EndedPrView> = inner
            .prs_ended
            .iter()
            .map(|p| EndedPrView {
                pr: p.clone(),
                workspace: inner
                    .workspaces
                    .values()
                    .find(|w| w.branches.contains(&p.head_ref))
                    .map(|w| w.id.clone()),
            })
            .collect();

        // Already newest-first and already capped, by the poller that filled it.
        let external = inner
            .external
            .iter()
            .map(|c| ExternalView {
                id: c.id,
                workspace: c.workspace.clone(),
                title: c.title.clone(),
                last_used_ms: now
                    .duration_since(c.last_used)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0),
                may_be_live: crate::store::recently_active(c.last_used),
                agent: c.agent,
            })
            .collect();

        Snapshot {
            tracker_server: self.cfg.tracker.as_ref().map(|t| t.mcp_server.clone()),
            grill_preview: self.cfg.grill_preview,
            preview_url: self
                .cfg
                .grill_preview
                .then(|| self.cfg.preview_url.clone())
                .flatten(),
            story_prefix: self.story_link().map(|s| s.prefix.trim().to_string()),
            spare: inner.spare.ids.clone(),
            workspaces,
            sessions,
            external,
            prs,
            prs_ended,
            pr_error: inner.pr_error.clone(),
            agent_error: inner.agent_error.clone(),
            agents: inner.agents.clone(),
            resuming: self.auto_resuming.load(std::sync::atomic::Ordering::SeqCst)
                || !self
                    .pending_resume
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty(),
            default_agent: self.default_agent(inner),
            forge: self.cfg.forge,
            machine: inner.machine.clone(),
            pr_age_ms: inner.pr_poll.age_ms(now),
            pr_poll: inner.pr_poll.landed,
            pr_polling: inner.pr_poll.running,
            token_source: inner.token_source,
            reviews: inner.reviews.clone(),
            reviews_age_ms: inner.reviews_poll.age_ms(now),
            reviews_poll: inner.reviews_poll.landed,
            reviews_polling: inner.reviews_poll.running,
            automation: inner
                .automation
                .by_pr
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect(),
            repos: self.repos.clone(),
            several_in_main: self.settings().allow_several_in_main,
            upstream_ref: self.cfg.upstream_ref.clone(),
            create_run: inner.create_run.clone(),
            update: inner.update.clone(),
            self_upgrade_run: inner.self_upgrade_run.clone(),
            agent_update: inner.agent_update.clone(),
            upgrade_run: inner.upgrade_run.clone(),
            version: env!("CARGO_PKG_VERSION"),
        }
    }

    /// Record a rewrite made through the editor, so agents can be told about it.
    ///
    /// Re-recording clears `told`: a second rewrite is news again even to a
    /// session that already heard about the first.
    pub async fn record_human_edit(&self, path: PathBuf) {
        let real = std::fs::canonicalize(&path).unwrap_or(path);
        let mut inner = self.inner.write().await;
        // The map only ever grew. Each entry is small, but an edit from days ago is
        // no longer news to anybody: every session that could have read the old
        // file has either been told or has ended. A day is generous; the point is
        // a bound, not a tuning.
        inner
            .human_edits
            .retain(|_, e| e.at.elapsed().map_or(true, |d| d < HUMAN_EDIT_TTL));
        inner.human_edits.insert(
            real,
            HumanEdit {
                at: SystemTime::now(),
                told: Default::default(),
            },
        );
    }

    /// What this session's agent hears on its next prompt: only what orchd did to
    /// its branch (a restack, a stack rebase), because its commit ids changed.
    ///
    /// **Conflicts, stacks and upstream used to ride here too**, and that was the
    /// problem: they reached a session that was only reading code, and the brief
    /// had two agents negotiate in work that had nothing to do with each other.
    /// They are said at the moment they matter now, the agent's next push
    /// (`crate::push`). Handed over as `additionalContext` (measured on Claude Code
    /// 2.1.318 and Codex 0.166.0), never typed in as a turn.
    pub async fn overlap_note(&self, session: SessionId) -> Option<String> {
        self.inner
            .write()
            .await
            .sessions
            .get_mut(&session)?
            .restacked
            .take()
    }

    /// Queue `text` from session `from` for session `to`, and type it in now if
    /// `to` is idle. Answers whether it was delivered rather than queued.
    ///
    /// **Only between two sessions whose workspaces share a file.** This is the
    /// channel for settling an overlap, not a way for one agent to steer any
    /// other; a pair the daemon has not seen collide is refused.
    ///
    /// **Capped per direction at [`TELL_CAP`].** Two agents in auto mode can keep
    /// each other busy for as long as there is budget, and past a few messages the
    /// question is one for the person anyway, so the refusal says to ask them.
    pub async fn message_session(
        &self,
        from: SessionId,
        to: SessionId,
        text: &str,
    ) -> anyhow::Result<bool> {
        {
            let mut inner = self.inner.write().await;
            if from == to {
                anyhow::bail!("that is you");
            }
            let me = inner
                .sessions
                .get(&from)
                .ok_or_else(|| no_such_session(from))?;
            let them = inner.sessions.get(&to).ok_or_else(|| no_such_session(to))?;
            // A sleeping one takes the message: it queues, and the route wakes it.
            if !them.state.is_live() && !them.asleep {
                anyhow::bail!("{} is not running", crate::model::short_id(&to));
            }
            let (mine, theirs) = (me.workspace.clone(), them.workspace.clone());
            // A pair warned at an edit counts too: the warning tells the agent to
            // talk before it writes, which is before the overlap exists.
            let warned =
                |a: &crate::model::Session, ws: &str| a.edit_warned.iter().any(|(_, w)| w == ws);
            if !inner
                .overlaps
                .iter()
                .any(|p| p.involves(&mine) && p.other(&mine) == theirs)
                && !warned(me, &theirs)
                && !warned(them, &mine)
            {
                anyhow::bail!(
                    "{} has changed no file you changed; `orch tell` is for settling an overlap",
                    crate::model::short_id(&to)
                );
            }
            let sent = me.told.get(&to).copied().unwrap_or(0);
            if sent >= TELL_CAP {
                anyhow::bail!(
                    "you have sent {} {TELL_CAP} messages already; ask the user with `orch ask` instead",
                    crate::model::short_id(&to)
                );
            }
            let who = me.label().unwrap_or(&me.workspace).to_string();
            let branch = inner
                .workspaces
                .get(&mine)
                .and_then(|w| w.tree.branch.clone())
                .map(|b| format!(", branch `{b}`"))
                .unwrap_or_default();
            let left = TELL_CAP - sent - 1;
            let note = format!(
                "orchd: a message from session `{who}` (id {from}, workspace `{mine}`{branch}), \
                 which changes files you changed too:\n\n{}\n\n\
                 Reply with `orch tell {from} --text \"...\"`. You can send it {TELL_CAP} \
                 messages in all; past that, ask the user with `orch ask`.",
                text.trim()
            );
            if let Some(s) = inner.sessions.get_mut(&from) {
                *s.told.entry(to).or_insert(0) += 1;
            }
            if let Some(s) = inner.sessions.get_mut(&to) {
                s.inbox.push(note);
            }
            tracing::info!(%from, %to, left, "queued a message between overlapping sessions");
        }
        Ok(self.deliver_inbox(to).await)
    }

    /// "Tell them now" on the Conflicts card: what this session and every
    /// session it conflicts with would hear at their next push, typed in at once,
    /// mid-turn or not. Answers how many sessions were told.
    pub async fn tell_overlaps_now(&self, session: SessionId) -> anyhow::Result<usize> {
        let partners: Vec<SessionId> = {
            let inner = self.inner.read().await;
            let ws = inner
                .sessions
                .get(&session)
                .ok_or_else(|| no_such_session(session))?
                .workspace
                .clone();
            let theirs: std::collections::HashSet<&str> = inner
                .overlaps
                .iter()
                .filter(|p| p.involves(&ws) && inner.real_conflict(p))
                .map(|p| p.other(&ws))
                .collect();
            inner
                .sessions
                .values()
                .filter(|x| x.state.is_live() && theirs.contains(x.workspace.as_str()))
                .map(|x| x.id)
                .collect()
        };
        let mut told = 0;
        for id in std::iter::once(session).chain(partners) {
            if let Some(note) = self.push_brief(id).await {
                if let Some(x) = self.inner.write().await.sessions.get_mut(&id) {
                    x.inbox.push(note);
                }
            }
            if self.deliver_inbox_now(id).await.is_ok() {
                told += 1;
            }
        }
        Ok(told)
    }

    /// Type everything waiting in `id`'s inbox in now, whatever the state says:
    /// the overlap card's "Send now", pressed by somebody looking at the pane.
    ///
    /// The state check in [`Self::type_user_turn`] is there for a keystroke landing
    /// on a question or a permission prompt. The state is the daemon's guess, and
    /// a turn that ended on an escape leaves it guessing wrong with nothing to
    /// correct it; the person can see the prompt, so the person decides.
    pub async fn deliver_inbox_now(&self, id: SessionId) -> anyhow::Result<()> {
        let (pty, waiting) = {
            let mut inner = self.inner.write().await;
            let s = inner
                .sessions
                .get_mut(&id)
                .ok_or_else(|| no_such_session(id))?;
            let Some(pty) = s.pty.clone().filter(|p| p.is_alive()) else {
                anyhow::bail!("that session is not running");
            };
            if s.inbox.is_empty() {
                anyhow::bail!("no message is waiting");
            }
            (pty, std::mem::take(&mut s.inbox))
        };
        pty.type_and_send(waiting.join("\n\n").as_bytes());
        Ok(())
    }

    /// Type everything waiting in `id`'s inbox in as one turn, if `id` can take a
    /// turn now. Called when a message arrives and when a turn ends (`Stop`).
    ///
    /// A refusal from [`Self::type_user_turn`] (mid-turn, a permission prompt, an
    /// open question) puts the messages back for the next `Stop`.
    pub async fn deliver_inbox(&self, id: SessionId) -> bool {
        let waiting = {
            let mut inner = self.inner.write().await;
            match inner.sessions.get_mut(&id) {
                Some(s) if !s.inbox.is_empty() => std::mem::take(&mut s.inbox),
                _ => return false,
            }
        };
        match self.type_user_turn(id, &waiting.join("\n\n")).await {
            Ok(()) => true,
            Err(_) => {
                let mut inner = self.inner.write().await;
                if let Some(s) = inner.sessions.get_mut(&id) {
                    let newer = std::mem::replace(&mut s.inbox, waiting);
                    s.inbox.extend(newer);
                }
                false
            }
        }
    }

    /// The daemon's notes waiting in `id`'s inbox, taken for a hook to hand over: as
    /// `PostToolUse` context mid-turn, or as the reason a `Stop` keeps the turn
    /// going. Either way it reaches the agent without a turn typed in your name,
    /// which is how the pane showed every message before.
    ///
    /// **Claude Code only.** Measured on 2.1.336: both answers reach the model, and
    /// the transcript keeps them as hook output, not as a prompt. Codex runs a hook
    /// only once its hash is trusted, so it was not measured outside a session the
    /// daemon started, and its messages are still typed in by
    /// [`Self::deliver_inbox`]. An idle session fires no hook at all and is typed
    /// at the same way.
    ///
    /// Only the notes: the inbox also holds a slash command a wake brings
    /// (`/orchd:fix-pr`) and drawer output you sent, and both mean something only
    /// as a typed turn. Those stay, in order, for [`Self::deliver_inbox`].
    pub async fn take_inbox_for_hook(&self, id: SessionId) -> Option<String> {
        let mut inner = self.inner.write().await;
        let s = inner.sessions.get_mut(&id)?;
        if s.agent != crate::agent::Agent::Claude {
            return None;
        }
        let (notes, typed): (Vec<String>, Vec<String>) = std::mem::take(&mut s.inbox)
            .into_iter()
            .partition(|m| m.starts_with(DAEMON_NOTE));
        s.inbox = typed;
        (!notes.is_empty()).then(|| notes.join("\n\n"))
    }

    /// The one-off notice for a session the daemon moved, taken so it is said once.
    ///
    /// Lives beside [`Self::claim_stale_warning`] because it is the same idea and the
    /// same delivery: the daemon has something the agent must know, and a refused
    /// tool call is the only way to say it.
    pub async fn take_arrival_notice(&self, session: SessionId) -> Option<String> {
        let mut inner = self.inner.write().await;
        inner.sessions.get_mut(&session)?.arrival_notice.take()
    }

    /// Whether this session should be interrupted before writing `path`.
    ///
    /// Returns the message once per session per edit; afterwards the write is
    /// allowed, so the agent's retry after re-reading succeeds.
    ///
    /// **Only a session that could have read the old file.** The message says
    /// "after you last read it", and for a session started after the edit that is
    /// false: whatever it read was already the new file. It used to be refused all
    /// the same, on its first write to anything you had touched days before, with a
    /// message about a rewrite it never saw. So an edit older than the session is
    /// no edit to it.
    pub async fn claim_stale_warning(&self, session: SessionId, path: &Path) -> Option<String> {
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let mut inner = self.inner.write().await;
        let started = inner.sessions.get(&session).map(|s| s.created_at);
        let edit = inner.human_edits.get_mut(&real)?;
        if started.is_some_and(|since| edit.at < since) {
            return None;
        }
        if !edit.told.insert(session) {
            return None;
        }
        let ago = edit.at.elapsed().map(|d| d.as_secs()).unwrap_or(0);
        Some(format!(
            "STALE BUFFER: this file was rewritten in the orchestrator's editor {ago}s ago, \
             after you last read it. Re-read {} before writing, or you will overwrite that change.",
            real.display()
        ))
    }

    /// Whether this session should be stopped once before writing `path`, because
    /// another session that is still running changed that file first.
    ///
    /// **Before the conflict, not after it.** The overlap check finds a conflict
    /// once both sides have written it; this is the moment one side is about to,
    /// so the two can agree who changes what. Once per file and other workspace,
    /// because the warning is a refused edit and a retry has to go through.
    ///
    /// Not between the two halves of a stack, where sharing a file is the point,
    /// and not for a generated file, which is regenerated rather than merged.
    pub async fn claim_overlap_warning(&self, session: SessionId, path: &Path) -> Option<String> {
        // Who else changed it, under a read lock: the answer for nearly every edit
        // is nobody, and that has to cost no git.
        let (root, rel, others) = {
            let inner = self.inner.read().await;
            let me = inner.sessions.get(&session)?;
            let ws = me.workspace.clone();
            let root = inner.workspaces.get(&ws)?.path.clone();
            let rel = path
                .strip_prefix(&root)
                .ok()?
                .to_string_lossy()
                .into_owned();
            let others: Vec<(String, SessionId, String)> = inner
                .workspaces
                .values()
                .filter(|w| w.id != ws && w.tree.changed.iter().any(|f| f.path == rel))
                .filter(|w| !me.edit_warned.contains(&(rel.clone(), w.id.clone())))
                .filter(|w| {
                    let key = if ws < w.id {
                        (ws.clone(), w.id.clone())
                    } else {
                        (w.id.clone(), ws.clone())
                    };
                    !inner.stacks.contains_key(&key)
                })
                .filter_map(|w| {
                    let x = inner
                        .sessions
                        .values()
                        .find(|x| x.workspace == w.id && x.state.is_live())?;
                    Some((w.id.clone(), x.id, x.label().unwrap_or(&w.id).to_string()))
                })
                .collect();
            (root, rel, others)
        };
        if others.is_empty() {
            return None;
        }
        let (r, p) = (root.clone(), rel.clone());
        let generated = orchd_base::proc::run_blocking("reading attributes", move || {
            crate::diff::is_generated(&r, &p)
        })
        .await
        .unwrap_or(false);
        if generated {
            return None;
        }
        {
            let mut inner = self.inner.write().await;
            let me = inner.sessions.get_mut(&session)?;
            // Two edits of one file can both get here; only the first is held.
            let fresh: Vec<bool> = others
                .iter()
                .map(|(w, _, _)| me.edit_warned.insert((rel.clone(), w.clone())))
                .collect();
            if !fresh.contains(&true) {
                return None;
            }
        }
        let who: Vec<String> = others
            .iter()
            .map(|(_, id, name)| format!("- `{name}` (id {id})"))
            .collect();
        let first = others.first().map(|(_, id, _)| *id)?;
        Some(format!(
            "orchd: {rel} is also changed by another session that is still running:\n{}\n\
             If you change the same lines, both PRs will conflict. Agree on who changes what \
             with `orch tell {first} --text \"...\"` first if that is likely. This edit was \
             held once so you see this; retry it when you are ready.",
            who.join("\n")
        ))
    }

    // -----------------------------------------------------------------------
    // Main occupancy
    // -----------------------------------------------------------------------

    /// Who holds main, for the page: the snapshot's `held_by`.
    ///
    /// The live claimant when there is one, else [`AppState::main_in_use`], which a
    /// move of main's branch asks directly. Never the bare `occupant` field:
    /// `release_main` can lag a session's death, and `switch_main_to_pr` once
    /// trusted the field and gave the opposite answer to `claim_main` for the same
    /// question.
    pub fn main_holder(&self, inner: &Inner) -> Option<SessionId> {
        let recorded = inner
            .workspaces
            .get(MAIN)
            .and_then(|w| w.occupant)
            .filter(|id| inner.sessions.get(id).is_some_and(occupies));
        // The recorded claimant is named first, because it is the one the page has
        // drawn in main; anybody else in main — with `allow_several_in_main` a
        // live session the single field does not name, one coming back, one still
        // starting — is `main_in_use`'s answer.
        recorded.or_else(|| self.main_in_use(inner))
    }

    /// Auto-resume's intent for this session is over: it has been spawned or has
    /// exited, so its own state says whether it is live. See
    /// [`AppState::pending_resume`].
    pub fn resume_settled(&self, id: SessionId) {
        self.pending_resume
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// Reserve main for `park_main`: `None` when anybody is in it, else a guard that
    /// keeps every `claim_main` out until it drops.
    ///
    /// Asked under the state lock, so the check and the reservation are one step
    /// against `claim_main`, which reads the flag under the same lock. A claim
    /// whose session is not inserted yet counts: the claim is written before the
    /// spawn inserts the record.
    pub async fn reserve_main_for_park(&self) -> Option<ParkReservation<'_>> {
        let inner = self.inner.write().await;
        if self.main_in_use(&inner).is_some() {
            return None;
        }
        self.parking_main
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Some(ParkReservation { app: self })
    }

    /// Who is in main, or about to be: the one question every move of main's branch
    /// asks before it moves anything.
    ///
    /// [`AppState::occupancy`] of main, **and a session still starting there**
    /// ([`StartingInMain`]). A spawn into main claims first and is live only once
    /// its environment is built — `mise env`, a few hundred milliseconds — and
    /// only the park counted that window. A press of `handle` or "open in main"
    /// inside it moved main's branch under an agent that was starting, which is the
    /// bug the park's reservation was written for, still open on the other two.
    pub fn main_in_use(&self, inner: &Inner) -> Option<SessionId> {
        self.main_in_use_except(inner, None)
    }

    /// [`AppState::main_in_use`], not counting `except`: what `claim_main` asks,
    /// since a session never holds main against its own claim or resume.
    fn main_in_use_except(&self, inner: &Inner, except: Option<SessionId>) -> Option<SessionId> {
        let occupancy = self.occupancy_in(inner, MAIN);
        let other = |id: &SessionId| Some(*id) != except;
        occupancy
            .live
            .iter()
            .copied()
            .find(other)
            .or(occupancy.waiting.filter(other))
            .or_else(|| self.starting_main(except))
    }

    /// [`AppState::main_in_use`], for a caller not already holding the state.
    pub async fn main_in_use_now(&self) -> Option<SessionId> {
        let inner = self.inner.read().await;
        self.main_in_use(&inner)
    }

    /// Take the lock for moving main's branch, or `None` while another move holds
    /// it. Refused rather than queued at every caller: a second move would run on
    /// the strength of what was read before the first.
    pub fn move_main(&self) -> Option<MainMove<'_>> {
        self.swapping
            .try_lock()
            .ok()
            .map(|held| MainMove { _held: held })
    }

    /// [`AppState::move_main`] for a request: the one refusal every move of main
    /// says when another holds the lock.
    ///
    /// It was four sentences, each written beside its own `try_lock`, and the e2e
    /// flows that wait out a move match on this wording ("a swap is already
    /// running"), so it has one home. The watchers that move main on their own —
    /// a park, a restart — skip rather than refuse, and call `move_main`.
    ///
    /// A [`Refusal::Busy`](crate::model::Refusal), so the route answers 409: the
    /// same request will go through once the move in progress lands.
    pub fn move_main_or_refuse(&self) -> anyhow::Result<MainMove<'_>> {
        self.move_main().ok_or_else(|| {
            crate::model::Refusal::Busy(
                "a swap is already running; it moves main's checkout, so give it a moment \
                 and look at the rail before asking again"
                    .to_string(),
            )
            .into()
        })
    }

    /// Who is in `workspace`, by the daemon's one rule.
    ///
    /// **Every question about occupancy asks this**: refusing a second session,
    /// handing a PR verb to the session already there, what a swap or a move out
    /// of main carries, whether main may be parked or claimed, teardown's "nobody
    /// in it". There were eight answers, and they disagreed: some checked the
    /// process and some did not, and only main's counted a session auto-resume had
    /// not reached — which is how a worktree took a second agent in the resume
    /// stagger, and `orch new` a second one beside its caller.
    pub fn occupancy_in(&self, inner: &Inner, workspace: &str) -> Occupancy {
        let mut live: Vec<&Session> = inner
            .sessions
            .values()
            .filter(|s| s.workspace == workspace && occupies(s))
            .collect();
        // Oldest first, and deterministic, so a refusal names the same session
        // twice running.
        live.sort_by_key(|s| (s.created_at, s.id));
        Occupancy {
            live: live.into_iter().map(|s| s.id).collect(),
            waiting: self.waiting(inner, workspace),
        }
    }

    /// [`AppState::occupancy_in`], for a caller not already holding the state.
    pub async fn occupancy(&self, workspace: &str) -> Occupancy {
        let inner = self.inner.read().await;
        self.occupancy_in(&inner, workspace)
    }

    /// The session in `workspace` that is coming back: one auto-resume has not
    /// reached yet, one the fold put to sleep, or one stopped from outside.
    ///
    /// See [`AppState::auto_resuming`]: the first holds its tree until auto-resume
    /// is done, or a resume that failed would hold it for good. The other two hold
    /// it until they are woken or their row is closed (`api::kill_session`): their
    /// exit already kept the drawer and main for them, so letting a new session
    /// take the tree handed it both, and the wake was then refused.
    fn waiting(&self, inner: &Inner, workspace: &str) -> Option<SessionId> {
        let resuming = self.auto_resuming.load(std::sync::atomic::Ordering::SeqCst);
        let pending = self
            .pending_resume
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner
            .sessions
            .values()
            .filter(|s| {
                s.workspace == workspace
                    && !s.state.is_live()
                    && (s.asleep || s.killed.is_some() || (resuming && pending.contains(&s.id)))
            })
            .min_by_key(|s| (s.created_at, s.id))
            .map(|s| s.id)
    }

    /// Take a named lock, or `None` when somebody already holds it.
    ///
    /// The wording of the refusal belongs to the caller, so this answers with an
    /// `Option` rather than an error. Hold the [`Claim`] for as long as the thing
    /// it protects is in flight: it is given back on drop, which is what makes it
    /// safe across the `?`s in between.
    ///
    /// `async` for its callers' sake only; nothing here awaits. The set is its own
    /// `std` mutex (see [`AppState::locks_held`]), so taking and releasing are both
    /// immediate and a claim taken right after a release sees the release.
    pub fn try_claim(self: &Arc<Self>, lock: impl Into<String>) -> Option<Claim> {
        let lock = lock.into();
        let mut held = self.locks_held.lock().ok()?;
        if !held.insert(lock.clone()) {
            return None;
        }
        Some(Claim {
            app: self.clone(),
            lock,
        })
    }

    /// The one claim every press on a PR takes before it reads anything: fix,
    /// handle and review alike. One key per PR rather than per verb, because the
    /// rule that two passes never share a tree is only enforced once one of them is
    /// recorded, and a second press inside that window got past it.
    pub fn claim_pr(self: &Arc<Self>, pr: u64) -> anyhow::Result<Claim> {
        self.try_claim(format!("pr:{pr}"))
            .ok_or_else(|| anyhow::anyhow!("PR #{pr} is already starting a run; wait for it"))
    }

    /// Main is exclusive: one Claude session at a time (§2). There is no queue —
    /// the UI disables "new session in main" and shows which session holds it.
    ///
    /// `allow_several_in_main` turns the refusal off, and only the refusal. The
    /// claim is still recorded, because everything else keyed on it — the swap's
    /// hand-back, `reclaim_main`, the rail's label — is about the tree rather than
    /// about exclusivity.
    pub async fn claim_main(&self, session: SessionId) -> Result<StartingInMain<'_>> {
        let several = self.settings().allow_several_in_main;
        /* **A park in progress is waited out, not refused.** Closing the last
        session in main and opening another straight away is the ordinary way to
        start over, and the close is what starts the park — so refusing made that
        press fail whenever git was slower than the person, which on a CI runner was
        every time (e2e flow 47). The park is a few git commands; the wait is
        bounded, and only a park that hangs turns into a refusal.
        Registered before the flag is read, so a park that ends in between still
        wakes this, and read under the state lock, which is where the park sets it. */
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut inner = loop {
            let done = self.park_done.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            let inner = self.inner.write().await;
            if !self.parking_main.load(std::sync::atomic::Ordering::SeqCst) {
                break inner;
            }
            drop(inner);
            if tokio::time::timeout_at(deadline, done).await.is_err() {
                bail!("main is still going back to its base; try again when it has");
            }
        };
        /* **The recorded claim, and then anybody live in main**, the fallback
        `main_holder` has too. The setting applies on save now, so it can be
        turned off while two sessions share main, and then the claim names only
        the last one to take it. When that one exits the slot reads empty while
        the other is still working, and a third came in with the setting off. The
        swap is not refused by this: it moves the outgoing session out before the
        incoming one claims, and a resume claims under its own id. */
        let held = inner
            .workspaces
            .get(MAIN)
            .and_then(|w| w.occupant)
            .filter(|id| *id != session && inner.sessions.get(id).is_some_and(occupies))
            .or_else(|| self.main_in_use_except(&inner, Some(session)));
        if let Some(holder) = held {
            if holder != session && !several {
                bail!("main is occupied by session {holder}");
            }
        }
        if let Some(w) = inner.workspaces.get_mut(MAIN) {
            w.occupant = Some(session);
        }
        // Marked under the same lock as the claim, so nothing can see one without
        // the other.
        self.starting_in_main
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session);
        Ok(StartingInMain { app: self, session })
    }

    /// A session that has claimed main and is still starting, other than `except`.
    /// Lowest id first, so a refusal names the same one twice running.
    fn starting_main(&self, except: Option<SessionId>) -> Option<SessionId> {
        self.starting_in_main
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .filter(|id| Some(*id) != except)
            .min()
    }

    /// Take main's claim again, for a session that already holds it, if it has been
    /// dropped in the meantime.
    ///
    /// `claim_main` runs before anything is created, so a refusal costs no worktree
    /// and no pty. But a relocation resumes under the *same session id*, so between
    /// that claim and the record being installed the map still describes the *old*
    /// session — and its exit watcher is entitled to settle it, which calls
    /// `release_main`, which keys on the id and so hands back the claim the incoming
    /// session had already taken. Main then holds a live agent with no occupant
    /// recorded, and that is the value `switch_main_to_pr` reads to decide it may
    /// move the checkout under it. Found by driving a two-way swap end to end; it
    /// reproduced about one run in four.
    ///
    /// Only an *empty* slot is filled. A slot held by somebody else is a real
    /// conflict that `claim_main` was supposed to catch, and quietly stealing it
    /// would turn one bug into a worse one.
    pub async fn reclaim_main(&self, session: SessionId) {
        let mut inner = self.inner.write().await;
        if let Some(w) = inner.workspaces.get_mut(MAIN) {
            if w.occupant.is_none() {
                w.occupant = Some(session);
            }
        }
    }

    pub async fn release_main(&self, session: SessionId) {
        let mut inner = self.inner.write().await;
        if let Some(w) = inner.workspaces.get_mut(MAIN) {
            if w.occupant == Some(session) {
                w.occupant = None;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Workspaces
    // -----------------------------------------------------------------------

    pub async fn register_worktree(&self, name: &str, path: PathBuf, branch: Option<String>) {
        let mut inner = self.inner.write().await;
        let mut branches = HashSet::new();
        if let Some(b) = branch.clone() {
            branches.insert(b);
        }
        inner
            .workspaces
            .entry(name.to_string())
            .or_insert(Workspace {
                id: name.to_string(),
                path,
                kind: WorkspaceKind::Worktree {
                    name: name.to_string(),
                },
                branches,
                processes: Vec::new(),
                occupant: None,
                // A re-registered id starts from nothing measured, which is the
                // whole point of the tree living here: the old incarnation's
                // numbers went with it. Except the branch, which the caller just
                // read off git: the sweep that measures the rest runs off the boot
                // path, and a fix run asking who holds a branch before it would cut
                // a second tree for a branch this one has checked out.
                tree: crate::model::Tree {
                    branch,
                    ..Default::default()
                },
                // Adopted from the refs at boot, not guessed here: a tree this
                // daemon has never seen may still have work banked in it.
                banked: None,
            });
    }

    /// Install the run observer. Once per process, by the composition root.
    ///
    /// A second call is ignored rather than refused: nothing here is worth failing
    /// a start over, and the first caller is the only one that ever runs.
    pub fn observe_runs(&self, f: RunObserver) {
        let _ = self.run_observer.set(f);
    }

    /// Tell whoever started this run that it is over. Nothing to do if nobody is
    /// listening, which is every unit test.
    pub async fn run_ended(self: &Arc<Self>, exit: RunExit) {
        if let Some(f) = self.run_observer.get() {
            f(Arc::clone(self), exit).await;
        }
    }

    pub async fn workspace_path(&self, id: &str) -> Option<PathBuf> {
        self.inner
            .read()
            .await
            .workspaces
            .get(id)
            .map(|w| w.path.clone())
    }

    /// Which workspace an absolute path belongs to.
    ///
    /// Longest match wins so a path inside `.claude/worktrees/<name>` is
    /// attributed to that worktree rather than to main, which contains it.
    pub async fn workspace_for_path(&self, path: &Path) -> Option<WorkspaceId> {
        self.inner.read().await.workspace_for_path(path)
    }

    /// Drop a branch a workspace gave away in a swap.
    ///
    /// `reconcile` only ever *adds* to a workspace's branch set. Nothing asks the
    /// set who holds a branch any more — that is [`Inner::workspace_on`], off what
    /// is checked out now — but teardown's preflight reads it for unpushed work,
    /// and a branch that moved to main with its commits is main's to lose now.
    ///
    /// **And remembered as given away**, because a `reconcile` already measuring
    /// this tree read the old branch before the move and writes it after: `reconcile`
    /// only ever adds to the set, so it put the base straight back, and the tree went
    /// on claiming main's branch (e2e flow 18, on a slow macOS runner). Kept a
    /// minute, which is longer than any one measurement.
    pub async fn forget_branch(&self, workspace: &str, branch: &str) {
        let mut inner = self.inner.write().await;
        if let Some(w) = inner.workspaces.get_mut(workspace) {
            w.branches.remove(branch);
        }
        let now = std::time::Instant::now();
        inner
            .released
            .retain(|_, at| now.duration_since(*at) < std::time::Duration::from_secs(60));
        inner
            .released
            .insert((workspace.to_string(), branch.to_string()), now);
    }

    /// Who is mid-turn in this workspace, named the way the rail names them.
    ///
    /// The refusal every route that writes into a tree owes: staging under a
    /// working agent, swapping the checkout beneath it or rebasing while it works
    /// all change what its next command sees. Three routes each spelled this
    /// filter out by hand, and the distinction it turns on — `is_busy`, not
    /// `is_live` — has been got wrong here before.
    ///
    /// A name rather than a bool because two of the three say who, and a refusal
    /// that names the session is the one you can act on.
    pub async fn busy_session_in(&self, workspace: &str) -> Option<String> {
        let inner = self.inner.read().await;
        inner
            .sessions
            .values()
            .find(|s| s.workspace == workspace && s.state.is_busy())
            .map(|s| {
                s.label()
                    .map(str::to_owned)
                    .unwrap_or_else(|| crate::model::short_id(&s.id))
            })
    }

    /// Record what a workspace has banked, or that it has nothing.
    ///
    /// The daemon's copy of a fact that lives in a git ref. Written by whoever
    /// moved the ref, in the same breath, so the strip in the pane and the object
    /// in the repository cannot disagree for longer than one request.
    pub async fn set_banked(&self, workspace: &str, banked: Option<crate::model::Bank>) {
        let mut inner = self.inner.write().await;
        if let Some(w) = inner.workspaces.get_mut(workspace) {
            w.banked = banked;
        }
    }

    /// What this workspace has banked, as the daemon last knew it.
    pub async fn workspace_banked(&self, workspace: &str) -> Option<crate::model::Bank> {
        let inner = self.inner.read().await;
        inner
            .workspaces
            .get(workspace)
            .and_then(|w| w.banked.clone())
    }

    /// The live half of [`AppState::occupancy`], oldest first.
    pub async fn live_sessions_in(&self, workspace: &str) -> Vec<SessionId> {
        self.occupancy(workspace).await.live
    }

    /// Everything running in a workspace nobody is in any more, by name and pty.
    ///
    /// The shells and the hand-started processes exist for the session that
    /// opened them: once it is gone they are output nobody reads and a prompt
    /// nobody types into, still holding the port and the CPU. Anything config
    /// autostarts is spared, see `is_autostart`.
    ///
    /// **Named rather than killed here**, because stopping a managed process
    /// means running its `stop_command` first and that lives in `spawn`, one layer
    /// up. This used to send a bare `SIGHUP` to each pty instead: no escalation, so
    /// anything that traps it stayed, and no `stop_command`, which is the whole
    /// reason `crate::managed::stop_managed` exists — killing the pty leaves the real
    /// process running with nothing pointing at it. Containers are still not
    /// reached, the same as at shutdown: `docker compose up` has already detached
    /// by the time its pty dies.
    pub async fn processes_to_stop(
        &self,
        workspace: &str,
    ) -> Vec<(String, Arc<crate::pty::PtyHandle>)> {
        let inner = self.inner.read().await;
        inner
            .workspaces
            .get(workspace)
            .map(|w| {
                w.processes
                    .iter()
                    .filter(|p| !self.is_autostart(workspace, &p.name))
                    .filter_map(|p| Some((p.name.clone(), p.pty.clone()?)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Does config start this process by itself?
    ///
    /// Such a process was never opened by a session, so it is not a session's to
    /// take down with it: `ng-watch` in main is meant to be running whenever the
    /// daemon is, not only while somebody happens to have a session open there.
    fn is_autostart(&self, workspace: &str, name: &str) -> bool {
        self.cfg
            .processes_for(workspace)
            .iter()
            .any(|s| s.autostart && s.name == name)
    }

    // -----------------------------------------------------------------------
    // Reconcile
    // -----------------------------------------------------------------------

    /// Re-read changed files for a workspace from git.
    ///
    /// The git half runs on a blocking thread — see the comment on it. Everything
    /// after that is the write into state, which is what has to stay here.
    ///
    /// Hooks are the primary signal (§4); this catches the Bash-driven changes
    /// no `Edit` hook reported — codegen, builds, git ops.
    pub async fn reconcile(&self, workspace: &str) -> Result<()> {
        /* **Who was live here before git was asked**, because only they may take
        the branch it answers. A session spawned while the git below runs has
        already read its branch from the tree, later than this measurement, and
        stamping the older answer over it filed the conversation under the branch
        main was on a moment before. `to_carry` then carried nothing. Seen on
        macOS, where the boot sweep's git is slow enough to straddle a spawn. */
        let (path, is_main, before) = {
            let inner = self.inner.read().await;
            let w = inner
                .workspaces
                .get(workspace)
                .ok_or_else(|| anyhow::anyhow!("unknown workspace {workspace}"))?;
            let before: std::collections::HashSet<SessionId> = inner
                .sessions
                .values()
                .filter(|s| s.workspace == workspace && s.state.is_live())
                .map(|s| s.id)
                .collect();
            (w.path.clone(), w.is_main(), before)
        };
        // Main's tree contains every worktree, so drop paths under the worktrees
        // dir; a worktree sees only its own. The prefix follows a relocated layout.
        let exclude = is_main.then(|| self.cfg.worktrees_subdir_str());
        let upstream = self.cfg.upstream_ref.clone();

        /* **Seven git processes, and they belong on a blocking thread.** They ran
        straight on the async runtime, which the rest of the codebase does not
        do — `spawn.rs` and the pollers in `lib.rs` all wrap their git calls —
        so this was an oversight rather than a decision. What it costs is not
        the pty write path, which never comes through here; it is the API and
        the snapshot push, so it read as the whole board freezing. The workspace
        watcher calls this every 15 seconds, for every workspace.

        It got worse, not better, when the boot sweep stopped being awaited:
        the sweep used to finish before `axum::serve` was even spawned, so its
        blocking was invisible. Now it runs *while* the server answers, so a
        worker held for the length of a `diff::summary` against the merge-base
        is a worker not answering requests.

        One `spawn_blocking` for the lot rather than seven, because they
        describe one moment: the file list and the divergence are meant to
        agree, and interleaving them with other work is what would let them
        disagree. */
        // Before git is asked, so a branch given away while it answers is known to
        // be newer than the answer (`forget_branch`).
        let measured_from = std::time::Instant::now();
        let measure = {
            let path = path.clone();
            let exclude = exclude.clone();
            tokio::task::spawn_blocking(move || -> Result<Measured> {
                let set = git::status(&path, exclude.as_deref(), git::Untracked::Collapsed)?;
                // Recomputed alongside the file list, so the two always describe the
                // same moment.
                let divergence = git::divergence(&path, &upstream).ok();
                let rebasing = git::rebase_in_progress(&path);
                // Branches accumulate and are never removed (§2): a PR still belongs to
                // the session that made it after you have moved on to another branch.
                let branch = git::current_branch(&path).ok();
                // Needs the branch by name — `origin/HEAD` is the base, not this branch's
                // remote — so it is measured here rather than beside the divergence.
                let unpushed = branch
                    .as_deref()
                    .map(|b| git::unpushed_count(&path, b, &upstream));

                // What this workspace changed since it branched: committed work and
                // uncommitted both, which is the question the changed-files pane asks.
                // `git status` cannot answer it — a session that commits would empty its
                // own list — so it is a diff against the merge-base, plus the untracked
                // files a diff never sees.
                //
                // Failure is empty rather than fatal: a worktree whose upstream ref has
                // not been fetched yet still has a status worth showing.
                let base = git::merge_base(&path, &upstream).ok();
                // Sorted before the truncation, so what survives is a stable prefix rather
                // than whatever order git answered in — the pane's first 500 stay the same
                // 500 across reconciles, and a file does not appear and vanish while you
                // are looking at it.
                let changed = base.as_deref().map(|b| {
                    let mut files = crate::diff::summary(&path, b)
                        .map(|s| s.files)
                        .unwrap_or_default();
                    // Which of these rows is *also* uncommitted, from the status
                    // already read above. The pane's git verbs turn on this: the
                    // list is a diff against the merge base, so most rows on a PR
                    // branch differ because of a commit and have nothing to stage
                    // or discard.
                    crate::diff::mark_worktree_state(&mut files, &set);
                    files.extend(set.untracked.iter().map(crate::model::DiffFile::untracked));
                    files.sort_by(|a, b| a.path.cmp(&b.path));
                    let total = files.len() as u32;
                    files.truncate(CHANGED_CAP);
                    (files, total)
                });
                Ok(Measured {
                    divergence,
                    rebasing,
                    branch,
                    unpushed,
                    base,
                    changed,
                })
            })
        };
        // A panic in there would otherwise surface as a `JoinError` nobody reads.
        let Measured {
            divergence,
            rebasing,
            branch,
            unpushed,
            base,
            changed,
        } = measure.await.context("measuring the tree")??;

        let mut inner = self.inner.write().await;
        let given_away = branch
            .as_ref()
            .is_some_and(|b| inner.given_away_since(workspace, b, measured_from));
        if let Some(w) = inner.workspaces.get_mut(workspace) {
            if let Some(b) = branch.clone().filter(|_| !given_away) {
                w.branches.insert(b.clone());
                // The one that is true *now*, beside the set of every one it has
                // ever held. Kept when git could not answer, like the measurements
                // below: a tree mid-rebase has no branch, and blanking it would read
                // as "this checkout is free".
                w.tree.branch = Some(b);
            }
            // Each measurement keeps its previous value when git could not
            // answer, so a transient failure (an unfetched upstream, a lock
            // contended by a session) leaves the pane as it was rather than
            // blanking it. `rebasing` is the exception: it is a plain yes/no
            // that `rebase_in_progress` always answers.
            if let Some(b) = base {
                w.tree.base = Some(b);
            }
            if let Some(c) = changed {
                let (files, total) = c;
                w.tree.changed = files;
                w.tree.changed_total = total;
            }
            if let Some(d) = divergence {
                w.tree.divergence = d;
            }
            if let Some(u) = unpushed {
                w.tree.unpushed = u;
            }
            w.tree.rebasing = rebasing;
            // Last, and unconditionally. Every measurement above keeps its
            // previous value when git could not answer, so a workspace whose
            // first reconcile half-failed is still *measured*: the pane has the
            // real answer for what git could say and defaults for the rest, which
            // is the state the fields were always allowed to be in. Holding the
            // loader up for it would leave a tree that cannot be measured showing
            // a spinner for the life of the daemon.
            w.tree.measured = true;
        }
        /* A worktree's own branch history, for a session that has none yet: one
        recorded before `Session::branches` existed. A worktree is cut for one
        conversation, so what it held is that conversation's. Never main's, whose
        history is every branch anybody ever checked out there. Sorted, because the
        set has no order and the list is read oldest first. */
        let history: Vec<String> = inner
            .workspaces
            .get(workspace)
            .filter(|w| !w.is_main())
            .map(|w| {
                let mut h: Vec<String> = w.branches.iter().cloned().collect();
                h.sort();
                h
            })
            .unwrap_or_default();
        for s in inner.sessions.values_mut() {
            if s.workspace == workspace {
                s.dirty_paths.clear();
                s.last_reconcile = Some(SystemTime::now());
                // Live only, and that is the whole of the rule. A running agent
                // that checks out another branch really has changed what its
                // conversation is about, so the record follows it. An *archived*
                // one is history: re-stamping it from the tree would erase the
                // difference between "this conversation was about that branch" and
                // "that branch happens to be here now", which is the difference a
                // swap depends on to know who travels.
                if s.state.is_live() && before.contains(&s.id) {
                    if s.branches.is_empty() {
                        s.branches.clone_from(&history);
                    }
                    if let Some(b) = branch.clone() {
                        // Kept as well as followed: `branch` is only ever the
                        // current one, and the PRs on the ones before it are still
                        // this conversation's.
                        if !s.branches.contains(&b) {
                            s.branches.push(b.clone());
                        }
                        s.branch = Some(b);
                    }
                }
            }
        }
        drop(inner);
        self.refresh_overlaps(workspace).await;
        Ok(())
    }

    /// Where `workspace`'s changes meet every other workspace's, rebuilt from the
    /// lists the reconcile just measured.
    ///
    /// Each pair is ordered by id and compared in that order, so the line stamps
    /// mean the same thing whichever side refreshed. Git runs on a blocking
    /// thread, bounded by [`crate::overlap::LINE_BUDGET`] per refresh.
    pub async fn refresh_overlaps(&self, workspace: &str) {
        if self.inner.read().await.stack_dirs.is_none() {
            let loaded = orchd_base::proc::run_blocking(
                "reading the stack directions",
                crate::store::load_stack_directions,
            )
            .await
            .unwrap_or_default();
            let mut inner = self.inner.write().await;
            if inner.stack_dirs.is_none() {
                inner.stack_dirs = Some(
                    loaded
                        .into_iter()
                        .map(|d| ((d.branches[0].clone(), d.branches[1].clone()), d.lower))
                        .collect(),
                );
            }
        }
        type Tree = (String, PathBuf, Option<String>, Vec<crate::model::DiffFile>);
        let upstream = self.cfg.upstream_ref.clone();
        let (me, others, known, known_stacks, upstream_ask, not_stacked) = {
            let inner = self.inner.read().await;
            let Some(w) = inner.workspaces.get(workspace) else {
                return;
            };
            /* **Against upstream: only behind, only live, only when it moved.** A
            branch that has every upstream commit merges into it by definition, and
            a tree nobody works in has nobody to tell. **Live includes the base of a
            stack somebody works higher up in**: a base in review often has no
            session, and it is the one branch whose conflict with upstream decides
            what the whole stack does (`crate::push`). */
            let stamp = upstream_stamp(&w.tree);
            let upstream_ask = (w.tree.divergence.0 > 0
                && !w.tree.changed.is_empty()
                && (inner.has_live_session(workspace)
                    || inner
                        .uppers_of(workspace)
                        .iter()
                        .any(|u| inner.has_live_session(u))))
            .then(|| match inner.upstream_conflicts.get(workspace) {
                Some((s, known)) if *s == stamp => Err(known.clone()),
                _ => Ok(stamp),
            });
            let tree = |w: &crate::model::Workspace| -> Tree {
                (
                    w.id.clone(),
                    w.path.clone(),
                    w.tree.base.clone(),
                    w.tree.changed.clone(),
                )
            };
            let others: Vec<Tree> = inner
                .workspaces
                .values()
                .filter(|o| o.id != workspace && o.tree.measured && !o.tree.changed.is_empty())
                .map(tree)
                .collect();
            let known: Vec<crate::overlap::Pair> = inner
                .overlaps
                .iter()
                .filter(|p| p.involves(workspace))
                .cloned()
                .collect();
            let mut known_stacks: HashMap<(String, String), crate::overlap::Stack> = inner
                .stacks
                .iter()
                .filter(|((a, b), _)| a == workspace || b == workspace)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            /* A pair with no stack in memory, but a direction remembered from
            before a restart: handed in as a `before` that carries only that, so
            `stack_of` reads the stack the right way up when git cannot say. */
            let branch_of = |id: &str| inner.workspaces.get(id).and_then(|w| w.tree.branch.clone());
            if let (Some(dirs), Some(mine)) = (inner.stack_dirs.as_ref(), branch_of(workspace)) {
                for o in &others {
                    let Some(theirs) = branch_of(&o.0) else {
                        continue;
                    };
                    let key = if workspace < o.0.as_str() {
                        (workspace.to_string(), o.0.clone())
                    } else {
                        (o.0.clone(), workspace.to_string())
                    };
                    if known_stacks.contains_key(&key) {
                        continue;
                    }
                    let pair = sorted_pair(&mine, &theirs);
                    let Some(lower) = dirs.get(&pair) else {
                        continue;
                    };
                    let lower_ws = if *lower == mine {
                        workspace.to_string()
                    } else {
                        o.0.clone()
                    };
                    known_stacks.insert(
                        key.clone(),
                        crate::overlap::Stack {
                            lower_is_a: lower_ws == key.0,
                            behind: 0,
                            lower_tip: String::new(),
                            anchor: String::new(),
                            lower_commits: 0,
                        },
                    );
                }
            }
            let not_stacked: HashMap<(String, String), [String; 2]> = inner
                .not_stacked
                .iter()
                .filter(|((a, b), _)| a == workspace || b == workspace)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            (
                tree(w),
                others,
                known,
                known_stacks,
                upstream_ask,
                not_stacked,
            )
        };
        let upstream_unchanged = matches!(upstream_ask, Some(Err(_)));
        let upstream_skipped = upstream_ask.is_none();
        let upstream_tree = me.1.clone();
        let upstream_for = upstream.clone();
        let upstream_found: Option<(UpstreamStamp, Vec<String>)> = match upstream_ask {
            None | Some(Err(_)) => None,
            Some(Ok(stamp)) => orchd_base::proc::run_blocking("merging with upstream", move || {
                crate::overlap::upstream_conflicts(&upstream_tree, &upstream_for)
            })
            .await
            .ok()
            .flatten()
            .map(|files| (stamp, files)),
        };
        let (fresh, stacks, asked) = if me.3.is_empty() {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            /* **Two at a time across the daemon** (#74). The poll's sweep is four
            wide, but a reconcile also runs from every hook and every moved HEAD, and
            each one asks git about every pair its tree shares a file with. With a
            dozen agents committing, that was git enough to make a worktree cut ten
            times slower. A closed semaphore is a daemon shutting down: go on. */
            let _gate = self.comparing.acquire().await;
            orchd_base::proc::run_blocking("comparing changed files", move || {
                let mut budget = crate::overlap::LINE_BUDGET;
                let mut pairs = Vec::new();
                let mut stacks = Vec::new();
                // The pairs asked this time and found not to be a stack, with what
                // they were asked at: see `Inner::not_stacked`.
                let mut asked: Vec<((String, String), [String; 2])> = Vec::new();
                let head = |p: &Path| {
                    orchd_base::git::git(p, &["rev-parse", "HEAD"])
                        .map(|h| h.trim().to_string())
                        .unwrap_or_default()
                };
                for other in &others {
                    let (a, b) = if me.0 < other.0 {
                        (&me, other)
                    } else {
                        (other, &me)
                    };
                    let base = a.2.as_deref().filter(|_| a.2 == b.2);
                    let before: Vec<crate::overlap::Found> = known
                        .iter()
                        .filter(|p| p.a == a.0 && p.b == b.0)
                        .map(|p| p.found.clone())
                        .collect();
                    let found =
                        crate::overlap::compare(&a.1, &a.3, &b.1, &b.3, base, &before, &mut budget);
                    /* Whether the pair is a stack, asked only of a pair that shares
                    files, and asked again only when what they share moved: it is
                    five git calls, and a reconcile runs every few seconds. */
                    let key = (a.0.clone(), b.0.clone());
                    if !found.is_empty() {
                        /* **And again when the lower head moved**, which the shared
                        files cannot be trusted to say: a commit that rewrites a line
                        keeps the counts, and "behind" stayed 0 under a lower branch
                        two commits ahead. One `rev-parse` per known stack. */
                        let moved = |st: &crate::overlap::Stack| {
                            let lower = if st.lower_is_a { &a.1 } else { &b.1 };
                            orchd_base::git::git(lower, &["rev-parse", "HEAD"])
                                .map_or(true, |h| h.trim() != st.lower_tip)
                        };
                        /* `proved`: one head contains the other right now, so
                        the direction is a fact rather than a guess from what it
                        was or how old the branches are. Only a proved direction
                        is remembered, and only a remembered one lets orchd
                        restack by itself (`restack_when_safe`). */
                        let (stack, proved) = match known_stacks.get(&key) {
                            Some(s) if found == before && !moved(s) => (Some(s.clone()), false),
                            prev => {
                                let (ha, hb) = (head(&a.1), head(&b.1));
                                let at = [ha.clone(), hb.clone()];
                                /* Not a stack at these two heads, so not one now: see
                                `Inner::not_stacked` for why the upstream is not in
                                it. A head git could not read never matches. */
                                let unchanged = prev.is_none()
                                    && at.iter().all(|h| !h.is_empty())
                                    && not_stacked.get(&key) == Some(&at);
                                let s = if unchanged {
                                    None
                                } else {
                                    crate::overlap::stack_of(&a.1, &b.1, &upstream, prev)
                                };
                                if s.is_none() {
                                    asked.push((key.clone(), at));
                                }
                                let within = |x: &str, y: &str| {
                                    orchd_base::git::git(
                                        &a.1,
                                        &["merge-base", "--is-ancestor", x, y],
                                    )
                                    .is_ok()
                                };
                                let proved = s.as_ref().is_some_and(|st| {
                                    if st.lower_is_a {
                                        within(&ha, &hb)
                                    } else {
                                        within(&hb, &ha)
                                    }
                                });
                                (s, proved)
                            }
                        };
                        if let Some(s) = stack {
                            stacks.push((key, s, proved));
                        }
                    }
                    for found in found {
                        pairs.push(crate::overlap::Pair {
                            a: a.0.clone(),
                            b: b.0.clone(),
                            found,
                        });
                    }
                }
                (pairs, stacks, asked)
            })
            .await
            .unwrap_or_default()
        };
        let mut inner = self.inner.write().await;
        inner.overlaps.retain(|p| !p.involves(workspace));
        inner.overlaps.extend(fresh);
        inner
            .stacks
            .retain(|(a, b), _| a != workspace && b != workspace);
        // Like the stacks: this refresh's answer for its own pairs replaces the last.
        inner
            .not_stacked
            .retain(|(a, b), _| a != workspace && b != workspace);
        inner.not_stacked.extend(asked);
        // Remember each proved direction by its branches, for after a restart.
        let mut learned = false;
        for ((a, b), st, _) in stacks.iter().filter(|(_, _, proved)| *proved) {
            let branch = |id: &str| inner.workspaces.get(id).and_then(|w| w.tree.branch.clone());
            let (Some(ba), Some(bb)) = (branch(a), branch(b)) else {
                continue;
            };
            let lower = if st.lower_is_a {
                ba.clone()
            } else {
                bb.clone()
            };
            let dirs = inner.stack_dirs.get_or_insert_with(HashMap::new);
            if dirs.insert(sorted_pair(&ba, &bb), lower.clone()).as_ref() != Some(&lower) {
                learned = true;
            }
        }
        inner
            .stacks
            .extend(stacks.into_iter().map(|(key, st, _)| (key, st)));
        if learned {
            let all: Vec<crate::store::StackDirection> = inner
                .stack_dirs
                .iter()
                .flatten()
                .map(|((x, y), lower)| crate::store::StackDirection {
                    branches: [x.clone(), y.clone()],
                    lower: lower.clone(),
                })
                .collect();
            tokio::task::spawn_blocking(move || {
                if let Err(e) = crate::store::save_stack_directions(&all) {
                    tracing::warn!("could not keep the stack directions: {e:#}");
                }
            });
        }
        match upstream_found {
            Some(found) => {
                inner
                    .upstream_conflicts
                    .insert(workspace.to_string(), found);
            }
            // Asked and unchanged keeps the answer; not asked (up to date, nobody
            // in it) drops it; asked and failed keeps the last one rather than
            // calling a conflict gone because git could not answer.
            None if upstream_unchanged => {}
            None if upstream_skipped => {
                inner.upstream_conflicts.remove(workspace);
            }
            None => {}
        }
        inner
            .overlaps
            .sort_by(|x, y| (&x.found.path, &x.a, &x.b).cmp(&(&y.found.path, &y.a, &y.b)));
        /* **No note from here.** A note sent from the refresh went out as a turn
        on every refresh, to a session the check wrongly found stacked on four
        branches: about 1,500 in an hour. What a stack needs is said at the
        agent's next push now (`crate::push`). */
        drop(inner);
        self.restack_when_safe(workspace).await;
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// What the SPA receives on every tick.
///
/// `TS` is derived under `cfg(test)` only, so `ts-rs` is a dev-dependency and
/// nothing about it reaches the shipped binary. `cargo test` writes
/// `web/snapshot.d.ts` from these definitions, and `web/app.js` type-checks
/// against it — which is what stops a field being renamed here and read by the
/// old name there, the way `pr_age_ms` sat unread and the divergence strip named
/// a ref it had not measured.
#[derive(Debug, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct Snapshot {
    /// The configured tracker's MCP server name, or `None` for no tracker.
    ///
    /// Here rather than on `/api/config` because it is read-only to the SPA: a
    /// tracker is three fields (`config::Tracker`), one of them a per-site host, so
    /// the settings pane shows it and does not offer it — and `Settings` leaves it
    /// out so a write of the whole struct cannot replace a hand-edited one.
    pub tracker_server: Option<String>,
    /// Whether this checkout has Grill and Preview turned on (`grill_preview` in the
    /// config). The page draws their tabs only when it is set.
    pub grill_preview: bool,
    /// The checkout's dev server address (`preview_url`), for `orch preview
    /// capture` to default to. `None` when unset or while `grill_preview` is off.
    pub preview_url: Option<String>,
    /// The story ref prefix the page underlines, `sc-`, when a usable
    /// `story_link` is set; `None` leaves story refs as plain text. The URL stays
    /// in the daemon, which builds it on the click (`/api/open/ref`).
    pub story_prefix: Option<String>,
    /// Workspaces the spare pool is holding — cut, based, and not yet anybody's.
    ///
    /// Here so the pool can be *seen*. A spare is deliberately an ordinary
    /// workspace, which makes it indistinguishable on the board from one nobody
    /// has opened; without this, the only way to tell whether a create was handed
    /// a pre-cut tree would be to time it, which is the assertion
    /// `docs/traps/e2e.md` warns against. The e2e flow reads this, and so can a
    /// person wondering why the pool is empty.
    pub spare: Vec<String>,
    pub workspaces: Vec<WorkspaceView>,
    pub sessions: Vec<SessionView>,
    /// Past conversations in this checkout that orchd never started, newest first.
    /// The rail lists them under the same fold as its own archive.
    pub external: Vec<ExternalView>,
    pub prs: Vec<PrView>,
    /// PRs that have merged or closed since this daemon started, so a session row
    /// can say which rather than silently losing its PR.
    pub prs_ended: Vec<EndedPrView>,
    /// Set when the last poll failed; the pane says so rather than showing an
    /// empty list.
    pub pr_error: Option<String>,
    /// The agent exited before its first turn and we did not stop it; see
    /// `Inner::agent_error`. The board shows it in a bar, since the session it
    /// happened to no longer exists.
    pub agent_error: Option<String>,
    /// The agents a new session can be started on. The SPA offers a choice only
    /// when there is more than one.
    pub agents: Vec<crate::agent::Agent>,
    /// Auto-resume is still bringing sessions back after a restart
    /// ([`AppState::auto_resuming`], or one is still in `pending_resume`). The
    /// rail's "stopped by the restart" card waits for it: shown while sessions
    /// were still coming back, it counted a few, then grew under your cursor.
    pub resuming: bool,
    /// What a plain `+` starts.
    pub default_agent: crate::agent::Agent,
    /// Which forge the checkout is on, so the page can name it: "open on GitHub"
    /// rather than "open on forge".
    pub forge: crate::config::ForgeKind,
    /// What the boot preflight found; see `Inner::machine`. The board shows it in
    /// a bar, because these are the causes behind panes that read `unavailable`
    /// and `off` and there is nowhere else in the window they appear.
    pub machine: Vec<crate::machine::Warning>,
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub pr_age_ms: Option<u64>,
    /// Monotonic counter of completed PR polls; see `Poll::landed`.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub pr_poll: u64,
    /// A PR fetch is running. The pane spins its refresh icon while it is,
    /// however the fetch was started.
    pub pr_polling: bool,
    pub token_source: Option<crate::forge::TokenSource>,
    pub reviews: crate::reviews::ReviewState,
    /// Age of the last completed review poll, in ms. `None` before the first.
    /// Mirrors `pr_age_ms`.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub reviews_age_ms: Option<u64>,
    /// Monotonic counter of completed review polls; see `Poll::landed`.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub reviews_poll: u64,
    pub reviews_polling: bool,
    /// Ordered, for the same reason `WorkspaceView::branches` is sorted: the page
    /// decides whether to repaint by comparing snapshot text, and a `HashMap`
    /// rehash reorders these keys without changing a word of what they say.
    #[cfg_attr(
        any(test, feature = "test-util"),
        ts(as = "std::collections::HashMap<String, crate::model::PrAutomation>")
    )]
    pub automation: BTreeMap<u64, crate::model::PrAutomation>,
    pub repos: Repos,
    /// Main may hold more than one live session (`allow_several_in_main`).
    ///
    /// Sent because the rail decides whether to offer `+` on main, and the reason
    /// it may is a setting the SPA cannot see any other way.
    pub several_in_main: bool,
    /// The base `behind`/`ahead` are measured against, e.g. `upstream/develop`.
    ///
    /// Sent because it is a setting: the divergence strip used to print the
    /// default as a literal, so on any repo that had edited it the UI named a ref
    /// the numbers did not come from.
    pub upstream_ref: String,
    /// The worktree cut in flight: which step, and what it has printed. See
    /// [`crate::model::CreateRun`].
    pub create_run: Option<crate::model::CreateRun>,
    /// A newer release than the running build, or `None`.
    pub update: Option<crate::model::UpdateInfo>,
    /// The app's own upgrade run: `running` while `mise upgrade` goes, then a tail
    /// that is empty on success. Success means *installed*, not applied — this
    /// process is still the old build, so the bar then asks for a restart.
    pub self_upgrade_run: Option<crate::model::UpgradeRun>,
    /// A newer Claude Code than the installed one, or `None`. Actionable in the
    /// UI: the upgrade cannot disturb a session already running.
    pub agent_update: Option<crate::model::AgentUpdate>,
    /// The upgrade the update bar reports on, while it runs and after it fails.
    pub upgrade_run: Option<crate::model::UpgradeRun>,
    /// The running build's own version, for the settings panel. Always here,
    /// unlike `update`, which only appears when there is something newer: "which
    /// build am I on" is a question worth answering when the answer is "the
    /// latest one".
    pub version: &'static str,
}

/// A past conversation orchd never started, as the archive draws it.
///
/// Deliberately not a [`SessionView`] with the fields blanked. There is no state
/// machine behind one, no pty, no branch and no claim on a workspace, and a row
/// that carries those as defaults is a row every reader has to remember is
/// lying. `has_transcript: false` on a conversation that plainly has one is
/// exactly the shape `isConversation` filters away.
#[derive(Debug, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct ExternalView {
    pub id: Uuid,
    /// The workspace whose directory holds the transcript, which is where a resume
    /// would put it.
    pub workspace: String,
    /// Claude Code's own `ai-title`. `None` reads as untitled in the rail: there is
    /// no name you could have given one of these, and no workspace name worth
    /// borrowing, since the workspace is on the row already.
    pub title: Option<String>,
    /// Age of the last turn. Named `_ms` for the same reason every other age is:
    /// `paintSig` drops those keys, so a clock ticking in the snapshot does not
    /// rebuild the rail.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub last_used_ms: u64,
    /// Something was writing to this conversation a moment ago, so it may still be
    /// open in a terminal ([`crate::store::recently_active`]).
    ///
    /// Sent so the rail can ask before it resumes one rather than after: the daemon
    /// refuses an unforced resume of a live conversation, and a refusal the page
    /// could have predicted is a toast with nothing you can do about it. It is as
    /// fresh as the last scan, so the two can disagree for up to a poll — the
    /// daemon's own check at the moment of the call is the one that decides.
    pub may_be_live: bool,
    pub agent: crate::agent::Agent,
}

#[derive(Debug, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct PrView {
    #[serde(flatten)]
    pub pr: crate::forge::Pr,
    pub rank: u8,
    /// The workspace that has this PR's head checked out ([`Inner::workspace_on`]).
    pub workspace: Option<String>,
    /// The live session working on this PR's head ([`Inner::session_on`]), so the
    /// row can act as a jump link.
    pub session: Option<Uuid>,
    /// What a press on the row's `handle` or `fix` would do. See [`Press`].
    pub press: Press,
}

/// What a press on a PR row's `handle` or `fix` would do, decided here so the page
/// draws it rather than re-deriving the daemon's rules.
///
/// **The page used to carry a copy of each rule**, `canPress` among them, and it
/// had to change in step with `triage` every time the hand-off learned something —
/// a session in main became pressable on 2026-11-01, in two files at once. The
/// copy also missed one entirely: a PR you may not push to showed both buttons and
/// refused on the press.
///
/// From the snapshot's own state, so no git: the press itself still locates the
/// PR afresh (`locate::locate_pr`) and refuses on what it finds, and this is what
/// the row offers until then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum Press {
    /// A press starts the job, or hands it to the conversation on the branch.
    /// `verbs` is what the PR asks for, most pressing first: `handle-review` when
    /// threads wait on you, `fix-pr` when its checks are red or it conflicts. Empty
    /// when it asks for nothing. The row draws the first; the rest are for a menu.
    Open { verbs: Vec<String> },
    /// A pass is already working on this PR, and the row goes to it: `fix-pr` for
    /// a fix run, `handle-review` for a review pane.
    Running {
        #[cfg_attr(any(test, feature = "test-util"), ts(type = "string"))]
        session: Uuid,
        command: String,
    },
    /// A press would be refused, and this is the sentence it would be refused with.
    Refused { why: String },
}

impl Inner {
    /// [`Press`] for one PR, given the session [`Inner::session_on`] found on it.
    ///
    /// In the order the press asks: a run already going is "go to it", not a
    /// refusal; then the two things no press can get past, someone else's branch
    /// and a branch you may not push to; then another pass holding the tree, which
    /// `triage::hand_to_live_session` refuses by name.
    pub fn press_for(&self, p: &crate::forge::Pr, session: Option<SessionId>) -> Press {
        if let Some(PrAutomation::Running { session, .. }) = self.automation.get(p.number) {
            return Press::Running {
                session: *session,
                command: Pass::FIX_PR.to_string(),
            };
        }
        let handling = self.sessions.values().find(|s| {
            s.state.is_live()
                && s.pass
                    .as_ref()
                    .is_some_and(|pass| pass.pr == p.number && pass.command == Pass::HANDLE_REVIEW)
        });
        if let Some(s) = handling {
            return Press::Running {
                session: s.id,
                command: Pass::HANDLE_REVIEW.to_string(),
            };
        }
        /* A pass typed into the conversation on the branch, by a press or by hand.
        It has no record of its own, so it shows as running for as long as the
        session works on the prompt that asked for it. */
        let prompted = session
            .and_then(|id| self.sessions.get(&id))
            .filter(|s| matches!(s.state, State::Working))
            .and_then(|s| Some((s.id, s.prompted_pass.clone()?)));
        if let Some((session, command)) = prompted {
            return Press::Running { session, command };
        }
        /* The same pass queued for a sleeper on the branch (`triage::hand_to_sleeper`):
        it runs once the wake types it in, and the row goes to it until then rather
        than offering a press that would queue it a second time. */
        let queued = self.sessions.values().find_map(|s| {
            let on_branch = s.branch.as_deref() == Some(p.head_ref.as_str())
                || s.prs.iter().any(|pr| pr.number == p.number);
            (s.asleep && !s.state.is_live() && on_branch)
                .then(|| s.prompted_pass.clone().map(|command| (s.id, command)))
                .flatten()
        });
        if let Some((session, command)) = queued {
            return Press::Running { session, command };
        }
        if let Some(why) = self.foreign_heads.get(&p.number) {
            return Press::Refused {
                why: cannot_open_pr(p.number, why),
            };
        }
        if let Some(why) = p.push_refusal(self.viewer.as_deref().unwrap_or_default()) {
            return Press::Refused { why };
        }
        let other_pass = session
            .and_then(|id| self.sessions.get(&id))
            .and_then(|s| s.pass.as_ref().map(|pass| (pass, &s.workspace)));
        if let Some((pass, ws)) = other_pass {
            return Press::Refused {
                why: Pass::holds_tree(&pass.command, ws),
            };
        }
        Press::Open {
            verbs: Self::verbs_for(p),
        }
    }

    /// What a PR asks for, most pressing first. Handle leads because a reviewer is
    /// waiting on it; the review pass leaves red CI alone, so a PR that needs both
    /// still needs a fix after it.
    fn verbs_for(p: &crate::forge::Pr) -> Vec<String> {
        [
            (p.needs_you, Pass::HANDLE_REVIEW),
            (p.in_trouble(), Pass::FIX_PR),
        ]
        .into_iter()
        .filter(|(asked, _)| *asked)
        .map(|(_, verb)| verb.to_string())
        .collect()
    }
}

/// An ended PR, resolved to a workspace the same way [`PrView`] is.
///
/// A separate view rather than a flag on `PrView`, because the two answer
/// different questions and nearly every reader of `prs` means "open PRs" — the
/// pane that lists them, the automation's head reconciliation, the review queue.
/// Folding ended ones into that list would have made every one of those readers
/// filter, and the one that forgot would act on a merged PR.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct EndedPrView {
    #[serde(flatten)]
    pub pr: crate::forge::EndedPr,
    /// The workspace whose branch set contains this PR's head ref, if it is still
    /// here. A merged PR whose worktree has already gone resolves to `None` and
    /// nothing draws it, which is the right answer: there is no row to tell.
    pub workspace: Option<String>,
}

/// Work banked out of a rebase's way, as the pane needs it.
///
/// The ref is sent rather than derived in the SPA, because it is the recovery a
/// person runs by hand (`git stash apply <at>`) and a second spelling of the name
/// is a second thing to keep in step.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct BankedView {
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub files: u32,
    pub at: String,
}

#[derive(Debug, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct WorkspaceView {
    pub id: String,
    pub path: String,
    pub kind: WorkspaceKind,
    pub is_main: bool,
    /// The recorded claim, as `claim_main` last wrote it. **Not** whether main is
    /// held: it can name a session that has died, and name none of several live
    /// ones. Sent for the flows that watch the claim itself.
    pub occupant: Option<Uuid>,
    /// Who holds main, by the rule the daemon refuses on ([`AppState::main_holder`]):
    /// the live claimant, else the oldest live session in main, else one auto-resume
    /// is about to bring back, else one still starting. `None` on every other
    /// workspace. The "+ main" button
    /// reads this, because a page that decided from `occupant` offered a session
    /// the daemon then refused.
    pub held_by: Option<Uuid>,
    /// Every branch this workspace has ever held, never pruned (§2).
    ///
    /// Not "what is checked out" — see `branch` for that. The two were conflated
    /// once, and the rail offered to swap with a main that was sitting on its base.
    pub branches: Vec<String>,
    /// What it has checked out now, or `None` before the first reconcile.
    pub branch: Option<String>,
    pub processes: Vec<ProcessView>,
    /// Managed processes this workspace declares that are not running — config
    /// order, names only.
    ///
    /// The drawer built its tabs from `processes` alone, so anything with
    /// `autostart: false` had no way into the app at all: the restart button the
    /// config comment points at is drawn *on a tab*, and there was no tab. A
    /// `docker compose up` you deliberately do not autostart still has to be
    /// startable.
    pub stopped_processes: Vec<String>,
    /// Uncommitted work the rebase button parked, if any is parked.
    pub banked: Option<BankedView>,
    /// Every file this workspace changed since it branched, committed work
    /// included, plus anything untracked. What the changed-files pane lists.
    ///
    /// **Capped at [`CHANGED_CAP`]**, with the real number in `changed_total`.
    /// That constant carries the measurement and the incident behind it.
    pub changed: Vec<crate::model::DiffFile>,
    /// `changed` was left out to keep the snapshot small: this workspace is idle,
    /// and its list is at `/api/workspace/:id/changed`. See
    /// [`Inner::is_active_workspace`].
    pub changed_omitted: bool,
    /// How many there really are, when `changed` is a prefix of them.
    ///
    /// Sent rather than inferred from the length, so the pane can say "500 of
    /// 5,214" instead of quietly presenting a truncation as the whole answer —
    /// the same honesty `unresolved_capped` buys the PR pane (§6).
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub changed_total: u32,
    /// The commit the above is measured from: `merge-base(upstream, HEAD)`.
    pub changed_since: Option<String>,
    /// Commits on `upstream/develop` this branch does not have. Drives the
    /// rebase affordance.
    pub behind: u32,
    pub ahead: u32,
    /// Commits its own remote does not have yet. The changes pane's pushed view
    /// fetches again when this moves, since a push changes nothing else here.
    pub unpushed: u32,
    pub rebasing: bool,
    /// Whether the four fields above have ever been measured for this workspace
    /// — see [`crate::model::Tree::measured`].
    ///
    /// The pane needs it because the first sweep no longer finishes before the
    /// window opens: without it an unmeasured worktree renders as "nothing
    /// changed", which is the one thing a changed-files pane must not say when it
    /// does not know.
    pub measured: bool,
    /// Files this workspace changed that another workspace changed too, sorted by
    /// path and then by the other workspace. See [`crate::overlap`].
    pub overlaps: Vec<OverlapView>,
    /// What this workspace is stacked on, when it is the upper half of a stack.
    pub stacked_on: Option<StackView>,
    /// Where this workspace sits in its stack, for the mark's layers: 1 for the
    /// base of a stack somebody works higher up in, 2 for the branch on it, 3
    /// for anything above that, 0 for none.
    pub stack_level: u8,
    /// Files git cannot merge between this workspace and the upstream ref, sorted.
    /// Only while somebody works in it: see `Inner::upstream_conflicts`.
    pub upstream_conflicts: Vec<String>,
}

/// How far a branch is toward merging, for deciding which side of a conflict
/// goes first ([`Inner::progress`]).
///
/// **The PR that is further along goes first**, because it is the one closer to
/// landing, and the other side adapting after it is the least work in total:
/// one rebase, once, against a branch that has stopped moving. Measured in what
/// the poll already knows: no PR, a draft, an open one, one with CI green and no
/// open threads, and one GitHub says can merge now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub score: u8,
    pub pr: Option<u64>,
    /// The words for it, as the notes say them: "#41 can merge now".
    pub says: String,
}

impl Progress {
    pub fn of(pr: Option<&crate::forge::Pr>) -> Self {
        let Some(p) = pr else {
            return Progress {
                score: 0,
                pr: None,
                says: "has no PR yet".into(),
            };
        };
        let n = p.number;
        let (score, says) = if p.is_draft {
            (1, format!("#{n} is a draft"))
        } else if p.merge_state == "CLEAN" {
            (5, format!("#{n} can merge now"))
        } else if p.checks == crate::forge::Checks::Passing
            && !p.changes_requested
            && p.unresolved == 0
        {
            (
                4,
                format!("#{n} is open, with CI green and no open threads"),
            )
        } else if p.checks == crate::forge::Checks::Passing {
            (3, format!("#{n} is open, with CI green"))
        } else {
            (2, format!("#{n} is open"))
        };
        Progress {
            score,
            pr: Some(n),
            says,
        }
    }

    /// Whether `a` goes before `b`, or `None` when nothing tells them apart.
    /// Two PRs at the same stage: the older one, which has waited longest.
    pub fn ahead(a: &Progress, b: &Progress) -> Option<bool> {
        if a.score != b.score {
            return Some(a.score > b.score);
        }
        match (a.pr, b.pr) {
            (Some(x), Some(y)) if x != y => Some(x < y),
            _ => None,
        }
    }
}

/// Two branch names in order, the key a stack's direction is kept under.
fn sorted_pair(x: &str, y: &str) -> (String, String) {
    if x < y {
        (x.to_string(), y.to_string())
    } else {
        (y.to_string(), x.to_string())
    }
}

/// What a tree measured when it was merged with upstream: behind, ahead, the
/// added and deleted line totals, and how many files changed. The merge is asked
/// again only when one of them moves, because a reconcile runs every few seconds.
pub type UpstreamStamp = [u32; 5];

fn upstream_stamp(t: &crate::model::Tree) -> UpstreamStamp {
    let sum = |f: fn(&crate::model::DiffFile) -> u32| t.changed.iter().map(f).sum::<u32>();
    [
        t.divergence.0,
        t.divergence.1,
        sum(|f| f.added),
        sum(|f| f.deleted),
        t.changed_total,
    ]
}

/// A snapshot slower than this is logged ([`AppState::snapshot`]). One is built
/// per hook, so at this cost a few busy agents already keep a core warm.
const SLOW_SNAPSHOT: std::time::Duration = std::time::Duration::from_millis(50);

/// How every note the daemon writes to an agent starts, and so how an inbox
/// entry the daemon wrote is told from one you typed.
pub const DAEMON_NOTE: &str = "orchd: ";

/// How many messages one session may send another through `orch tell`.
pub const TELL_CAP: u32 = 3;

/// One file another workspace changed as well.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct OverlapView {
    pub path: String,
    /// The other workspace's id.
    pub with: String,
    /// Whether git cannot merge the two sides of the file, not only that both
    /// changed it.
    pub conflict: bool,
    /// Whether this side's agent has been told about this file, so the card
    /// stops promising it will be.
    pub told: bool,
}

/// The branch a workspace is built on, when it is the upper half of a stack.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct StackView {
    /// The lower workspace's id.
    pub on: String,
    /// Commits on the lower branch this one does not have yet.
    pub behind: u32,
    /// Files a restack onto it will stop on.
    pub conflicts: u32,
    /// How far the base of this stack is behind the upstream ref: what the
    /// card's "Rebase the stack" would catch up on.
    pub base_behind: u32,
    /// Whether this branch carries an older version of the one under it: no new
    /// commits under it, but files the two do not agree on. The lower branch was
    /// rewritten, and a restack drops the old copies.
    pub stale: bool,
    /// Files of this branch git cannot merge with the upstream ref. A question
    /// for the whole stack, settled from its lowest branch, so it is shown here
    /// and not as a conflict of this branch.
    pub upstream: u32,
    /// Whether "built on `on`" is a fact (containment, remembered) rather than a
    /// guess from the branches' ages (`Inner::direction_proved`). The card asks
    /// before a restack on a guess.
    pub proved: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct ProcessView {
    pub id: String,
    pub name: String,
    pub kind: ProcKind,
    pub health: Health,
    pub cwd: String,
    pub alive: bool,
    pub exit_code: Option<i32>,
    /// A shell running a command, rather than open at its prompt: what the rail's
    /// arc reads for a shell, and `start_shell_tick` sends the snapshot when it
    /// changes. Always false for a declared process, whose `health` says it.
    pub busy: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct SessionView {
    pub id: Uuid,
    pub workspace: String,
    pub state: State,
    pub pass: Option<Pass>,
    /// What to call this session — the name you gave it, else Claude Code's own
    /// ai-title (`Session::label`). The panes read this and stay out of the
    /// precedence.
    pub title: Option<String>,
    /// Only the name you typed, so the rename prompt can offer it back and an
    /// empty answer can mean "go back to the ai-title" rather than "freeze it".
    pub name: Option<String>,
    /// What the agent itself calls this session ([`Session::title`]), whatever
    /// you renamed the row to. For Claude Code it is the name `ListAgents` lists
    /// and `SendMessage` addresses, so it is what the rail's `copy name` copies.
    pub agent_name: Option<String>,
    pub cwd: String,
    /// The branch this conversation is about ([`Session::branch`]), not the tree it
    /// sits in. Sent so `orch ls` can answer the question its columns could not:
    /// whether two sessions can safely work in parallel. A shared `cwd` means one
    /// git index, and two rows on one branch means one branch — and neither was
    /// visible from id, workspace and state.
    pub branch: Option<String>,
    pub rank: u8,
    /// Whether this is idle time worth counting. A session you just opened is
    /// idle but not waiting on you in the sense the rail exists to surface.
    pub wants_attention: bool,
    /// How long this session has been waiting on you. With 4-6 sessions the
    /// cost of the whole tool is measured in agent-minutes spent idle (§2).
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub waiting_ms: Option<u64>,
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub created_ms: u64,
    pub alive: bool,
    pub dirty_count: usize,
    pub boundary_violations: Vec<String>,
    pub resumable: bool,
    /// Whether a turn ever happened here — the SPA gates Fork and the nudge on it,
    /// and lists an archived row only when it is true. Named for the file it used to
    /// stat; it is now the `had_a_turn` bit, which answers the same question the
    /// callers actually meant without a per-snapshot read.
    pub has_transcript: bool,
    /// What this session is blocked on, waiting for you. The ask box over the
    /// terminal renders it; everything else ignores it.
    pub interaction: Option<Interaction>,
    /// What is staged and sent for this session's agent, and whether it is waiting
    /// in `orch wait`. `None` while `grill_preview` is off, so the page draws
    /// nothing for a feature this checkout has not turned on.
    pub queue: Option<crate::queue::Counts>,
    /// The session's grill, in summary: its title, round and how many questions are
    /// open. `None` without one, and always while `grill_preview` is off.
    pub grill: Option<crate::grill::Summary>,
    /// The page this session shows on its Preview tab, relative to its directory,
    /// and how often it was opened — a new count is the tab's cue to reload. `None`
    /// until `orch preview open`, and always while `grill_preview` is off.
    pub preview: Option<crate::shown::Shown>,
    /// The conversation this one was cut from. A fork inherits its parent's
    /// title, so without this two rows read the same and neither says why.
    pub forked_from: Option<crate::model::SessionId>,
    /// The PR this conversation was about, open or long since merged. The
    /// archive row shows it, because the forge no longer remembers it.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number | null"))]
    pub pr: Option<u64>,
    /// Every PR this session opened, oldest first. The rail names the worst of
    /// them and counts the rest; the pane header draws one chip each.
    pub prs: Vec<crate::model::SessionPr>,
    /// The PRs taken off this session by hand (`Session::prs_unlinked`), so the
    /// page's own fallback to the workspace's PR does not draw one of them back.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "Array<number>"))]
    pub prs_unlinked: Vec<u64>,
    /// Whether this session still owes you the rest of a turn. The nudge is only
    /// true of these; every other resumed session is sitting at its prompt done.
    pub interrupted: bool,
    /// Waiting to be respawned on the `claude` installed now — see
    /// [`Session::restart_queued`]. The row says so, because a session that
    /// restarts itself the moment you finish a turn is a surprise otherwise.
    pub restart_queued: bool,
    /// Ended by a signal orchd did not send; see `Session::killed`. The rail keeps
    /// the row and draws it **stopped**.
    pub killed: Option<crate::model::Killed>,
    /// Quit for a fold or for being idle, and owed a resume; see `Session::asleep`.
    /// The rail keeps the row and draws it **sleeping**.
    pub asleep: bool,
    /// Messages from other agents waiting for this session to be idle
    /// (`orch tell`). Shown so a message the daemon cannot deliver is not
    /// invisible: a turn that ended on an escape sends no `Stop`, and the state
    /// can then say busy while the pane is at its prompt.
    pub inbox: usize,
    /// Running an older Claude Code than a new session here would get — see
    /// [`Session::agent_stale`]. What the agent bar counts when it offers to
    /// restart the sessions an upgrade left behind.
    pub agent_stale: bool,
    /// Which agent runs this conversation. The pane header names it.
    pub agent: crate::agent::Agent,
    /// The id the agent knows this conversation by ([`Session::conversation_id`]),
    /// which "copy id" copies: `id` is the daemon's, and Codex has never heard of
    /// it. `None` for a Codex session that has not said its id yet.
    pub conversation_id: Option<String>,
    /// Whether the rail may offer rewind ([`crate::agent::Agent::can_rewind`]).
    /// The daemon refuses on the same answer; this only decides the menu.
    pub can_rewind: bool,
    /// The agent's background commands still running, which the row draws beside
    /// the workspace's own processes ([`Session::background`]).
    pub background: Vec<crate::model::BackgroundTask>,
}

impl Inner {
    /// Whether `workspace` gave `branch` away after `since`: a measurement from
    /// before then is older than the move and may not record it.
    pub fn given_away_since(
        &self,
        workspace: &str,
        branch: &str,
        since: std::time::Instant,
    ) -> bool {
        self.released
            .get(&(workspace.to_string(), branch.to_string()))
            .is_some_and(|at| *at >= since)
    }
}

impl SessionView {
    fn of(
        s: &Session,
        now: SystemTime,
        queue: Option<crate::queue::Counts>,
        grill: Option<crate::grill::Summary>,
        preview: Option<crate::shown::Shown>,
    ) -> Self {
        let waiting_ms = s.state.waiting_since().map(|since| {
            now.duration_since(since)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0)
        });
        SessionView {
            id: s.id,
            workspace: s.workspace.clone(),
            state: s.state.clone(),
            pass: s.pass.clone(),
            title: s.label().map(str::to_owned),
            name: s.name.clone(),
            agent_name: s.title.clone(),
            cwd: s.cwd.to_string_lossy().into_owned(),
            branch: s.branch.clone(),
            rank: s.state.rank(),
            wants_attention: s.state.wants_attention(),
            waiting_ms,
            created_ms: now
                .duration_since(s.created_at)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            alive: s.pty.as_ref().map(|h| h.is_alive()).unwrap_or(false),
            dirty_count: s.dirty_paths.len(),
            boundary_violations: s.boundary_violations.clone(),
            // Whether a turn ever happened, not whether a file exists — forking or
            // resuming a session that never had one offers something Claude answers
            // with "no conversation found". Read straight off the session rather
            // than stat'ing the transcript, so it costs nothing on a hot path that
            // runs for every session on every notify.
            has_transcript: s.has_conversation(),
            resumable: s.resumable(),
            interaction: s.interaction.clone(),
            queue,
            grill,
            preview,
            forked_from: s.forked_from,
            pr: s.pr,
            prs: s.prs.clone(),
            prs_unlinked: s.prs_unlinked.clone(),
            interrupted: s.interrupted,
            restart_queued: s.restart_queued,
            killed: s.killed,
            asleep: s.asleep,
            inbox: s.inbox.len(),
            agent_stale: s.agent_stale,
            agent: s.agent,
            conversation_id: s.conversation_id(),
            can_rewind: s.agent.can_rewind(),
            background: s.background.clone(),
        }
    }
}

impl AppState {
    /// Type text at a session as an ordinary user turn, or say why a keystroke there
    /// would mean something else.
    ///
    /// The three refusals are the states where the pty is listening for an answer
    /// rather than for a prompt: mid-turn (Claude Code submits whatever is half
    /// typed), a permission prompt (consent) and an open question (the highlighted
    /// choice). `nudge_sessions` learned them first, the drawer's hand-off second, and
    /// the rebase button's is the third caller — which is what made this one function
    /// instead of three copies of the table.
    ///
    /// **On the state, not in `api`, because it is about a session and its pty
    /// and nothing else.** It lived in `api` while only routes called it; the
    /// review hand-off in `triage` then made `api -> fix_pr -> triage -> api` a
    /// cycle the module ratchet refuses.
    pub(crate) async fn type_user_turn(&self, id: SessionId, text: &str) -> anyhow::Result<()> {
        let pty = {
            let inner = self.inner.read().await;
            let s = inner
                .sessions
                .get(&id)
                .ok_or_else(|| crate::state::no_such_session(id))?;
            let name = s.label().unwrap_or(&s.workspace).to_string();
            let Some(pty) = s.pty.clone().filter(|p| p.is_alive()) else {
                anyhow::bail!("{name} is not running — resume it first");
            };
            match &s.state {
                crate::model::State::Starting => {
                    anyhow::bail!("{name} is still starting")
                }
                // A red build is drawn over a wait, and a question under it is
                // still a question.
                crate::model::State::YourTurn { reason, .. }
                | crate::model::State::BuildFailing { covers: reason, .. } => match reason {
                    // Both take a keystroke as an answer rather than as a prompt.
                    crate::model::TurnReason::NeedsPermission => {
                        anyhow::bail!("{name} is waiting on a permission prompt; answer that first")
                    }
                    crate::model::TurnReason::AskedAQuestion => {
                        anyhow::bail!("{name} is asking you something; answer that first")
                    }
                    _ => {}
                },
                // Working, and everything else that is not a prompt: mid-turn.
                other => {
                    if other.is_busy() {
                        anyhow::bail!("{name} is mid-turn; wait for it to finish")
                    }
                }
            }
            pty
        };

        // The same two-step every typed line uses: write, wait, then send. Claude
        // Code's prompt box drops a `\r` that arrives in the same breath as the text.
        pty.type_and_send(text.as_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A branch a tree gave away while its measurement ran is not handed back by
    /// that measurement, and one given away before it started is the tree's to
    /// hold again, if git says it has it.
    #[tokio::test]
    async fn a_measurement_from_before_a_branch_was_given_away_cannot_return_it() {
        let (app, dir) = crate::testutil::app("given-away");
        let before = std::time::Instant::now();
        app.forget_branch("invoice", "main").await;
        let after = std::time::Instant::now();
        let inner = app.inner.read().await;
        assert!(
            inner.given_away_since("invoice", "main", before),
            "measured before the move"
        );
        assert!(
            !inner.given_away_since("invoice", "main", after),
            "measured after it"
        );
        assert!(
            !inner.given_away_since("other", "main", before),
            "only that tree"
        );
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn app() -> Arc<AppState> {
        crate::testutil::app("state").0
    }

    /// The same fixture with `allow_several_in_main` on.
    async fn app_sharing_main() -> Arc<AppState> {
        crate::testutil::app_with("share", r#""allow_several_in_main":true"#).0
    }

    /// Put a live session in main, the way a spawn does.
    async fn live_in_main(app: &Arc<AppState>) -> SessionId {
        let id = Uuid::new_v4();
        let mut inner = app.inner.write().await;
        let mut s = Session::new(id, MAIN.to_string(), std::path::PathBuf::from("/tmp"), None);
        s.set_state(State::Working);
        inner.sessions.insert(id, s);
        id
    }

    /// **The fallback is held to what is installed too.** The last pick defaults
    /// to Claude Code, so a checkout with only Codex on PATH started `claude`.
    #[tokio::test]
    async fn a_plain_press_never_starts_an_agent_that_is_not_installed() {
        let app = app().await;
        {
            let mut inner = app.inner.write().await;
            inner.agents = vec![crate::agent::Agent::Codex];
            inner.last_agent = crate::agent::Agent::Claude;
        }
        assert_eq!(
            app.agent_for(None).await.ok(),
            Some(crate::agent::Agent::Codex)
        );
    }

    /// **Nothing is written over the store before boot has read it.** The agent
    /// probe notified ahead of the load, and every restart where it beat the
    /// upstream fetch wrote `[]` over the records boot then read back as none.
    #[tokio::test]
    async fn a_notify_before_the_records_are_restored_writes_nothing() {
        let app = AppState::new(
            crate::testutil::test_config(),
            "t".into(),
            crate::window::Chrome::None,
        );
        let _ = live_in_main(&app).await;
        // `persisted_ids` is what a write records, read rather than the file: the
        // test binary shares one scratch store, and other tests write it too.
        let written = || app.persisted_ids.load(std::sync::atomic::Ordering::SeqCst);

        app.notify().await;
        assert_eq!(
            written(),
            0,
            "an empty board that has not loaded yet is not an empty board"
        );

        app.restore_sessions(Vec::new()).await;
        app.notify().await;
        assert_ne!(written(), 0, "and once loaded it writes");
    }

    /// **The record a shutdown writes has to carry auto-resume's intent** (#33).
    ///
    /// A session waiting its turn in the resume list has no process, so its state
    /// is not live — and `was_live` is what the *next* start filters on. Shutdown
    /// used to write `false` for every one of them, which is how a quit inside the
    /// resume window emptied the rail with no error anywhere.
    #[tokio::test]
    async fn a_session_waiting_to_be_resumed_is_recorded_as_live() {
        let app = app().await;
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), std::path::PathBuf::from("/tmp"), None);
            // Exactly what a restored record looks like before its spawn: known,
            // and not running.
            s.set_state(State::Exited);
            inner.sessions.insert(id, s);
        }

        let before = app.session_records().await;
        assert_eq!(before.len(), 1);
        assert!(
            !before[0].was_live,
            "a session nothing intends to resume is not live"
        );

        app.pending_resume
            .lock()
            .expect("the pending set")
            .insert(id);
        let during = app.session_records().await;
        assert!(
            during[0].was_live,
            "a session auto-resume has not reached yet must still be written as live"
        );

        // And the intent ends with the spawn, or a session you closed by hand
        // during the window would come back on the next start.
        app.pending_resume
            .lock()
            .expect("the pending set")
            .remove(&id);
        assert!(!app.session_records().await[0].was_live);
    }

    /// Until auto-resume reaches the session that was in main, that session holds
    /// main: nothing else may claim it or move its branch. And only until
    /// auto-resume is done, or a resume that failed would hold main for good.
    #[tokio::test]
    async fn a_session_waiting_to_resume_in_main_holds_main_until_auto_resume_ends() {
        use std::sync::atomic::Ordering::SeqCst;

        let app = app().await;
        let waiting = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(
                waiting,
                MAIN.to_string(),
                std::path::PathBuf::from("/tmp"),
                None,
            );
            s.set_state(State::Exited);
            inner.sessions.insert(waiting, s);
        }
        app.pending_resume
            .lock()
            .expect("the pending set")
            .insert(waiting);
        app.auto_resuming.store(true, SeqCst);

        assert_eq!(app.main_in_use_now().await, Some(waiting));
        app.claim_main(Uuid::new_v4())
            .await
            .expect_err("a new session must not take main from one coming back");
        app.claim_main(waiting)
            .await
            .expect("its own resume takes main");
        app.release_main(waiting).await;

        app.auto_resuming.store(false, SeqCst);
        assert_eq!(
            app.main_in_use_now().await,
            None,
            "auto-resume is done, so main is free"
        );
        app.claim_main(Uuid::new_v4())
            .await
            .expect("a resume that failed does not hold main for good");
    }

    /// Two snapshots of an unchanged daemon have to be the same bytes.
    ///
    /// **The page decides whether to repaint by comparing snapshot text.** So a
    /// field that serialises in a different order each time is a rail torn down
    /// under the pointer for a snapshot carrying no news — every session row and
    /// every PR row rebuilt, and the hover highlight on the row you are aiming at
    /// never finishing its fade.
    ///
    /// Two fields did exactly that and were fixed by hand: `WorkspaceView::branches`
    /// came off a `HashSet` unsorted, and `automation` was a `HashMap` serialised
    /// in rehash order. Fixing the third one by hand is what this test exists to
    /// stop. It is deliberately about the *whole* snapshot rather than those two,
    /// because the next one will be a field nobody is thinking about — measured
    /// idle before the fix: one rail rebuild in 35 seconds, this and nothing else.
    ///
    /// Populated rather than empty: an empty collection serialises the same way
    /// whatever holds it, so a bare fixture would pass while proving nothing.
    #[tokio::test]
    async fn a_snapshot_of_an_unchanged_daemon_is_the_same_bytes_twice() {
        let app = app().await;
        let id = live_in_main(&app).await;
        {
            let mut inner = app.inner.write().await;
            // Several branches, inserted in an order that is not their sorted one,
            // so an unsorted collection has something to get wrong.
            if let Some(w) = inner.workspaces.get_mut(MAIN) {
                for b in ["zebra", "alpha", "middle", "beta"] {
                    w.branches.insert(b.to_string());
                }
            }
            // Sixteen, inserted out of order: a `HashMap` holds its order steady
            // within one process until it rehashes, so *repeating* the snapshot
            // cannot catch one on its own — what catches it is asking whether the
            // order is **defined**, and sixteen keys coming back ascending by
            // chance is not a thing that happens.
            for pr in [
                77_u64, 3, 512, 9, 41, 8, 630, 12, 205, 1, 99, 34, 7, 888, 56, 23,
            ] {
                inner.automation.0.by_pr.insert(
                    pr,
                    crate::model::PrAutomation::Running {
                        session: uuid::Uuid::nil(),
                        started: std::time::UNIX_EPOCH,
                    },
                );
            }
        }

        /* **Compared the way the page compares them**, which means without the
        `_ms` fields. Those are durations measured when the snapshot is taken,
        so they differ on every build by construction — `paintSig` drops every
        key ending `_ms` for exactly that reason, and each one reaches the page
        as a `data-clock` node that ticks in place. Comparing raw text here
        would only ever be re-testing that a clock moves. */
        let first = serde_json::to_string(&app.snapshot().await).unwrap();
        let stable = |json: &str| {
            let mut v: serde_json::Value = serde_json::from_str(json).unwrap();
            drop_durations(&mut v);
            v
        };
        let before = stable(&first);
        for _ in 0..8 {
            let again = serde_json::to_string(&app.snapshot().await).unwrap();
            assert_eq!(
                before,
                stable(&again),
                "nothing but the clocks changed between these two snapshots, so the \
                 page must see the same thing — a collection serialising in rehash \
                 order rebuilds every row the pointer is on"
            );
        }

        /* **And the order has to be *defined*, not merely repeated.** Both halves
        are needed and neither replaces the other: the loop above catches a
        value that differs per call, and this catches a container that happens
        to be steady in one process and reorders in the next — which is what a
        `HashMap` does, and is why putting `automation` back to one still
        passed the loop. */
        let snap = app.snapshot().await;
        let ws = snap.workspaces.iter().find(|w| w.id == MAIN).unwrap();
        let mut sorted = ws.branches.clone();
        sorted.sort();
        assert_eq!(ws.branches, sorted, "branches are sorted, not hash-ordered");

        // Read the key order out of the text, because parsing it back would sort
        // the keys for us and answer a question nobody asked.
        let keys = automation_keys_in_order(&first);
        let mut ascending = keys.clone();
        ascending.sort_unstable();
        assert_eq!(
            keys, ascending,
            "the automation map has to serialise in a defined order — a `HashMap` \
             here reorders on a rehash and rebuilds every row for a snapshot that \
             says the same thing"
        );
        assert_eq!(
            keys.len(),
            16,
            "the fixture's records all have to be in there"
        );
        let _ = id;
    }

    /// Strip every `_ms` field, the way `paintSig` does before the page compares.
    fn drop_durations(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(map) => {
                map.retain(|k, _| !k.ends_with("_ms"));
                for inner in map.values_mut() {
                    drop_durations(inner);
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(drop_durations),
            _ => {}
        }
    }

    /// The `automation` keys, in the order the JSON actually lists them.
    ///
    /// Read out of the text rather than parsed, because `serde_json` would sort
    /// the keys on the way in and answer a question nobody asked. Depth-counted,
    /// because each value is itself an object — splitting on the first `}` finds
    /// one key and the length assertion above is what says so.
    fn automation_keys_in_order(json: &str) -> Vec<u64> {
        let mark = "\"automation\":{";
        let at = json.find(mark).expect("a snapshot carries automation");
        let body = &json[at + mark.len()..];
        let mut keys = Vec::new();
        let mut depth = 0i32;
        let mut rest = body;
        while let Some(i) = rest.find(['{', '}', '"']) {
            match rest.as_bytes()[i] {
                b'{' => {
                    depth += 1;
                    rest = &rest[i + 1..];
                }
                b'}' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    rest = &rest[i + 1..];
                }
                _ => {
                    let after = &rest[i + 1..];
                    let end = after.find('"').unwrap_or(0);
                    // A key at the top level of this object, not one inside a value.
                    if depth == 0 && after[end + 1..].starts_with(':') {
                        if let Ok(n) = after[..end].parse() {
                            keys.push(n);
                        }
                    }
                    rest = &after[end + 1..];
                }
            }
        }
        keys
    }

    #[tokio::test]
    async fn main_is_exclusive_by_default_and_shared_when_the_setting_says_so() {
        let app = app().await;
        let first = live_in_main(&app).await;
        app.claim_main(first).await.unwrap();
        assert!(
            app.claim_main(Uuid::new_v4()).await.is_err(),
            "one checkout, one index: the default has to refuse"
        );

        let shared = app_sharing_main().await;
        let first = live_in_main(&shared).await;
        shared.claim_main(first).await.unwrap();
        let second = live_in_main(&shared).await;
        shared
            .claim_main(second)
            .await
            .expect("allow_several_in_main lifts the refusal");
        assert_eq!(
            shared.inner.read().await.workspaces[MAIN].occupant,
            Some(second),
            "the claim is still recorded; only the refusal is off"
        );
    }

    /// Turning the setting off with two sessions in main must not let a third in
    /// once the one the claim names has gone.
    #[tokio::test]
    async fn turning_sharing_off_keeps_a_third_session_out() {
        let shared = app_sharing_main().await;
        let one = live_in_main(&shared).await;
        let two = live_in_main(&shared).await;
        shared.claim_main(one).await.unwrap();
        shared.claim_main(two).await.unwrap();

        let mut off = shared.settings();
        off.allow_several_in_main = false;
        assert!(
            !shared.replace_settings(off),
            "this setting needs no restart"
        );

        {
            let mut inner = shared.inner.write().await;
            if let Some(s) = inner.sessions.get_mut(&two) {
                s.set_state(State::Exited);
            }
        }
        shared.release_main(two).await;
        assert!(
            shared.claim_main(Uuid::new_v4()).await.is_err(),
            "`one` is still working in main, and sharing is off"
        );
        // And the session still in there may take the claim back.
        assert!(shared.claim_main(one).await.is_ok());
    }

    /// What must *not* be relaxed. `switch_main_to_pr` and the swap ask
    /// `main_in_use` before moving the checkout, and with several sessions the
    /// single `occupant` field can name none of the live ones — a released claim
    /// with somebody still working there would have read as an empty main.
    #[tokio::test]
    async fn a_session_in_main_holds_it_even_when_the_claim_names_nobody() {
        let shared = app_sharing_main().await;
        let one = live_in_main(&shared).await;
        let two = live_in_main(&shared).await;
        shared.claim_main(one).await.unwrap();
        shared.claim_main(two).await.unwrap();

        // The first one exits and hands the claim back, which it does by id.
        {
            let mut inner = shared.inner.write().await;
            if let Some(s) = inner.sessions.get_mut(&two) {
                s.set_state(State::Exited);
            }
        }
        shared.release_main(two).await;
        assert_eq!(shared.inner.read().await.workspaces[MAIN].occupant, None);

        assert_eq!(
            shared.main_in_use_now().await,
            Some(one),
            "somebody is still working in main, so the checkout must not move"
        );
    }

    /// The three cases `reclaim_main` has to tell apart.
    ///
    /// It exists because a relocation reuses the session id, so the outgoing
    /// session's exit watcher releases the claim the incoming one has already
    /// taken — leaving a live agent in main with no occupant recorded, which is
    /// what `switch_main_to_pr` reads before moving the checkout. Filling an empty
    /// slot repairs that. Taking one that somebody else holds would be a worse bug
    /// than the one it fixes, so it does not.
    #[tokio::test]
    async fn reclaiming_main_fills_an_empty_slot_and_never_takes_someone_elses() {
        let app = app().await;
        let (mine, theirs) = (Uuid::new_v4(), Uuid::new_v4());

        // The case this is for: the claim was dropped from under a live session.
        app.reclaim_main(mine).await;
        assert_eq!(app.inner.read().await.workspaces[MAIN].occupant, Some(mine));

        // Already ours, so nothing to do and nothing changes.
        app.reclaim_main(mine).await;
        assert_eq!(app.inner.read().await.workspaces[MAIN].occupant, Some(mine));

        // Held by somebody else: left alone, because that is a real conflict and
        // `claim_main` is the thing that refuses it.
        app.reclaim_main(theirs).await;
        assert_eq!(
            app.inner.read().await.workspaces[MAIN].occupant,
            Some(mine),
            "reclaim must never steal main"
        );
    }

    /// A stale occupant — the session gone but `release_main` not yet run — must
    /// read as unoccupied, the same answer `claim_main` gives, so the two never
    /// disagree about whether main is free.
    #[tokio::test]
    async fn a_dead_occupant_leaves_main_free() {
        let app = app().await;
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), std::path::PathBuf::from("/tmp"), None);
            s.set_state(State::Exited); // gone, but still the recorded occupant
            inner.sessions.insert(id, s);
            if let Some(w) = inner.workspaces.get_mut(MAIN) {
                w.occupant = Some(id);
            }
        }
        assert_eq!(
            app.main_in_use_now().await,
            None,
            "a dead occupant does not hold main"
        );
        // And a claim succeeds, proving the two readers agree main is free.
        assert!(app.claim_main(Uuid::new_v4()).await.is_ok());
    }

    /// The one occupancy rule, in every workspace alike: live state with no pid
    /// yet occupies (the spawn window), live state with a dead pid does not (§8b),
    /// a session auto-resume has not reached occupies until auto-resume ends, and
    /// a sleeper or a stopped row occupies until it is woken or closed.
    #[tokio::test]
    async fn occupancy_is_one_rule_for_every_workspace() {
        use std::sync::atomic::Ordering::SeqCst;

        // A pid that has certainly exited: a child we started and reaped.
        let dead = {
            let mut child = std::process::Command::new("true")
                .spawn()
                .expect("true runs");
            let pid = child.id();
            child.wait().expect("reaped");
            pid
        };
        let app = app().await;
        let (spawning, crashed, waiting) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        {
            let mut inner = app.inner.write().await;
            for (id, ws, state, pid) in [
                (spawning, "a", State::Starting, None),
                (crashed, "b", State::Working, Some(dead)),
                (waiting, "c", State::Exited, None),
            ] {
                let mut s =
                    Session::new(id, ws.to_string(), std::path::PathBuf::from("/tmp"), None);
                s.set_state(state);
                s.pid = pid;
                inner.sessions.insert(id, s);
            }
        }
        app.pending_resume
            .lock()
            .expect("the pending set")
            .insert(waiting);
        app.auto_resuming.store(true, SeqCst);

        assert_eq!(
            app.occupancy("a").await.live,
            vec![spawning],
            "a session the spawn has recorded holds its tree before its pty exists"
        );
        assert!(
            app.occupancy("b").await.is_empty(),
            "a live state over a dead process holds nothing"
        );
        assert_eq!(app.occupancy("c").await.holder(), Some(waiting));

        app.auto_resuming.store(false, SeqCst);
        assert!(
            app.occupancy("c").await.is_empty(),
            "a resume that never came holds nothing once auto-resume is over"
        );

        // A sleeper and a row stopped from outside are coming back too, and their
        // exit kept the drawer and main for them, so the tree stays theirs until
        // they wake or their row is closed.
        let (asleep, stopped) = (Uuid::new_v4(), Uuid::new_v4());
        {
            let mut inner = app.inner.write().await;
            for (id, ws) in [(asleep, "d"), (stopped, "e")] {
                let mut s =
                    Session::new(id, ws.to_string(), std::path::PathBuf::from("/tmp"), None);
                s.set_state(State::Exited);
                inner.sessions.insert(id, s);
            }
            inner.sessions.get_mut(&asleep).expect("asleep").asleep = true;
            inner.sessions.get_mut(&stopped).expect("stopped").killed =
                Some(crate::model::Killed::Outside);
        }
        assert_eq!(app.occupancy("d").await.holder(), Some(asleep));
        assert_eq!(app.occupancy("e").await.holder(), Some(stopped));
        app.with_session(asleep, |s| s.asleep = false).await;
        assert!(
            app.occupancy("d").await.is_empty(),
            "a closed row holds nothing"
        );
    }

    /// Main is in use while a session in it is live, being resumed, or claimed and
    /// still starting — the window where only the park used to look, and `handle`
    /// or "open in main" could move main's branch under an agent coming up.
    #[tokio::test]
    async fn main_is_in_use_from_the_claim_not_from_the_insert() {
        let app = app().await;
        assert_eq!(app.main_in_use_now().await, None);

        let starting = Uuid::new_v4();
        let start = app.claim_main(starting).await.expect("main is free");
        assert_eq!(
            app.main_in_use_now().await,
            Some(starting),
            "a claimed session still building its environment holds main"
        );
        app.claim_main(Uuid::new_v4())
            .await
            .expect_err("a second claim must not overwrite one still starting");
        drop(start);
        app.release_main(starting).await;
        assert_eq!(
            app.main_in_use_now().await,
            None,
            "a finished start holds nothing"
        );

        // A resume keeps its id, so the stopped record is there while it starts —
        // the case reading "no record yet" as "starting" missed.
        let back = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(back, MAIN.to_string(), "/tmp".into(), None);
            s.set_state(State::Exited);
            inner.sessions.insert(back, s);
        }
        let resuming = app.claim_main(back).await.expect("main is free");
        assert_eq!(app.main_in_use_now().await, Some(back));
        drop(resuming);
        app.release_main(back).await;

        let live = live_in_main(&app).await;
        assert_eq!(app.main_in_use_now().await, Some(live));
    }

    /// A park reserves main in the same step as it finds main empty, and a claim
    /// waits until it is done — not refused, because closing the last session in
    /// main and opening another at once is ordinary. A claim already written, whose
    /// session is not inserted yet, keeps the park out — the window the park used to
    /// switch main in.
    #[tokio::test]
    async fn a_park_and_a_claim_cannot_both_have_main() {
        let app = app().await;
        let reserved = app.reserve_main_for_park().await.expect("main is empty");
        let claimant = Uuid::new_v4();
        let claim = {
            let app = app.clone();
            tokio::spawn(async move { app.claim_main(claimant).await.map(drop) })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            !claim.is_finished(),
            "a claim during the park must wait for it"
        );
        drop(reserved);
        claim
            .await
            .expect("the claim task ran")
            .expect("the park is over, so the waiting claim goes through");
        let start = app.claim_main(claimant).await.expect("its own claim again");
        assert!(
            app.reserve_main_for_park().await.is_none(),
            "a claim whose session is still being spawned holds main"
        );
        drop(start);
    }

    /// An open row names what the PR asks for, handle before fix, and nothing for
    /// a PR that asks for nothing.
    #[tokio::test]
    async fn an_open_press_names_what_the_pr_asks_for() {
        let app = app().await;
        let pr =
            |needs_you: bool, checks: crate::forge::Checks, mergeable: &str| crate::forge::Pr {
                head_repo: Some("acme/repo".into()),
                head_pushable: Some(true),
                needs_you,
                checks,
                mergeable: mergeable.into(),
                ..crate::testutil::pr(9)
            };
        let mut inner = app.inner.write().await;
        inner.viewer = Some("me".into());
        let verbs = |p| match inner.press_for(&p, None) {
            Press::Open { verbs } => verbs,
            other => panic!("not open: {other:?}"),
        };
        use crate::forge::Checks::{Failing, Passing};
        assert!(verbs(pr(false, Passing, "MERGEABLE")).is_empty());
        assert_eq!(verbs(pr(true, Passing, "MERGEABLE")), [Pass::HANDLE_REVIEW]);
        assert_eq!(verbs(pr(false, Failing, "MERGEABLE")), [Pass::FIX_PR]);
        assert_eq!(verbs(pr(false, Passing, "CONFLICTING")), [Pass::FIX_PR]);
        assert_eq!(
            verbs(pr(true, Failing, "MERGEABLE")),
            [Pass::HANDLE_REVIEW, Pass::FIX_PR]
        );
    }

    /// What a PR row offers, in the order a press asks: a run already going is
    /// "go to it", then someone else's branch and a branch you may not push to are
    /// refused, then another pass holding the tree, and only then is it open.
    #[tokio::test]
    async fn a_pr_row_offers_what_a_press_would_do() {
        let app = app().await;
        let pr = |n: u64, pushable: bool| crate::forge::Pr {
            head_ref: format!("feature/{n}"),
            head_repo: Some("acme/repo".into()),
            head_pushable: Some(pushable),
            ..crate::testutil::pr(n)
        };
        let mut inner = app.inner.write().await;
        inner.viewer = Some("me".into());
        assert_eq!(
            inner.press_for(&pr(1, true), None),
            Press::Open { verbs: vec![] }
        );
        assert!(
            matches!(inner.press_for(&pr(2, false), None), Press::Refused { why } if why.contains("cannot push")),
            "a branch you may not push to offered a button"
        );
        inner
            .foreign_heads
            .insert(3, "its head is someone else's".into());
        assert!(matches!(
            inner.press_for(&pr(3, true), None),
            Press::Refused { .. }
        ));

        // A review pane on #4 is "go to it", whatever else holds the branch.
        let pane = Uuid::new_v4();
        let mut s = Session::new(
            pane,
            "pr-4".into(),
            "/tmp".into(),
            Some(Pass {
                pr: 4,
                command: Pass::HANDLE_REVIEW.into(),
            }),
        );
        s.set_state(State::Working);
        inner.sessions.insert(pane, s);
        assert_eq!(
            inner.press_for(&pr(4, true), Some(pane)),
            Press::Running {
                session: pane,
                command: Pass::HANDLE_REVIEW.into()
            }
        );
        // The same pane holding #5's branch is another pass: refused by name.
        assert!(
            matches!(inner.press_for(&pr(5, true), Some(pane)), Press::Refused { why } if why.contains("handle-review")),
        );
    }

    /// A fix typed into the conversation on the branch shows as running while
    /// that prompt is worked on, and the row offers the button again after.
    #[tokio::test]
    async fn a_prompted_fix_shows_as_running_until_the_turn_ends() {
        let app = app().await;
        let pr = crate::forge::Pr {
            head_ref: "feature/6".into(),
            head_repo: Some("acme/repo".into()),
            head_pushable: Some(true),
            ..crate::testutil::pr(6)
        };
        let mut inner = app.inner.write().await;
        inner.viewer = Some("me".into());
        let id = Uuid::new_v4();
        let mut s = Session::new(id, "feature-6".into(), "/tmp".into(), None);
        s.set_state(State::Working);
        s.prompted_pass = Pass::prompted("/orchd:fix-pr 6").map(str::to_string);
        inner.sessions.insert(id, s);
        assert_eq!(
            inner.press_for(&pr, Some(id)),
            Press::Running {
                session: id,
                command: Pass::FIX_PR.into()
            }
        );
        if let Some(s) = inner.sessions.get_mut(&id) {
            s.set_state(State::YourTurn {
                reason: TurnReason::TurnComplete,
                since: SystemTime::now(),
            });
        }
        assert_eq!(
            inner.press_for(&pr, Some(id)),
            Press::Open { verbs: vec![] }
        );

        // Queued for a sleeper on the branch, it is running too: the row goes to
        // the sleeper rather than offering a press that would queue it again.
        if let Some(s) = inner.sessions.get_mut(&id) {
            s.set_state(State::Exited);
            s.asleep = true;
            s.branch = Some("feature/6".into());
            s.prompted_pass = Some(Pass::FIX_PR.into());
        }
        assert_eq!(
            inner.press_for(&pr, None),
            Press::Running {
                session: id,
                command: Pass::FIX_PR.into()
            }
        );
    }

    /// The page is handed the holder the daemon refuses on, not the bare claim: a
    /// dead claimant holds nothing, and a live session the claim does not name
    /// holds main all the same.
    #[tokio::test]
    async fn the_snapshot_says_who_holds_main_by_the_daemons_rule() {
        let app = app().await;
        let held = |snap: Snapshot| {
            snap.workspaces
                .into_iter()
                .find(|w| w.is_main)
                .and_then(|w| w.held_by)
        };
        let dead = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(
                dead,
                MAIN.to_string(),
                std::path::PathBuf::from("/tmp"),
                None,
            );
            s.set_state(State::Exited);
            inner.sessions.insert(dead, s);
            if let Some(w) = inner.workspaces.get_mut(MAIN) {
                w.occupant = Some(dead);
            }
        }
        assert_eq!(
            held(app.snapshot().await),
            None,
            "a dead claim holds nothing"
        );

        let live = live_in_main(&app).await;
        assert_eq!(
            held(app.snapshot().await),
            Some(live),
            "unclaimed, and live"
        );
        assert_eq!(held(app.snapshot().await), app.main_in_use_now().await);
    }

    #[tokio::test]
    async fn an_agent_is_warned_once_then_allowed_through() {
        let app = app().await;
        let dir = crate::testutil::scratch("warn");
        let f = dir.join("a.txt");
        std::fs::write(&f, "x").unwrap();

        let s1 = Uuid::new_v4();
        // Nothing recorded yet, so an ordinary edit is never gated.
        assert!(app.claim_stale_warning(s1, &f).await.is_none());

        app.record_human_edit(f.clone()).await;
        let first = app.claim_stale_warning(s1, &f).await;
        assert!(first.is_some(), "the agent must be told");
        assert!(first.unwrap().contains("STALE BUFFER"));

        // The retry after re-reading has to go through, or the turn stalls.
        assert!(app.claim_stale_warning(s1, &f).await.is_none());

        // A different session has not heard about it yet.
        let s2 = Uuid::new_v4();
        assert!(app.claim_stale_warning(s2, &f).await.is_some());

        // A second rewrite is news again, even to a session already told.
        app.record_human_edit(f.clone()).await;
        assert!(app.claim_stale_warning(s1, &f).await.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_file_nobody_rewrote_is_never_gated() {
        let app = app().await;
        let other = std::env::temp_dir().join("orchd-untouched.txt");
        std::fs::write(&other, "x").unwrap();
        assert!(app
            .claim_stale_warning(Uuid::new_v4(), &other)
            .await
            .is_none());
        let _ = std::fs::remove_file(&other);
    }

    /// The warning is about a file the session read before you rewrote it. A
    /// session that started *after* the rewrite read the new file, so it is owed
    /// nothing; it used to be refused its first edit of anything you had touched
    /// days earlier.
    #[tokio::test]
    async fn a_session_started_after_the_edit_is_not_warned() {
        let app = app().await;
        let dir = crate::testutil::scratch("warn-late");
        let f = dir.join("a.txt");
        std::fs::write(&f, "x").unwrap();

        app.record_human_edit(f.clone()).await;
        // Created after the edit, and recorded so the daemon knows when.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let late = Session::new(Uuid::new_v4(), MAIN.to_string(), dir.clone(), None);
        let late_id = late.id;
        app.inner.write().await.sessions.insert(late_id, late);
        assert!(
            app.claim_stale_warning(late_id, &f).await.is_none(),
            "a session that never saw the old file is not told about it"
        );

        // A session that predates the edit still is. Written straight into the map
        // with an old clock so the order is not left to timing.
        let mut early = Session::new(Uuid::new_v4(), MAIN.to_string(), dir.clone(), None);
        early.created_at = SystemTime::now() - std::time::Duration::from_secs(60);
        let early_id = early.id;
        app.inner.write().await.sessions.insert(early_id, early);
        assert!(app.claim_stale_warning(early_id, &f).await.is_some());

        // Old entries are pruned when a new one is recorded.
        {
            let mut inner = app.inner.write().await;
            let e = inner
                .human_edits
                .get_mut(&std::fs::canonicalize(&f).unwrap())
                .unwrap();
            e.at = SystemTime::now() - HUMAN_EDIT_TTL - std::time::Duration::from_secs(1);
        }
        app.record_human_edit(dir.join("b.txt")).await;
        assert!(
            !app.inner
                .read()
                .await
                .human_edits
                .contains_key(&std::fs::canonicalize(&f).unwrap()),
            "an edit past its TTL is forgotten"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The named lock: refused while held, free the moment the guard drops, and
    /// free after an early `?` return, which is the case the guard exists for.
    #[tokio::test]
    async fn a_claim_is_exclusive_and_released_by_its_guard() {
        let app = app().await;
        let held = app.try_claim("post:1").expect("first claim");
        assert!(app.try_claim("post:1").is_none(), "refused while held");
        assert!(
            app.try_claim("post:2").is_some(),
            "another name is independent"
        );
        drop(held);
        // Synchronous release: no scheduler hop between the drop and this claim.
        assert!(
            app.try_claim("post:1").is_some(),
            "free once the guard is dropped"
        );

        async fn bails_early(app: &Arc<AppState>) -> anyhow::Result<()> {
            let _claim = app
                .try_claim("post:3")
                .ok_or_else(|| anyhow::anyhow!("held"))?;
            Err::<(), _>(anyhow::anyhow!("something went wrong"))?;
            Ok(())
        }
        assert!(bails_early(&app).await.is_err());
        assert!(
            app.try_claim("post:3").is_some(),
            "the early return let go of it"
        );
    }

    /// A changeset larger than the pane can usefully list is cut down, and says so.
    ///
    /// The bound is on the *snapshot*, not the pane: `changed` is cloned per
    /// workspace into every snapshot and `notify` builds one per tool call, so an
    /// uncapped list is multiplied by the busiest loop in the daemon. A wiped
    /// repository put roughly 0.8 MB through that path several times a second.
    ///
    /// `changed_total` is asserted separately because the honesty is the point: a
    /// truncated list that reports its own length reads as a complete answer.
    #[tokio::test]
    async fn a_huge_changeset_is_capped_and_counted() {
        let dir = crate::testutil::scratch_repo("cap");
        let sh = |args: &[&str]| crate::testutil::git(&dir, args);
        std::fs::write(dir.join("seed"), "1").unwrap();
        sh(&["add", "-A"]);
        sh(&["commit", "-qm", "base"]);
        // The base the changeset is measured from. `upstream_ref` defaults to a
        // remote ref, so it is pointed at a local branch this test can make.
        sh(&["branch", "base"]);
        let n = CHANGED_CAP + 120;
        for i in 0..n {
            std::fs::write(dir.join(format!("f{i:05}.ts")), "x").unwrap();
        }
        sh(&["add", "-A"]);
        sh(&["commit", "-qm", "many"]);

        let app = crate::testutil::app_at(&dir, r#""upstream_ref":"base""#);
        app.reconcile(MAIN).await.expect("reconcile");

        let inner = app.inner.read().await;
        let tree = &inner.workspaces.get(MAIN).unwrap().tree;
        assert_eq!(tree.changed.len(), CHANGED_CAP, "the list is bounded");
        assert_eq!(
            tree.changed_total, n as u32,
            "and the real number survives it"
        );
        // Sorted before truncation, so the prefix is stable across reconciles
        // rather than whatever order git answered in.
        assert_eq!(tree.changed[0].path, "f00000.ts");

        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tree says whether it has been measured, and the pane needs it.
    ///
    /// Every other field here defaults to something that reads as a real answer —
    /// no changed files is a clean tree, `(0,0)` divergence is up to date — which
    /// was harmless only while the first sweep finished before the window opened.
    /// It runs in the background now, so "not counted yet" has to be a state the
    /// snapshot can express or the pane reports a clean worktree it has never
    /// looked at.
    #[tokio::test]
    async fn a_tree_is_unmeasured_until_it_is_reconciled() {
        let dir = crate::testutil::scratch_repo("measured");
        let sh = |args: &[&str]| crate::testutil::git(&dir, args);
        std::fs::write(dir.join("seed"), "1").unwrap();
        sh(&["add", "-A"]);
        sh(&["commit", "-qm", "base"]);

        let app = crate::testutil::app_at(&dir, "");
        assert!(
            !app.inner
                .read()
                .await
                .workspaces
                .get(MAIN)
                .unwrap()
                .tree
                .measured,
            "a workspace starts having measured nothing"
        );

        app.reconcile(MAIN).await.expect("reconcile");
        assert!(
            app.inner
                .read()
                .await
                .workspaces
                .get(MAIN)
                .unwrap()
                .tree
                .measured,
            "and says so once it has"
        );
        // It reaches the SPA, which is the only place it is read.
        let snap = app.snapshot().await;
        let w = snap.workspaces.iter().find(|w| w.is_main).expect("main");
        assert!(w.measured, "the flag has to survive the view");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a tree has checked out now, beside every branch it has ever held.
    ///
    /// The bug this pins: the rail asked `branches` whether main was free, and that
    /// set is never pruned — so one visit from any other branch made main look
    /// occupied for good, and a worktree row went on offering "swap branch with
    /// main" over a main already parked on its base. The two answers have to be
    /// separately readable, which is the whole of the fix.
    #[tokio::test]
    async fn a_workspace_says_what_it_holds_now_as_well_as_what_it_has_held() {
        let dir = crate::testutil::scratch_repo("branchnow");
        let sh = |args: &[&str]| crate::testutil::git(&dir, args);
        std::fs::write(dir.join("f"), "1").unwrap();
        sh(&["add", "-A"]);
        sh(&["commit", "-qm", "base"]);

        let app = crate::testutil::app_at(&dir, r#""upstream_ref":"main""#);

        app.reconcile(MAIN).await.expect("reconcile");
        {
            let inner = app.inner.read().await;
            let w = inner.workspaces.get(MAIN).unwrap();
            assert_eq!(w.tree.branch.as_deref(), Some("main"));
        }

        // Visit another branch and come back. `branches` keeps both for good, which
        // is deliberate; `branch` must follow the checkout.
        sh(&["switch", "-qc", "feature/x"]);
        app.reconcile(MAIN).await.expect("reconcile");
        sh(&["switch", "-q", "main"]);
        app.reconcile(MAIN).await.expect("reconcile");

        let inner = app.inner.read().await;
        let w = inner.workspaces.get(MAIN).unwrap();
        assert_eq!(
            w.tree.branch.as_deref(),
            Some("main"),
            "it is back on its base"
        );
        assert!(
            w.branches.contains("feature/x") && w.branches.contains("main"),
            "and it still remembers having held the other one"
        );
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An idle workspace's changed list stays out of the snapshot and is flagged,
    /// so the pane fetches it; a workspace with a live session keeps its list.
    /// The lists were 486 KB of a 775 KB snapshot pushed on every change.
    #[tokio::test]
    async fn an_idle_workspace_leaves_its_changed_list_out_of_the_snapshot() {
        let app = app().await;
        let path = std::env::temp_dir().join("orchd-omit");
        let file = || {
            crate::model::DiffFile::untracked(&crate::model::ChangedFile {
                path: "a.rs".into(),
                status: crate::model::FileStatus::Untracked,
                code: "??".into(),
            })
        };
        for ws in ["idle", "busy"] {
            app.register_worktree(ws, path.clone(), None).await;
        }
        {
            let mut inner = app.inner.write().await;
            for ws in ["idle", "busy"] {
                let w = inner.workspaces.get_mut(ws).unwrap();
                w.tree.changed = vec![file()];
                w.tree.measured = true;
            }
            let mut s =
                crate::model::Session::new(uuid::Uuid::new_v4(), "busy".into(), path.clone(), None);
            s.state = crate::model::State::Working;
            inner.sessions.insert(s.id, s);
        }
        let snap = app.snapshot().await;
        let by = |id: &str| snap.workspaces.iter().find(|w| w.id == id).unwrap();
        assert!(by("idle").changed.is_empty(), "the idle list is left out");
        assert!(by("idle").changed_omitted, "and says so, so the pane asks");
        assert_eq!(by("busy").changed.len(), 1, "a live one keeps its list");
        assert!(!by("busy").changed_omitted);
    }

    /// Worktree ids are deterministic and reused (`pr-<n>`), so the measurements
    /// have to die with the workspace. They used to live in maps keyed by id
    /// beside it, and teardown removed only the workspace — so recreating the
    /// same id served the previous incarnation's file list and counts.
    #[tokio::test]
    async fn a_recreated_workspace_does_not_inherit_the_old_ones_measurements() {
        let app = app().await;
        let path = std::env::temp_dir().join("orchd-tree-reuse");

        app.register_worktree("pr-1", path.clone(), Some("feat/a".into()))
            .await;
        {
            let mut inner = app.inner.write().await;
            let w = inner.workspaces.get_mut("pr-1").unwrap();
            w.tree.changed = vec![crate::model::DiffFile::untracked(
                &crate::model::ChangedFile {
                    path: "only-in-the-old-one.rs".into(),
                    status: crate::model::FileStatus::Untracked,
                    code: "??".into(),
                },
            )];
            w.tree.base = Some("deadbeef".into());
            w.tree.divergence = (3, 4);
            w.tree.rebasing = true;
        }

        // Re-registering a workspace that is still there keeps what was measured
        // — the same live worktree, not a new one.
        app.register_worktree("pr-1", path.clone(), None).await;
        {
            let inner = app.inner.read().await;
            assert_eq!(inner.workspaces["pr-1"].tree.divergence, (3, 4));
        }

        // Teardown takes the workspace, and with it the tree.
        {
            let mut inner = app.inner.write().await;
            inner.workspaces.remove("pr-1");
        }
        app.register_worktree("pr-1", path, Some("feat/b".into()))
            .await;

        let inner = app.inner.read().await;
        let tree = &inner.workspaces["pr-1"].tree;
        assert!(tree.changed.is_empty(), "stale file list survived teardown");
        assert_eq!(tree.base, None, "stale base survived teardown");
        assert_eq!(tree.divergence, (0, 0), "stale counts survived teardown");
        assert!(!tree.rebasing, "stale rebase flag survived teardown");
    }

    /// **A branch a tree once held is not a branch it holds.**
    ///
    /// Main's branch set only ever grows, so a PR whose head main once visited
    /// stays in it for good. That used to decide where a PR's branch was — the PR row then
    /// pointed at whoever was in main next — and only one word of one closure kept
    /// it from answering [`AppState::worktree_holding`] too, which would have aimed
    /// a fix or a review run at the checkout every worktree is cut from.
    #[tokio::test]
    async fn a_branch_is_held_by_the_tree_that_has_it_checked_out_now() {
        let app = app().await;
        {
            let mut inner = app.inner.write().await;
            let main = inner
                .workspaces
                .get_mut(MAIN)
                .expect("main is always there");
            main.branches.insert("feature/x".to_string());
            main.tree.branch = Some("develop".to_string());
        }
        let held = |app: &Arc<AppState>| {
            let app = app.clone();
            async move { app.inner.read().await.workspace_on("feature/x", |_| true) }
        };
        assert_eq!(held(&app).await, None, "main left it");

        // On it now: main has it, and is still never the worktree for it.
        app.inner
            .write()
            .await
            .workspaces
            .get_mut(MAIN)
            .expect("main")
            .tree
            .branch = Some("feature/x".to_string());
        assert_eq!(held(&app).await.as_deref(), Some(MAIN));
        assert_eq!(
            app.worktree_holding("feature/x").await,
            None,
            "a run would have been sent into main"
        );

        // And a worktree that really holds it answers both, from the branch it
        // registered with, before any sweep has measured it.
        app.register_worktree(
            "pr-7",
            std::path::PathBuf::from("/tmp/pr-7"),
            Some("feature/x".to_string()),
        )
        .await;
        assert_eq!(
            app.worktree_holding("feature/x").await.as_deref(),
            Some("pr-7")
        );
    }

    /// The PR row's session is the one working on the PR's branch, not whoever
    /// sits in the tree that used to hold it — the report this was written from:
    /// main parked off a PR branch, a new session opened in main on another one,
    /// and the row's `session` button went to it.
    #[tokio::test]
    async fn a_pr_points_at_the_session_on_its_branch_not_the_one_in_its_old_tree() {
        let app = app().await;
        let newcomer = live_in_main(&app).await;
        {
            let mut inner = app.inner.write().await;
            let main = inner.workspaces.get_mut(MAIN).expect("main");
            main.branches.insert("story-1".to_string());
            main.tree.branch = Some("story-2".to_string());
            inner
                .sessions
                .get_mut(&newcomer)
                .expect("the session")
                .branch = Some("story-2".to_string());
            inner.prs.push(crate::forge::Pr {
                head_ref: "story-1".into(),
                ..crate::testutil::pr(1)
            });
        }
        let snap = app.snapshot().await;
        let row = snap.prs.iter().find(|p| p.pr.number == 1).expect("the PR");
        assert_eq!(row.workspace, None, "no tree has story-1 checked out");
        assert_eq!(row.session, None, "and nobody is working on it");

        // Once the newcomer's own branch has a PR, that PR is the one it points at.
        app.inner.write().await.prs.push(crate::forge::Pr {
            head_ref: "story-2".into(),
            ..crate::testutil::pr(2)
        });
        let snap = app.snapshot().await;
        let row = snap.prs.iter().find(|p| p.pr.number == 2).expect("the PR");
        assert_eq!(row.workspace.as_deref(), Some(MAIN));
        assert_eq!(row.session, Some(newcomer));
    }

    /// A session keeps the PR its branch had, after the PR leaves the open list.
    ///
    /// The archive row reads it weeks later, when the forge answers for open PRs
    /// only and the daemon's ended list holds ten. A head another repository owns
    /// on a same-named branch is not this session's PR.
    #[tokio::test]
    async fn a_session_keeps_the_pr_of_its_branch_after_the_pr_is_gone() {
        let app = app().await;
        let id = live_in_main(&app).await;
        let mut inner = app.inner.write().await;
        inner.sessions.get_mut(&id).expect("the session").branch = Some("story-7".into());

        // Someone else's fork, on a branch of the same name: not ours.
        inner.prs = vec![crate::forge::Pr {
            head_ref: "story-7".into(),
            ..crate::testutil::pr(70)
        }];
        inner.foreign_heads.insert(70, "another repository".into());
        inner.note_session_prs();
        assert_eq!(
            inner.sessions[&id].pr, None,
            "a foreign head is not this session's PR"
        );

        inner.foreign_heads.clear();
        inner.prs = vec![crate::forge::Pr {
            head_ref: "story-7".into(),
            ..crate::testutil::pr(7)
        }];
        inner.note_session_prs();
        assert_eq!(inner.sessions[&id].pr, Some(7));

        // Merged: the poll no longer lists it, and the session still says #7.
        inner.prs.clear();
        inner.note_session_prs();
        assert_eq!(
            inner.sessions[&id].pr,
            Some(7),
            "the PR outlives the open list"
        );
    }

    /// A lower branch nobody works in is passed over for one somebody does, even
    /// when it is the nearer: idle worktrees that carried the same commits hid
    /// every live stack on the board.
    #[tokio::test]
    async fn the_stack_shown_is_on_a_branch_somebody_works_in() {
        let app = app().await;
        {
            let mut inner = app.inner.write().await;
            for (ws, live) in [("low", true), ("old", false), ("up", true)] {
                inner.workspaces.insert(
                    ws.to_string(),
                    crate::model::Workspace {
                        id: ws.to_string(),
                        path: format!("/tmp/{ws}").into(),
                        kind: crate::model::WorkspaceKind::Worktree {
                            name: ws.to_string(),
                        },
                        branches: Default::default(),
                        processes: Vec::new(),
                        occupant: None,
                        tree: Default::default(),
                        banked: None,
                    },
                );
                if live {
                    let id = Uuid::new_v4();
                    inner.sessions.insert(
                        id,
                        Session::new(id, ws.to_string(), format!("/tmp/{ws}").into(), None),
                    );
                }
            }
            let stack = |commits| crate::overlap::Stack {
                lower_is_a: true,
                behind: 0,
                lower_tip: "x".into(),
                anchor: "x".into(),
                lower_commits: commits,
            };
            inner.stacks.insert(("low".into(), "up".into()), stack(3));
            // Nearer by commits, and idle.
            inner.stacks.insert(("old".into(), "up".into()), stack(4));
        }
        let snap = app.snapshot().await;
        let up = snap.workspaces.iter().find(|w| w.id == "up").unwrap();
        assert_eq!(up.stacked_on.as_ref().map(|s| s.on.as_str()), Some("low"));
    }

    /// What a `git push` from `session` is held on, with the retry let through,
    /// as an agent would do it.
    async fn pushed(app: &Arc<AppState>, session: SessionId) -> Option<String> {
        let held = app.push_note(session, "git push").await;
        if held.is_some() {
            assert_eq!(
                app.push_note(session, "git push").await,
                None,
                "the retry goes through"
            );
        }
        held
    }

    /// A worktree workspace at `path` that changed `files`, with a live session.
    /// What [`a_snapshot_of_a_checkout_this_size_stays_fast`] allows.
    const SNAPSHOT_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

    async fn live_worktree(app: &Arc<AppState>, id: &str, path: &str, files: &[&str]) -> SessionId {
        let mut inner = app.inner.write().await;
        let mut w = crate::model::Workspace {
            id: id.into(),
            path: path.into(),
            kind: crate::model::WorkspaceKind::Worktree { name: id.into() },
            branches: Default::default(),
            processes: Vec::new(),
            occupant: None,
            tree: Default::default(),
            banked: None,
        };
        w.tree.branch = Some(format!("branch-{id}"));
        w.tree.changed = files
            .iter()
            .map(|p| crate::model::DiffFile {
                path: (*p).into(),
                status: "M".into(),
                added: 1,
                deleted: 1,
                binary: false,
                eager: false,
                old_path: None,
                staged: false,
                unstaged: true,
            })
            .collect();
        inner.workspaces.insert(id.into(), w);
        let s = Uuid::new_v4();
        inner
            .sessions
            .insert(s, Session::new(s, id.into(), path.into(), None));
        s
    }

    /// An edit to a file another running session changed is held once, names
    /// that session, and opens `orch tell` between the two. A file nobody else
    /// changed, and one shared with the other half of a stack, go through.
    #[tokio::test]
    async fn an_edit_to_a_file_another_session_changed_is_held_once() {
        let app = app().await;
        let me = live_worktree(&app, "mine", "/tmp/mine", &[]).await;
        let them = live_worktree(&app, "theirs", "/tmp/theirs", &["src/a.rs", "src/s.rs"]).await;
        let file = Path::new("/tmp/mine/src/a.rs");

        let held = app.claim_overlap_warning(me, file).await.expect("held");
        assert!(
            held.contains("src/a.rs") && held.contains(&them.to_string()),
            "{held}"
        );
        assert_eq!(app.claim_overlap_warning(me, file).await, None, "said once");
        assert_eq!(
            app.claim_overlap_warning(me, Path::new("/tmp/mine/src/b.rs"))
                .await,
            None,
            "nobody else changed it"
        );
        assert!(
            app.message_session(me, them, "you take a.rs?")
                .await
                .is_ok(),
            "the warning says to talk, so talking is allowed"
        );

        app.inner.write().await.stacks.insert(
            ("mine".into(), "theirs".into()),
            crate::overlap::Stack {
                lower_is_a: false,
                behind: 0,
                lower_tip: String::new(),
                anchor: String::new(),
                lower_commits: 1,
            },
        );
        assert_eq!(
            app.claim_overlap_warning(me, Path::new("/tmp/mine/src/s.rs"))
                .await,
            None,
            "a stack shares files on purpose"
        );
    }

    /// A message to a sleeping session queues in its inbox for the wake to carry,
    /// and one to a session that is simply over is still refused.
    #[tokio::test]
    async fn a_message_to_a_sleeping_session_queues_and_one_to_a_closed_one_is_refused() {
        let app = app().await;
        let me = live_worktree(&app, "mine", "/tmp/mine", &[]).await;
        let them = live_worktree(&app, "theirs", "/tmp/theirs", &["src/a.rs"]).await;
        app.claim_overlap_warning(me, Path::new("/tmp/mine/src/a.rs"))
            .await
            .expect("held, which opens `orch tell`");
        app.with_session(them, |s| {
            s.set_state(crate::model::State::Exited);
            s.asleep = true;
        })
        .await;

        let delivered = app.message_session(me, them, "you take a.rs?").await;
        assert_eq!(
            delivered.ok(),
            Some(false),
            "queued, not typed: nothing runs yet"
        );
        let inbox = app.inner.read().await.sessions[&them].inbox.clone();
        assert!(
            inbox.iter().any(|m| m.contains("you take a.rs?")),
            "{inbox:?}"
        );

        app.with_session(them, |s| s.asleep = false).await;
        assert!(
            app.message_session(me, them, "still there?").await.is_err(),
            "closed, not asleep"
        );
    }

    /// A pair found not to be a stack is not asked again until a head moves, and
    /// an upstream that moves is not a reason (#74). Proved by a no planted at the
    /// current heads over a pair that *is* a stack: the refresh believes it, a
    /// commit on the upstream changes nothing, and the commit that moves the upper
    /// head is what makes it look again and find the stack.
    #[tokio::test]
    async fn a_pair_found_not_stacked_is_asked_again_only_when_a_head_moves() {
        let main = crate::testutil::scratch_repo("not-stacked");
        let app = crate::testutil::app_at(
            &main,
            r#""upstream_ref":"main","upstream_remote":"origin","spare_worktrees":0"#,
        );
        let run = |p: &Path, args: &[&str]| {
            crate::git::git(p, args).unwrap_or_else(|e| panic!("git {args:?}: {e:#}"))
        };
        let commit = |p: &Path, text: &str, msg: &str| {
            std::fs::write(p.join("f.txt"), text).expect("write");
            run(p, &["add", "f.txt"]);
            run(p, &["commit", "-qm", msg]);
        };
        let (lower, upper) = (
            app.cfg.worktree_path("lower"),
            app.cfg.worktree_path("upper"),
        );
        let lower_s = lower.to_string_lossy().into_owned();
        let upper_s = upper.to_string_lossy().into_owned();
        run(
            &main,
            &["worktree", "add", "-q", "-b", "story-1", &lower_s, "main"],
        );
        commit(&lower, "one\n", "story one");
        run(
            &main,
            &[
                "worktree", "add", "-q", "-b", "story-2", &upper_s, "story-1",
            ],
        );
        commit(&upper, "one\ntwo\n", "story two");
        app.register_worktree("lower", lower.clone(), Some("story-1".into()))
            .await;
        app.register_worktree("upper", upper.clone(), Some("story-2".into()))
            .await;
        app.reconcile("lower").await.expect("lower reconciles");

        let head = |p: &Path| run(p, &["rev-parse", "HEAD"]).trim().to_string();
        let key = ("lower".to_string(), "upper".to_string());
        let at = [head(&lower), head(&upper)];
        app.inner.write().await.not_stacked.insert(key.clone(), at);
        app.reconcile("upper").await.expect("upper reconciles");
        assert!(
            !app.inner.read().await.stacks.contains_key(&key),
            "a no at these heads was asked again"
        );

        // The upstream moves, as it does on every fetch of a busy repo.
        std::fs::write(main.join("other.txt"), "upstream\n").expect("write");
        run(&main, &["add", "other.txt"]);
        run(&main, &["commit", "-qm", "upstream moves"]);
        app.reconcile("upper")
            .await
            .expect("upper reconciles after upstream");
        assert!(
            !app.inner.read().await.stacks.contains_key(&key),
            "a moved upstream asked the pair again"
        );

        commit(&upper, "one\ntwo\nthree\n", "story two, more");
        app.reconcile("upper")
            .await
            .expect("upper reconciles again");
        let inner = app.inner.read().await;
        assert!(
            inner.stacks.contains_key(&key),
            "a moved head was not asked again: {:?}",
            inner.not_stacked
        );
        assert!(
            !inner.not_stacked.contains_key(&key),
            "and the old no is gone"
        );
    }

    /// A stack's direction is proved only by what `stack_dirs` remembers, which
    /// only a containment check writes, and only the way up it was proved.
    #[tokio::test]
    async fn a_stack_direction_is_proved_only_the_way_it_was_seen() {
        let app = app().await;
        live_worktree(&app, "upper", "/tmp/upper", &[]).await;
        live_worktree(&app, "lower", "/tmp/lower", &[]).await;
        let mut inner = app.inner.write().await;
        for (ws, branch) in [("upper", "story-2"), ("lower", "story-1")] {
            inner.workspaces.get_mut(ws).expect("ws").tree.branch = Some(branch.into());
        }
        assert!(
            !inner.direction_proved("lower", "upper"),
            "nothing proved yet"
        );
        inner
            .stack_dirs
            .get_or_insert_with(HashMap::new)
            .insert(sorted_pair("story-1", "story-2"), "story-1".into());
        assert!(
            inner.direction_proved("lower", "upper"),
            "remembered, so proved"
        );
        assert!(
            !inner.direction_proved("upper", "lower"),
            "and only that way up"
        );
    }

    /// A `gh pr create` on the upper half of a stack is held once, and says
    /// `--base` only when the lower PR is in the same repository. The retry goes
    /// through, and a point said once is not said again.
    #[tokio::test]
    async fn a_stacked_pr_is_opened_on_the_branch_under_it() {
        let app = app().await;
        let upper = live_worktree(&app, "upper", "/tmp/upper", &[]).await;
        let _lower = live_worktree(&app, "lower", "/tmp/lower", &[]).await;
        {
            let mut inner = app.inner.write().await;
            inner
                .workspaces
                .get_mut("lower")
                .expect("lower")
                .tree
                .branch = Some("story-1".into());
            inner.stacks.insert(
                ("lower".into(), "upper".into()),
                crate::overlap::Stack {
                    lower_is_a: true,
                    behind: 0,
                    lower_tip: String::new(),
                    anchor: String::new(),
                    lower_commits: 1,
                },
            );
        }
        let create = "gh pr create --title x --web";
        assert_eq!(app.push_note(upper, "gh pr list").await, None, "not a push");
        // The first push in a stack hears where it sits, once.
        let named = "gh pr create --base story-1 --web";
        let first = app
            .push_note(upper, named)
            .await
            .expect("the stack, said once");
        assert!(
            first.contains("bottom first") && !first.contains("Open this PR with"),
            "where it sits, and no base hint for a PR that names its base: {first}"
        );
        assert_eq!(
            app.push_note(upper, named).await,
            None,
            "the retry goes through"
        );
        assert_eq!(
            app.push_note(upper, named).await,
            None,
            "already on the branch under it"
        );

        let none = app.push_note(upper, create).await.expect("held");
        assert!(none.contains("no PR yet"), "{none}");
        // No containment and nothing remembered: the order is a guess, said as one.
        assert!(
            none.contains("probably stacked on `story-1`"),
            "a guessed direction says so: {none}"
        );
        assert_eq!(
            app.push_note(upper, create).await,
            None,
            "the retry goes through"
        );
        assert_eq!(
            app.push_note(upper, create).await,
            None,
            "and it is not said again"
        );

        let same = |repo: &str| crate::forge::Pr {
            head_ref: "story-1".into(),
            head_repo: Some(repo.into()),
            url: "https://github.com/acme/repo/pull/7".into(),
            ..crate::testutil::pr(7)
        };
        for (repo, says) in [
            ("acme/repo", "`--base story-1`"),
            ("me/repo", "Stacked on #7"),
        ] {
            app.inner.write().await.prs = vec![same(repo)];
            let hint = app.push_note(upper, create).await.expect("held");
            assert!(hint.contains(says), "{repo}: {hint}");
            assert_eq!(app.push_note(upper, create).await, None, "{repo}: once");
        }
    }

    /// A merged lower PR queues the branch stacked on it for a restack onto the
    /// base, and leaves it out of the general "rebase now" note.
    #[tokio::test]
    async fn a_merge_under_a_stack_queues_the_branch_on_top() {
        let app = app().await;
        let _low = live_worktree(&app, "low", "/tmp/low", &["src/a.rs"]).await;
        let up = live_worktree(&app, "up", "/tmp/up", &["src/a.rs"]).await;
        let mut inner = app.inner.write().await;
        inner.workspaces.get_mut("low").expect("low").tree.branch = Some("story-1".into());
        let stack = crate::overlap::Stack {
            lower_is_a: true,
            behind: 0,
            lower_tip: "abc".into(),
            anchor: "abc".into(),
            lower_commits: 1,
        };
        inner
            .stacks
            .insert(("low".into(), "up".into()), stack.clone());
        inner.overlaps = vec![crate::overlap::Pair {
            a: "low".into(),
            b: "up".into(),
            found: crate::overlap::Found {
                path: "src/a.rs".into(),
                conflict: true,
                stamp: [0; 5],
            },
        }];
        let ended = crate::forge::EndedPr {
            number: 12,
            title: "the lower half".into(),
            url: String::new(),
            head_ref: "story-1".into(),
            outcome: crate::forge::PrOutcome::Merged,
        };
        let told = inner.tell_overlaps_merged(&ended, "upstream/develop");
        assert!(
            !told.contains(&up),
            "the stacked branch gets the restack, not the note"
        );
        assert_eq!(inner.merged_under.len(), 1);
        assert_eq!(inner.merged_under[0].upper, "up");
        assert_eq!(inner.merged_under[0].stack, stack);
    }

    /// Two branches stacked on one lower branch disagree on its files when they
    /// carry two versions of it. That is two stale copies, not a conflict; a
    /// file of their own still is one.
    #[tokio::test]
    async fn siblings_on_one_lower_branch_conflict_only_on_their_own_files() {
        let app = app().await;
        let _base = live_worktree(&app, "base", "/tmp/base", &["src/lower.rs"]).await;
        let _one = live_worktree(&app, "one", "/tmp/one", &["src/lower.rs", "src/own.rs"]).await;
        let _two = live_worktree(&app, "two", "/tmp/two", &["src/lower.rs", "src/own.rs"]).await;
        let mut inner = app.inner.write().await;
        let on_base = crate::overlap::Stack {
            lower_is_a: true,
            behind: 0,
            lower_tip: "t".into(),
            anchor: "t".into(),
            lower_commits: 1,
        };
        inner
            .stacks
            .insert(("base".into(), "one".into()), on_base.clone());
        inner.stacks.insert(("base".into(), "two".into()), on_base);
        let pair = |path: &str| crate::overlap::Pair {
            a: "one".into(),
            b: "two".into(),
            found: crate::overlap::Found {
                path: path.into(),
                conflict: true,
                stamp: [0; 5],
            },
        };
        assert!(
            !inner.real_conflict(&pair("src/lower.rs")),
            "the lower branch's file"
        );
        assert!(inner.real_conflict(&pair("src/own.rs")), "their own file");
        // A detached checkout, such as a QA copy, has no PR to conflict.
        inner.workspaces.get_mut("two").expect("two").tree.branch = Some("HEAD".into());
        assert!(
            !inner.real_conflict(&pair("src/own.rs")),
            "not with a detached tree"
        );
        inner.workspaces.get_mut("two").expect("two").tree.branch = Some("branch-two".into());
        inner.stacks.clear();
        assert!(
            inner.real_conflict(&pair("src/lower.rs")),
            "with no stack it is a conflict"
        );
    }

    /// A snapshot is built after every hook, so it has to stay cheap at the size
    /// of a real checkout, not only at the two or three workspaces every other test
    /// uses. One in this repo's own use has 306 workspaces and 381 sessions, and a
    /// rule that ran per pair for every workspace made each snapshot take 8.7s
    /// there while passing every test here. The fixture is that size: workspaces
    /// in groups that share a module, so the overlaps grow the way real ones do,
    /// stacks inside each group, and a tenth of the sessions live.
    #[tokio::test]
    async fn a_snapshot_of_a_checkout_this_size_stays_fast() {
        const WORKSPACES: usize = 300;
        const GROUPS: usize = 15;
        const FILES: usize = 20;
        let app = app().await;
        let mut inner = app.inner.write().await;
        let file = |path: String| crate::model::DiffFile {
            path,
            status: "M".into(),
            added: 3,
            deleted: 1,
            binary: false,
            eager: false,
            old_path: None,
            staged: false,
            unstaged: false,
        };
        for i in 0..WORKSPACES {
            let id = format!("wt-{i}");
            let mut w = crate::model::Workspace {
                id: id.clone(),
                path: format!("/tmp/wt-{i}").into(),
                kind: crate::model::WorkspaceKind::Worktree { name: id.clone() },
                branches: Default::default(),
                processes: Vec::new(),
                occupant: None,
                tree: Default::default(),
                banked: None,
            };
            w.tree.measured = true;
            w.tree.branch = Some(format!("branch-{i}"));
            w.tree.changed = (0..FILES)
                .map(|f| file(format!("src/module{}/file{f}.rs", i % GROUPS)))
                .collect();
            inner.workspaces.insert(id, w);
        }
        for i in 0..400 {
            let id = Uuid::new_v4();
            let ws = format!("wt-{}", i % WORKSPACES);
            let mut s = Session::new(id, ws.clone(), format!("/tmp/{ws}").into(), None);
            s.set_state(if i % 10 == 0 {
                State::Working
            } else {
                State::Archived { resumable: true }
            });
            inner.sessions.insert(id, s);
        }
        // Every pair in a group shares five files, half of them conflicting.
        let members = |g: usize| (0..WORKSPACES).filter(move |i| i % GROUPS == g);
        for g in 0..GROUPS {
            let ids: Vec<usize> = members(g).collect();
            for (n, &a) in ids.iter().enumerate() {
                for &b in &ids[n + 1..] {
                    let (a, b) = (format!("wt-{a}"), format!("wt-{b}"));
                    let (a, b) = if a < b { (a, b) } else { (b, a) };
                    for f in 0..5 {
                        inner.overlaps.push(crate::overlap::Pair {
                            a: a.clone(),
                            b: b.clone(),
                            found: crate::overlap::Found {
                                path: format!("src/module{g}/file{f}.rs"),
                                conflict: f % 2 == 0,
                                stamp: [0; 5],
                            },
                        });
                    }
                }
            }
            // A chain of three stacks in each group.
            for w in ids.windows(2).take(3) {
                let (lower, upper) = (format!("wt-{}", w[0]), format!("wt-{}", w[1]));
                let lower_is_a = lower < upper;
                let key = if lower_is_a {
                    (lower, upper)
                } else {
                    (upper, lower)
                };
                inner.stacks.insert(
                    key,
                    crate::overlap::Stack {
                        lower_is_a,
                        behind: 1,
                        lower_tip: "t".into(),
                        anchor: "t".into(),
                        lower_commits: 1,
                    },
                );
            }
        }

        let started = std::time::Instant::now();
        let snap = app.snapshot_from(&inner);
        let took = started.elapsed();
        assert_eq!(
            snap.workspaces.len(),
            WORKSPACES + 1,
            "main and the fixture"
        );
        // About 20 times what it takes, in a debug build, so a slow runner does
        // not fail it and a cost that grows with the square of the checkout does.
        assert!(
            took < SNAPSHOT_BUDGET,
            "a snapshot of {WORKSPACES} workspaces and {} overlaps took {took:?}",
            inner.overlaps.len()
        );
        eprintln!(
            "snapshot of {WORKSPACES} workspaces, {} overlaps: {took:?}",
            inner.overlaps.len()
        );
    }

    /// An upper branch's conflict with upstream is the stack's question: it shows
    /// on the stack, where no tell link promises a note its agent is never sent.
    #[tokio::test]
    async fn a_stacked_branch_shows_its_upstream_conflict_on_the_stack() {
        let app = app().await;
        let up = live_worktree(&app, "up", "/tmp/up", &["src/a.rs"]).await;
        let _low = live_worktree(&app, "low", "/tmp/low", &["src/a.rs"]).await;
        {
            let mut inner = app.inner.write().await;
            inner.stacks.insert(
                ("low".into(), "up".into()),
                crate::overlap::Stack {
                    lower_is_a: true,
                    behind: 0,
                    lower_tip: "t".into(),
                    anchor: "t".into(),
                    lower_commits: 1,
                },
            );
            inner
                .upstream_conflicts
                .insert("up".into(), ([1, 1, 1, 1, 1], vec!["src/a.rs".into()]));
        }
        let snap = app.snapshot().await;
        let w = snap.workspaces.iter().find(|w| w.id == "up").expect("up");
        assert!(
            w.upstream_conflicts.is_empty(),
            "not as a conflict of its own"
        );
        assert_eq!(
            w.stacked_on.as_ref().map(|s| s.upstream),
            Some(1),
            "but on the stack"
        );
        let note = app.overlap_note(up).await.unwrap_or_default();
        assert!(
            !note.contains("Rebase onto"),
            "and its agent is not told to rebase onto upstream alone: {note}"
        );
    }

    /// The PR further along goes first and the other adapts after it merges:
    /// each side is told its own half at its push, with no negotiation, whichever
    /// side pushes first.
    #[tokio::test]
    async fn the_pr_further_along_goes_first_in_a_conflict() {
        let app = app().await;
        let ahead = live_worktree(&app, "ahead", "/tmp/ahead", &["src/a.rs"]).await;
        let behind = live_worktree(&app, "behind", "/tmp/behind", &["src/a.rs"]).await;
        {
            let mut inner = app.inner.write().await;
            inner.prs = vec![
                crate::forge::Pr {
                    head_ref: "branch-ahead".into(),
                    merge_state: "CLEAN".into(),
                    ..crate::testutil::pr(41)
                },
                crate::forge::Pr {
                    head_ref: "branch-behind".into(),
                    is_draft: true,
                    ..crate::testutil::pr(42)
                },
            ];
            inner.overlaps = vec![crate::overlap::Pair {
                a: "ahead".into(),
                b: "behind".into(),
                found: crate::overlap::Found {
                    path: "src/a.rs".into(),
                    conflict: true,
                    stamp: [0; 5],
                },
            }];
        }
        // The one behind pushes first, and still follows.
        let follow = pushed(&app, behind).await.expect("held");
        assert!(
            follow.contains("Theirs goes first (#41 can merge now; yours #42 is a draft)"),
            "{follow}"
        );
        assert!(!follow.contains("orch tell"), "no negotiation: {follow}");
        let lead = pushed(&app, ahead).await.expect("held");
        assert!(
            lead.contains("Yours goes first (#41 can merge now; theirs #42 is a draft)"),
            "{lead}"
        );

        // Nothing tells two PR-less sides apart: they settle it between them.
        assert_eq!(
            Progress::ahead(&Progress::of(None), &Progress::of(None)),
            None
        );
    }

    /// A stack whose base conflicts with upstream and has nobody in it: the
    /// lowest live session is told, at its push, to see to the base, and nobody
    /// above it is.
    #[tokio::test]
    async fn a_stack_base_behind_upstream_is_said_to_its_lowest_live_session() {
        let app = app().await;
        let up1 = live_worktree(&app, "up1", "/tmp/up1", &["src/a.rs"]).await;
        let up2 = live_worktree(&app, "up2", "/tmp/up2", &["src/a.rs"]).await;
        let base_session = live_worktree(&app, "base", "/tmp/base", &["src/a.rs"]).await;
        {
            let mut inner = app.inner.write().await;
            // The base: in review, nobody in it, behind upstream and conflicting.
            inner.sessions.remove(&base_session);
            let base = inner.workspaces.get_mut("base").expect("base");
            base.tree.divergence = (5, 1);
            inner.prs = vec![crate::forge::Pr {
                head_ref: "branch-base".into(),
                ..crate::testutil::pr(30)
            }];
            let stack = |lower_is_a| crate::overlap::Stack {
                lower_is_a,
                behind: 0,
                lower_tip: "t".into(),
                anchor: "t".into(),
                lower_commits: 1,
            };
            inner
                .stacks
                .insert(("base".into(), "up1".into()), stack(true));
            inner
                .stacks
                .insert(("up1".into(), "up2".into()), stack(true));
            inner
                .upstream_conflicts
                .insert("base".into(), ([5, 1, 1, 1, 1], vec!["src/a.rs".into()]));
        }
        let first = pushed(&app, up1).await.unwrap_or_default();
        assert!(
            first.contains("the base of your stack, `branch-base` (#30)")
                && first.contains("src/a.rs"),
            "the lowest live session sees to the base, at its push: {first}"
        );
        let above = pushed(&app, up2).await.unwrap_or_default();
        assert!(
            !above.contains("base of your stack"),
            "the one above it is not asked to: {above}"
        );
    }

    /// The mark's layers say where a branch sits: 1 for the base, one more per
    /// branch under it, at most 3. A base whose upper branch has nobody in it has
    /// no mark.
    #[tokio::test]
    async fn a_stack_mark_counts_the_branches_under_it() {
        let app = app().await;
        let mut ids = Vec::new();
        for ws in ["l1", "l2", "l3", "l4"] {
            ids.push(live_worktree(&app, ws, &format!("/tmp/{ws}"), &[]).await);
        }
        let mut inner = app.inner.write().await;
        let stack = crate::overlap::Stack {
            lower_is_a: true,
            behind: 0,
            lower_tip: "t".into(),
            anchor: "t".into(),
            lower_commits: 1,
        };
        for (lower, upper) in [("l1", "l2"), ("l2", "l3"), ("l3", "l4")] {
            inner
                .stacks
                .insert((lower.into(), upper.into()), stack.clone());
        }
        let live = |_: &str| true;
        let levels: Vec<u8> = ["l1", "l2", "l3", "l4"]
            .iter()
            .map(|w| inner.stack_level(w, live))
            .collect();
        assert_eq!(levels, vec![1, 2, 3, 3]);
        assert_eq!(
            inner.stack_level("l1", |_| false),
            0,
            "nobody works on top of it"
        );

        // A tree nobody works in, with no PR, is no member: "Rebase the stack"
        // rebased and force-pushed such a tree.
        assert_eq!(inner.uppers_of("l1"), ["l2", "l3", "l4"]);
        inner
            .sessions
            .get_mut(&ids[3])
            .unwrap()
            .set_state(crate::model::State::Archived { resumable: true });
        assert_eq!(
            inner.uppers_of("l1"),
            ["l2", "l3"],
            "the idle top is left out"
        );
    }

    /// The agent hears at its push which files will not merge with upstream,
    /// once for each list.
    #[tokio::test]
    async fn a_conflict_with_upstream_is_said_once_per_list() {
        let app = app().await;
        let me = live_worktree(&app, "mine", "/tmp/mine", &["src/a.rs"]).await;
        app.inner
            .write()
            .await
            .upstream_conflicts
            .insert("mine".into(), ([1, 1, 1, 1, 1], vec!["src/a.rs".into()]));

        let note = pushed(&app, me).await.expect("held");
        assert!(
            note.contains("src/a.rs") && note.contains("Rebase onto it first"),
            "{note}"
        );
        assert_eq!(pushed(&app, me).await, None, "same list, said once");

        app.inner.write().await.upstream_conflicts.insert(
            "mine".into(),
            ([2, 1, 1, 1, 1], vec!["src/a.rs".into(), "src/b.rs".into()]),
        );
        let again = pushed(&app, me).await.expect("a new list is said");
        assert!(again.contains("src/b.rs"), "{again}");
    }

    /// A merge tells the other side of each overlap to rebase, and nobody else.
    #[tokio::test]
    async fn a_merge_tells_the_other_side_of_an_overlap_to_rebase() {
        let app = app().await;
        let merged_side = live_in_main(&app).await;
        let mut inner = app.inner.write().await;
        inner.workspaces.get_mut(MAIN).expect("main").tree.branch = Some("story-1".into());
        let other = "feature-x".to_string();
        inner.workspaces.insert(
            other.clone(),
            crate::model::Workspace {
                id: other.clone(),
                path: "/tmp/x".into(),
                kind: crate::model::WorkspaceKind::Worktree {
                    name: other.clone(),
                },
                branches: Default::default(),
                processes: Vec::new(),
                occupant: None,
                tree: crate::model::Tree {
                    branch: Some("feature-x".into()),
                    ..Default::default()
                },
                banked: None,
            },
        );
        let there = Uuid::new_v4();
        inner.sessions.insert(
            there,
            Session::new(there, other.clone(), "/tmp/x".into(), None),
        );
        inner.overlaps = vec![crate::overlap::Pair {
            a: MAIN.into(),
            b: other.clone(),
            found: crate::overlap::Found {
                path: "src/a.rs".into(),
                conflict: true,
                stamp: [0; 5],
            },
        }];
        let ended = crate::forge::EndedPr {
            number: 11,
            title: "the first half".into(),
            url: String::new(),
            head_ref: "story-1".into(),
            outcome: crate::forge::PrOutcome::Merged,
        };

        let told = inner.tell_overlaps_merged(&ended, "upstream/develop");
        assert_eq!(
            told,
            [there],
            "the other side, not the session whose PR merged"
        );
        let note = inner.sessions[&there].inbox.join("");
        assert!(
            note.contains("#11") && note.contains("src/a.rs") && note.contains("upstream/develop")
        );
        assert!(inner.sessions[&merged_side].inbox.is_empty());

        // A PR on a branch no workspace holds tells nobody.
        let elsewhere = crate::forge::EndedPr {
            head_ref: "gone".into(),
            ..ended.clone()
        };
        assert!(inner
            .tell_overlaps_merged(&elsewhere, "upstream/develop")
            .is_empty());

        // And a file that merges cleanly is no reason to stop and rebase.
        inner.overlaps[0].found.conflict = false;
        assert!(inner
            .tell_overlaps_merged(&ended, "upstream/develop")
            .is_empty());
    }

    /// A session that moved on to a second branch keeps the PR of its first.
    ///
    /// `branch` follows the tree, so matching on it alone dropped the first PR the
    /// moment the agent cut the next branch, and the rail fell back to whatever
    /// had merged. The list keeps both, in the order they were opened, and an end
    /// is written onto the one that ended.
    #[tokio::test]
    async fn a_session_keeps_every_pr_of_the_branches_it_held() {
        let app = app().await;
        let id = live_in_main(&app).await;
        let mut inner = app.inner.write().await;
        {
            let s = inner.sessions.get_mut(&id).expect("the session");
            s.branches = vec!["story-1".into(), "story-2".into()];
            s.branch = Some("story-2".into());
        }
        inner.prs = vec![
            crate::forge::Pr {
                head_ref: "story-2".into(),
                ..crate::testutil::pr(12)
            },
            crate::forge::Pr {
                head_ref: "story-1".into(),
                ..crate::testutil::pr(11)
            },
            crate::forge::Pr {
                head_ref: "someone-else".into(),
                ..crate::testutil::pr(99)
            },
        ];
        inner.note_session_prs();
        let numbers: Vec<u64> = inner.sessions[&id].prs.iter().map(|p| p.number).collect();
        assert_eq!(
            numbers,
            [11, 12],
            "both of its PRs, oldest first, and no other"
        );
        assert_eq!(inner.sessions[&id].pr, Some(12));

        // The first one merges and leaves the poll.
        inner.prs.retain(|p| p.number != 11);
        inner.remember_ended(crate::forge::EndedPr {
            number: 11,
            title: "first".into(),
            url: String::new(),
            head_ref: "story-1".into(),
            outcome: crate::forge::PrOutcome::Merged,
        });
        inner.note_session_prs();
        let prs = &inner.sessions[&id].prs;
        assert_eq!(prs.len(), 2, "an ended PR stays on the list");
        assert_eq!(prs[0].outcome, Some(crate::forge::PrOutcome::Merged));
        assert_eq!(prs[1].outcome, None, "the second is still open");
    }

    /// PRs edited by hand: one taken off stays off when the poll matches its
    /// branch again, one added by number is kept and named from the poll, and
    /// adding a removed one back links it again.
    #[tokio::test]
    async fn a_pr_taken_off_by_hand_stays_off_and_one_added_stays_on() {
        let app = app().await;
        let id = live_in_main(&app).await;
        let mut inner = app.inner.write().await;
        inner.sessions.get_mut(&id).expect("the session").branch = Some("story-1".into());
        inner.prs = vec![
            crate::forge::Pr {
                head_ref: "story-1".into(),
                title: "mine".into(),
                ..crate::testutil::pr(11)
            },
            crate::forge::Pr {
                head_ref: "someone-else".into(),
                title: "theirs".into(),
                ..crate::testutil::pr(20)
            },
        ];
        inner.note_session_prs();
        let numbers = |inner: &Inner| -> Vec<u64> {
            inner.sessions[&id].prs.iter().map(|p| p.number).collect()
        };
        assert_eq!(numbers(&inner), [11]);

        // Clear, and the poll's branch match does not bring it back.
        inner.edit_session_prs(id, &[], &[], true).expect("cleared");
        inner.note_session_prs();
        assert!(numbers(&inner).is_empty(), "a cleared PR stays off");
        assert_eq!(inner.sessions[&id].pr, None);
        assert_eq!(
            inner.session_on("story-1", 11),
            None,
            "and the PR row no longer names the session, branch or not"
        );

        // Add one on another branch: kept, and named from the poll.
        let after = inner
            .edit_session_prs(id, &[20], &[], false)
            .expect("added");
        assert_eq!(after[0].title, "theirs");
        inner.note_session_prs();
        assert_eq!(numbers(&inner), [20], "an added PR survives the poll");
        assert_eq!(
            inner.session_on("someone-else", 20),
            Some(id),
            "and its row names the session that linked it"
        );

        // Adding the removed one back links it again.
        inner
            .edit_session_prs(id, &[11], &[20], false)
            .expect("swapped");
        inner.note_session_prs();
        assert_eq!(numbers(&inner), [11]);
        assert!(
            inner.edit_session_prs(id, &[0], &[], false).is_err(),
            "no PR 0"
        );
    }

    /// A PR that ended while the daemon was down is asked about once.
    ///
    /// The ended list is memory and only sees a PR leave between two polls, so a
    /// session whose PR merged overnight came back with no PR at all. A record from
    /// before the list starts it from `pr`.
    #[tokio::test]
    async fn a_pr_that_ended_while_down_is_asked_about_once() {
        let app = app().await;
        let id = live_in_main(&app).await;
        let mut inner = app.inner.write().await;
        // Only the number survived, from a record older than the list.
        inner.sessions.get_mut(&id).expect("the session").pr = Some(40);
        inner.note_session_prs();
        assert_eq!(inner.sessions[&id].prs.len(), 1, "started from `pr`");

        let mut asked = HashSet::new();
        let open = [crate::testutil::pr(41)];
        assert_eq!(inner.session_prs_to_ask(&open, &mut asked), [40]);
        assert!(
            inner.session_prs_to_ask(&open, &mut asked).is_empty(),
            "once per run, not once per poll"
        );

        inner.remember_ended(crate::forge::EndedPr {
            number: 40,
            title: "the old one".into(),
            url: "https://example.test/40".into(),
            head_ref: "story-40".into(),
            outcome: crate::forge::PrOutcome::Merged,
        });
        let p = &inner.sessions[&id].prs[0];
        assert_eq!(p.outcome, Some(crate::forge::PrOutcome::Merged));
        assert_eq!(
            p.title, "the old one",
            "the answer names a PR known only by number"
        );
    }

    /// A PR that opened and ended between runs is found by its branch.
    ///
    /// No number was ever written down for it, so the branch is the only question
    /// left to ask. Asked once per run, never for a branch with an open PR, and the
    /// answer lands on the session in number order.
    #[tokio::test]
    async fn an_ended_pr_is_found_by_the_branch_it_was_on() {
        let app = app().await;
        let id = live_in_main(&app).await;
        let mut inner = app.inner.write().await;
        {
            let s = inner.sessions.get_mut(&id).expect("the session");
            s.branches = vec!["story-1".into(), "story-2".into()];
            s.branch = Some("story-2".into());
        }
        inner.prs = vec![crate::forge::Pr {
            head_ref: "story-2".into(),
            ..crate::testutil::pr(22)
        }];
        inner.note_session_prs();

        let mut asked = HashSet::new();
        let fresh = inner.prs.clone();
        assert_eq!(
            inner.session_heads_to_ask(&fresh, &mut asked),
            ["story-1"],
            "the branch with an open PR needs no question"
        );
        assert!(inner.session_heads_to_ask(&fresh, &mut asked).is_empty());

        inner.note_ended_on_head(crate::forge::EndedPr {
            number: 21,
            title: "first".into(),
            url: "u21".into(),
            head_ref: "story-1".into(),
            outcome: crate::forge::PrOutcome::Merged,
        });
        let numbers: Vec<u64> = inner.sessions[&id].prs.iter().map(|p| p.number).collect();
        assert_eq!(numbers, [21, 22], "in the order they were opened");
        assert_eq!(
            inner.sessions[&id].prs[0].outcome,
            Some(crate::forge::PrOutcome::Merged)
        );
    }
}
