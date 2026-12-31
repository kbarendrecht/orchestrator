//! The snapshot the page draws from, and every view type in it.

use super::*;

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
    /// The checkout's dev server address (`capture_url`), for `orch refine
    /// capture` to default to. `None` when unset.
    pub capture_url: Option<String>,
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
    /// The automation rules and their last runs.
    pub automations: crate::trigger::View,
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

/// A snapshot slower than this is logged ([`AppState::snapshot`]). One is built
/// per hook, so at this cost a few busy agents already keep a core warm.
const SLOW_SNAPSHOT: std::time::Duration = std::time::Duration::from_millis(50);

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
    /// What the agent's own question asks ([`Session::asking`]), which is answered in
    /// the pane and not in the ask box. The row's card says it.
    pub asking: Option<crate::model::Asking>,
    /// What the agent's status report says it waits for ([`Session::wants`]).
    pub wants: Option<String>,
    /// What is staged and sent for this session's agent, and whether it is waiting
    /// in `orch wait`.
    pub queue: crate::queue::Counts,
    /// The session's refinement, in summary: its title, round and how many questions are
    /// open. `None` without one.
    pub refine: Option<crate::refine::Summary>,
    /// The session's Review tab, when it walks through a PR.
    pub review: Option<crate::review_tab::Summary>,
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
    /// The restart killed a shell this session was waiting on, see
    /// `Session::shell_lost`. The restart card counts it and words it apart from a
    /// turn cut off.
    pub shell_lost: bool,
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
    /// The revision of the shared draft ([`crate::sender::Draft`]), so a device knows to
    /// read it again. `0` when there never was one.
    pub draft: u32,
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
    /// The same for a fork ([`Session::may_fork`]) and for a swap or a move
    /// ([`Session::can_move`]).
    pub can_fork: bool,
    pub can_move: bool,
    /// The agent's background commands still running, which the row draws beside
    /// the workspace's own processes ([`Session::background`]).
    pub background: Vec<crate::model::BackgroundTask>,
}

impl SessionView {
    fn of(
        s: &Session,
        now: SystemTime,
        queue: crate::queue::Counts,
        refine: Option<crate::refine::Summary>,
        review: Option<crate::review_tab::Summary>,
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
            asking: s.asking().cloned(),
            wants: s.wants().map(str::to_string),
            queue,
            refine,
            review,
            forked_from: s.forked_from,
            pr: s.pr,
            prs: s.prs.clone(),
            prs_unlinked: s.prs_unlinked.clone(),
            interrupted: s.interrupted,
            shell_lost: s.shell_lost,
            restart_queued: s.restart_queued,
            killed: s.killed,
            asleep: s.asleep,
            inbox: s.inbox.len(),
            draft: s.draft.rev,
            agent_stale: s.agent_stale,
            agent: s.agent,
            conversation_id: s.conversation_id(),
            can_rewind: s.agent.can_rewind(),
            can_fork: s.agent.can_fork(),
            can_move: s.can_move(),
            background: s.background.clone(),
        }
    }
}

impl AppState {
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
                let waiting = self.waiting_on_queue(s.id);
                let queue = inner
                    .queues
                    .get(&s.id)
                    .map(|q| q.counts(waiting))
                    .unwrap_or(crate::queue::Counts {
                        waiting,
                        ..Default::default()
                    });
                // A start outlives nothing: a session that stopped before its
                // agent wrote round 1 never will.
                let starting = s
                    .state
                    .is_live()
                    .then(|| inner.refine_starts.get(&s.id))
                    .flatten();
                let refine = crate::refine::Summary::of(inner.refinements.get(&s.id), starting);
                let review = inner.review_tabs.get(&s.id).map(|b| b.summary());
                SessionView::of(s, now, queue, refine, review)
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
            capture_url: self.cfg.capture_url.clone(),
            story_prefix: self.story_link().map(|s| s.prefix.trim().to_string()),
            spare: inner.spare.ids.clone(),
            automations: crate::trigger::View {
                trouble: inner.tracker_trouble.clone(),
                ..crate::trigger::view(&inner.trigger_rules, &inner.triggers, |id| {
                    crate::trigger::now_of(inner.sessions.get(&id)?)
                })
            },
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
}

impl Inner {
    /// The live session handling PR `number`'s review: a `handle-review` run the
    /// daemon started, or one asked for in a conversation that has not said
    /// `orch done` yet. `session` is the one [`Inner::session_on`] found on the PR,
    /// which is what a pass typed without a number is about.
    ///
    /// One answer for the PR row and for the note a new review sends
    /// (`Inner::tell_handlers_new_reviews`), so the row cannot say a session is
    /// handling a PR the note then skips.
    pub fn handler_of(&self, number: u64, session: Option<SessionId>) -> Option<SessionId> {
        let live = || self.sessions.values().filter(|s| s.state.is_live());
        live()
            .find(|s| {
                s.pass
                    .as_ref()
                    .is_some_and(|pass| pass.pr == number && pass.command == Pass::HANDLE_REVIEW)
            })
            .or_else(|| {
                live().find(|s| {
                    s.prompted_pass.as_ref().is_some_and(|pass| {
                        pass.command == Pass::HANDLE_REVIEW
                            && pass.pr.map_or(Some(s.id) == session, |n| n == number)
                    })
                })
            })
            .map(|s| s.id)
    }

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
        if let Some(session) = self.handler_of(p.number, session) {
            return Press::Running {
                session,
                command: Pass::HANDLE_REVIEW.to_string(),
            };
        }
        /* A pass asked for in a conversation, by a press, by hand or by the
        agent's `Skill` tool. It has no record of its own, so it shows as running
        for as long as the session works on the prompt that asked for it, or, for
        one that outlives its turn, until it says it is done. The PR it named wins
        over the branch, so a pass typed from main still holds the row. */
        let prompted = self.sessions.values().find_map(|s| {
            let pass = s.prompted_pass.as_ref()?;
            let ours = pass.pr.map_or(Some(s.id) == session, |n| n == p.number);
            let holds = pass.outlives_turn() || matches!(s.state, State::Working);
            (ours && holds && s.state.is_live()).then(|| (s.id, pass.command.clone()))
        });
        if let Some((session, command)) = prompted {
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
