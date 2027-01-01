//! The daemon's own domain model: workspaces, sessions, processes, and the state
//! a session moves through.
//!
//! **Here rather than in `orchd-base`, because none of it is a primitive.**
//! `Session` holds a live `PtyHandle`, an ask token and an interaction; `State`
//! ranks the rail and answers `wants_attention`. `orchd-base`'s own criterion was
//! "nothing that keeps runtime state", and this half never met it — it was down
//! there only because `git` needs the file and diff value types, which stay.
//!
//! The glob below is what makes that split cost no call site a rename:
//! `crate::model::DiffFile` and `crate::model::Session` still resolve through one
//! path, and `use crate::model::*` still brings in both halves.

pub use orchd_base::model::*;

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;
use uuid::Uuid;

use crate::osc::{BlockedOn, Status};
use crate::pty::PtyHandle;

pub type SessionId = Uuid;

/// The eight characters a session goes by in logs and refusals.
pub fn short_id(id: &Uuid) -> String {
    id.to_string()[..8].to_string()
}
/// `"main"` for the privileged checkout, the worktree name otherwise.
pub type WorkspaceId = String;

// ---------------------------------------------------------------------------
// Workspace
// ---------------------------------------------------------------------------

/// A command the agent left running with `run_in_background`, until it ends.
///
/// The drawer's shells are the daemon's own processes and it knows when they end;
/// these are the agent's, so they are read from what Claude Code records: the
/// start from the `PostToolUse` that returns a `backgroundTaskId`
/// ([`background_started`]), the end from the `<task-notification>` it writes
/// into the transcript ([`crate::store::ended_tasks`]). The rail draws each one
/// beside the drawer's, on the session's own row.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct BackgroundTask {
    /// Claude Code's id for the task, which its end notification names.
    pub id: String,
    /// What the rail calls it: the program the command runs ([`program_of`]).
    pub program: String,
    /// The agent's own description of the command, for the tooltip.
    pub description: String,
}

/// The task a `Bash` tool call left running, from the hook's input and answer.
///
/// `None` for every other call, which is nearly all of them: a call that ran to
/// completion has no `backgroundTaskId` in its answer.
pub fn background_started(
    input: Option<&serde_json::Value>,
    response: Option<&serde_json::Value>,
) -> Option<BackgroundTask> {
    let id = response?.get("backgroundTaskId")?.as_str()?.to_string();
    let field = |k: &str| {
        input
            .and_then(|i| i.get(k))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
    };
    Some(BackgroundTask {
        id,
        program: program_of(field("command")),
        description: field("description").to_string(),
    })
}

/// The program a shell command runs, for a label one word long: `mise` for
/// `cd x && FOO=1 mise run release`. The last `&&` / `;` part is the one the
/// command is for, and leading assignments and a path are skipped. `bash` when
/// nothing is left that looks like a program.
pub fn program_of(command: &str) -> String {
    let last = command
        .split("&&")
        .flat_map(|p| p.split(';'))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .last()
        .unwrap_or_default();
    last.split_whitespace()
        .find(|w| !w.contains('='))
        .map(|w| w.rsplit('/').next().unwrap_or(w))
        .filter(|w| {
            w.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
        })
        .filter(|w| !w.is_empty())
        .unwrap_or("bash")
        .to_string()
}

/// One PR a session opened, as the session remembers it.
///
/// Title and link are kept so the pane header can still name and open a PR the
/// poll has stopped reporting; the open ones are drawn from the poll's own row.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct SessionPr {
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub number: u64,
    pub title: String,
    pub url: String,
    /// Set once the PR has ended; `None` while it is open, or when it ended while
    /// the daemon was not looking.
    pub outcome: Option<crate::forge::PrOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum WorkspaceKind {
    /// Docker stack, dev URL, `ng build --watch`.
    Main,
    Worktree {
        name: String,
    },
}

/// What `reconcile` last measured about a workspace's tree.
///
/// One struct on the `Workspace` rather than four maps keyed by workspace id
/// beside it. The maps were the older shape and leaked: teardown removed the
/// workspace but not its entries, and worktree ids are deterministic and reused
/// (`pr-<n>`), so recreating a torn-down workspace served the previous
/// incarnation's file list and counts until the next reconcile overwrote them.
/// Living on the entity, this cannot outlive what it describes.
///
/// `Default` is "measured nothing yet", which is also what a fresh workspace
/// shows before its first reconcile.
#[derive(Debug, Default, Clone)]
pub struct Tree {
    /// Everything changed since the branch point, committed and untracked both —
    /// or the first `state::CHANGED_CAP` of it, sorted by path.
    ///
    /// Truncated here rather than on the way out, so the big `Vec` is never held at
    /// all: this is cloned into every workspace of every snapshot, and a snapshot is
    /// built on every `notify`.
    pub changed: Vec<crate::model::DiffFile>,
    /// What `changed` would have been, uncapped. Equal to `changed.len()` in the
    /// ordinary case; larger is how the pane knows to say so.
    pub changed_total: u32,
    /// What this tree has checked out *now*.
    ///
    /// Not to be confused with `Workspace::branches`, which accumulates every branch
    /// a tree has ever held and is pruned only by a swap (§2). That set cannot
    /// answer "is main free" or "who has this PR", and asking it anyway is what
    /// made the rail offer to *swap* with a main already parked on its base, and
    /// the PR row point at whoever sat in main next.
    pub branch: Option<String>,
    /// `merge-base(upstream, HEAD)` — the commit `changed` is measured from.
    pub base: Option<String>,
    /// (behind, ahead) against the upstream base.
    pub divergence: (u32, u32),
    /// Commits this branch holds that its own remote does not.
    ///
    /// Not derivable from `divergence`, which is measured against the *base*: a
    /// branch three commits ahead of `upstream/develop` may have pushed all three
    /// or none of them.
    pub unpushed: u32,
    pub rebasing: bool,
    /// Whether `reconcile` has ever filled the fields above.
    ///
    /// **The one thing `Default` could not express.** Every field here is a
    /// measurement whose "not measured yet" value is indistinguishable from a real
    /// answer: no changed files reads as a clean tree, `changed_total` 0 as zero
    /// files, `divergence` (0,0) as up to date. That was harmless while the first
    /// sweep finished before the window opened. It stopped being harmless when the
    /// sweep moved off the critical path, because then the pane is on screen while
    /// the answer is still unknown, and a clean-looking tree is a lie the user
    /// cannot see through. The pane shows a loader on `false`.
    pub measured: bool,
}

pub struct Workspace {
    pub id: WorkspaceId,
    pub path: PathBuf,
    pub kind: WorkspaceKind,
    /// Every branch this tree has held, for teardown's unpushed-work check.
    /// **History, not ownership**: ask [`Tree::branch`] what it holds now.
    pub branches: HashSet<String>,
    pub processes: Vec<Process>,
    /// Main only: the exclusivity mutex. The dev URL is bound to main, so
    /// occupancy *is* the lease — there is no separate mechanism (§2).
    pub occupant: Option<SessionId>,
    /// Last reconcile's measurements. See [`Tree`] for why this is not a set of
    /// side maps.
    pub tree: Tree,
    /// Uncommitted work parked out of a rebase's way, if any is.
    ///
    /// **Not on [`Tree`], deliberately.** Everything there is measured by the
    /// sweep, and this is not: the daemon knows because it did the banking, and
    /// asking git per workspace per sweep would be an eighth exec on a walk whose
    /// whole cost is execs. A restart re-derives every one of these with a single
    /// `git for-each-ref` on main, since refs are per-repository.
    pub banked: Option<crate::model::Bank>,
}

impl Workspace {
    pub fn is_main(&self) -> bool {
        matches!(self.kind, WorkspaceKind::Main)
    }
}

// ---------------------------------------------------------------------------
// Cutting a worktree
// ---------------------------------------------------------------------------

/// What a worktree cut is doing, while it does it.
///
/// **Cutting a tree is other people's scripts, and they are the slow part.** The
/// repo's `WorktreeCreate` fetches, checks out 18k files and warms git. The board said
/// `creating a worktree` for all of it, so ten seconds of real work looked
/// identical to a button that had done nothing.
///
/// One slot per daemon rather than one per create. Two cuts at once is possible
/// through the API and the board already refuses it (`asTheOnlyCreate`), so a map
/// would buy a key nobody reads for a case nobody can reach from the page.
///
/// Here in `model` because `orchd`'s `Snapshot` carries it and `state` may
/// not import the modules that fill it — a shape lives in `model`, the module that
/// fills it depends on `model`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct CreateRun {
    /// The worktree being made. Carried so the pane can name it once the create
    /// has moved on to a step that does not.
    pub name: String,
    /// The script running now, by the name it is configured under:
    /// `WorktreeCreate`, `worktree init`, `worktree setup`.
    pub step: String,
    /// False once the scripts are done. The session's own boot follows, and the
    /// board keeps its overlay up for that — so this going false is not the end of
    /// the create, only the end of what this reports on.
    pub running: bool,
    /// What the scripts said, oldest first, capped at [`CREATE_LINES`].
    pub lines: Vec<String>,
    /// The step that failed, and how. A worktree hook is never fatal, so a run can
    /// carry on past this — it is a note on the output, not a terminal state.
    pub failed: Option<String>,
}

/// How much of a create's output is kept.
///
/// A tail, not a log: this rides every snapshot while a create runs, and the pane
/// shows the last few lines of it. A script that prints a build is not something
/// to accumulate in memory and push over a websocket.
pub const CREATE_LINES: usize = 200;

/// Whether a cut reports to the board, or only to the log.
///
/// **[`CreateRun`] is one slot, not one per workspace.** A cut nobody asked for —
/// filling the spare pool — runs at the same time as one somebody did, and every
/// reporting call on the way down (`create_begin`, `create_step`, `create_lines`,
/// `create_failed`, `create_end`) writes that single slot without checking whose
/// it is. So a quiet cut would overwrite the step name, interleave its hook's
/// output into somebody's overlay, and flip `running` to false while their own
/// `WorktreeCreate` was still fetching.
///
/// Carried as an argument rather than inferred, because the two cuts are the same
/// code: the only thing that separates them is whether a person is waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Board {
    /// A person asked for this tree and is watching the overlay.
    Loud,
    /// The daemon decided to cut this tree. `tracing` is the only audience.
    Quiet,
}

impl Board {
    pub fn is_loud(self) -> bool {
        self == Board::Loud
    }
}

impl CreateRun {
    /// Add a line, dropping the oldest once the cap is reached.
    pub fn push(&mut self, line: String) {
        if self.lines.len() >= CREATE_LINES {
            self.lines.remove(0);
        }
        self.lines.push(line);
    }
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// Why a session ended when orchd did not end it. See [`Session::killed`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum Killed {
    /// A signal orchd did not send: `kill -9` from a terminal, the kernel's OOM
    /// killer, or systemd-oomd.
    Outside,
    /// A restart that stopped the agent and could not start it again (#72). The
    /// row stays where it was rather than going to the archive, where a restart
    /// round that failed six sessions at once left each to be found by hand.
    Restart,
}

/// Why a session is waiting on you.
///
/// Running in auto-accept mode, permission prompts almost never fire; what
/// actually gates progress is Claude finishing a turn (§2). A completed turn is
/// not a quiet success, it is an idle agent.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum TurnReason {
    /// `Stop` — the common case under auto-accept.
    TurnComplete,
    AskedAQuestion,
    /// Rare in auto mode.
    NeedsPermission,
    /// The agent has to be signed in before it goes on. Said by its status report
    /// alone ([`Session::agent_says`]).
    NeedsSignIn,
    /// Opened, never prompted. Idle in the sense that matters to the guards —
    /// nothing is running and nothing will until you type — but not idle in the
    /// sense the rail shouts about, because you only just opened it.
    Ready,
    /// You cut the turn short — an escape or a `^C` into the pane.
    ///
    /// Its own reason because **`Stop` does not fire on a user interrupt**, so
    /// nothing else ever ends that turn: a session stayed `Working` until its next
    /// completed turn, which for one abandoned mid-thought is never. Main sat that
    /// way for eight minutes with a live, idle agent in it, and the rail said it was
    /// working the whole time.
    ///
    /// Not folded into `TurnComplete`, because the two disagree about what is owed:
    /// see the `interrupted` arm of [`Session::set_state`].
    Interrupted,
}

/// A tool stopped at a prompt, and whose it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitedTool {
    pub tool: String,
    /// The subagent that called it, `None` for the session's own agent.
    pub agent: Option<String>,
    /// What it asks, when the tool is [`QUESTION_TOOL`]. Here rather than on the
    /// session, so it goes wherever the wait goes and nothing has to clear it.
    pub asking: Option<Asking>,
}

/// The agent's own question, as `PermissionRequest` carried it.
///
/// Not an [`Interaction`]: that one is `orch ask`'s, answered through the daemon,
/// and this one is answered by a key in the pane.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct Asking {
    /// The daemon's own, so an answer names the question it is for. Claude Code's
    /// `prompt_id` cannot: it is the turn's, the same for every question in one.
    pub id: uuid::Uuid,
    pub questions: Vec<AgentQuestion>,
}

/// One question of [`QUESTION_TOOL`]'s input. Every field may be missing, because
/// the shape is Claude Code's and a question worded in a newer one is still worth
/// showing for the part that reads.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct AgentQuestion {
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub header: String,
    #[serde(default, alias = "multiSelect")]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<AgentOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct AgentOption {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
}

impl Asking {
    /// Read off the tool's input. `None` when no question is in it, so a shape this
    /// build cannot read shows the state alone, as it did before.
    pub fn read(tool_input: Option<&serde_json::Value>) -> Option<Self> {
        let questions: Vec<AgentQuestion> = tool_input?
            .get("questions")?
            .as_array()?
            .iter()
            .filter_map(|q| AgentQuestion::deserialize(q).ok())
            .filter(|q| !q.question.is_empty())
            .collect();
        (!questions.is_empty()).then_some(Asking {
            id: uuid::Uuid::new_v4(),
            questions,
        })
    }
}

impl TurnReason {
    /// Whether the pane is waiting on an answer rather than on a prompt: a
    /// keystroke there is consent or a choice, and a respawn loses the question.
    pub fn awaits_an_answer(self) -> bool {
        matches!(
            self,
            TurnReason::AskedAQuestion | TurnReason::NeedsPermission | TurnReason::NeedsSignIn
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum State {
    Starting,
    Working,
    YourTurn {
        #[cfg_attr(
            any(test, feature = "test-util"),
            ts(type = "{ secs_since_epoch: number, nanos_since_epoch: number }")
        )]
        since: SystemTime,
        reason: TurnReason,
    },
    /// A main-workspace session that reached `Stop` while `ng-watch` is red is
    /// not waiting on a prompt, it is broken. Red outranks ochre (§2).
    BuildFailing {
        summary: String,
        /// The wait this red build is drawn over, which is still what the pane
        /// holds and what comes back when the build goes green.
        ///
        /// **Not only a finished turn.** A build goes red under whatever the
        /// session was waiting on, so a question or a permission prompt became
        /// `BuildFailing`, and green then turned it into "turn complete" — and
        /// `safe_to_restart` said yes to a session sitting on a permission prompt,
        /// which the restart throws away.
        covers: TurnReason,
    },
    Error {
        message: String,
    },
    Exited,
    Archived {
        resumable: bool,
    },
}

impl State {
    /// Rail ordering (§9): BuildFailing → YourTurn → Working → Archived.
    ///
    /// One rank per state and nothing else. A run started with a skill used to be
    /// demoted below an interactive `Working`, on the reasoning that it is
    /// unattended by definition; it is an ordinary session now, and it sits where
    /// its state puts it.
    pub fn rank(&self) -> u8 {
        match self {
            State::BuildFailing { .. } => 0,
            State::Error { .. } => 1,
            // A finished turn outranks a session you have not typed into yet.
            State::YourTurn { reason, .. } => {
                if *reason == TurnReason::Ready {
                    3
                } else {
                    2
                }
            }
            State::Working | State::Starting => 3,
            State::Exited => 5,
            State::Archived { .. } => 6,
        }
    }

    pub fn waiting_since(&self) -> Option<SystemTime> {
        match self {
            State::YourTurn { since, .. } => Some(*since),
            _ => None,
        }
    }

    /// Whether a respawn now costs nothing but the scrollback.
    ///
    /// **A question on screen is not idle, and that is the rule's one subtle
    /// half.** `--resume` reopens the conversation at its prompt and does not
    /// re-ask, so a restart under `AskedAQuestion` or `NeedsPermission` throws the
    /// question away while the agent waits on the answer to it. `Working` and
    /// `Starting` would lose the turn itself. Everything else has reached the
    /// prompt: a finished turn, a pane nobody has typed into, a turn you cut
    /// short, a red build, an error.
    pub fn safe_to_restart(&self) -> bool {
        match self {
            State::YourTurn { reason, .. } | State::BuildFailing { covers: reason, .. } => {
                !reason.awaits_an_answer()
            }
            State::Error { .. } => true,
            State::Starting | State::Working | State::Exited | State::Archived { .. } => false,
        }
    }

    /// Whether the last turn is over and no other has begun, so a failure arriving
    /// now is not a turn's.
    ///
    /// `Interrupted` is not here: an escape the agent did not take leaves the turn
    /// running, and that turn can still fail.
    pub fn between_turns(&self) -> bool {
        matches!(
            self,
            State::YourTurn { reason, .. } | State::BuildFailing { covers: reason, .. }
                if matches!(reason, TurnReason::TurnComplete | TurnReason::Ready)
        )
    }

    pub fn is_live(&self) -> bool {
        !matches!(self, State::Exited | State::Archived { .. })
    }

    /// Whether an agent is actually doing something here.
    ///
    /// Not the same as "live": a session waiting at its prompt, or one stopped
    /// on a red build, is live but idle. Actions that would fight a running
    /// agent — rebasing under it, starting `fix-pr` on its branch — ask this,
    /// not `is_live`.
    pub fn is_busy(&self) -> bool {
        matches!(self, State::Working | State::Starting)
    }

    /// Whether this is idle time worth surfacing as attention.
    ///
    /// A session you opened a moment ago and have not typed into is not an
    /// agent waiting on you, so it does not join the count (§2's metric is
    /// agent-minutes lost, not terminal-minutes open).
    pub fn wants_attention(&self) -> bool {
        match self {
            State::YourTurn { reason, .. } => *reason != TurnReason::Ready,
            State::BuildFailing { .. } | State::Error { .. } => true,
            _ => false,
        }
    }
}

/// The PR pass a session was started to run, when it was started as one.
///
/// **One field rather than two.** `pr` and `command` are inseparable — a pass with
/// no PR means nothing, and a PR with no pass is just a session that happens to be
/// on a branch — so they live in one `Option` and the impossible pair cannot be
/// written down.
///
/// **What reads `command`, and why a skill cannot answer it.** The instructions
/// live in `skills/` now, so this is no longer "which prompt did the daemon type".
/// It is the things the daemon has to know *around* the agent rather than
/// inside it: which settle path an exit dispatches to (`spawn::watch_session_exit`),
/// which chip a PR row shows while the run is live (`fixing`, `handling`), and
/// whether a stored record is a pass this build still runs
/// (`store::OnDiskKind::is_retired`). Every one of those happens before the first
/// turn or after the last.
///
/// It carries **no opinion about attention.** `Kind::Automation` used to, and the
/// rail demoted a running pass and painted it teal on the strength of it — which
/// went wrong the moment a pass meant "a pane you are watching" as well as "a run
/// nobody is". A session is a session; its state says whether it wants you.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct Pass {
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub pr: u64,
    pub command: String,
}

impl Pass {
    /* **The commands a run can carry, in one place.**

    Each is also the directory its vendored skill lives in, because the first turn
    is typed as `/orchd:<command> <pr>` — `skills_are_named_after_commands` asserts
    exactly that pair. A literal at the spawn site and another at the place that
    reacts to the exit is how the two stop agreeing without anything failing, which
    is why these were constants at all.

    They were one per feature module, and that is what made `spawn` import the two
    modules that import `spawn`: the spawn records the command, the route finds it,
    the rail colours by it and the exit watcher settles on it, so every one of those
    reached into `fix_pr` or `triage` for a string. The vocabulary belongs to the
    shape. */
    /// The run that rebases and force-pushes until CI is green (§8).
    pub const FIX_PR: &'static str = "fix-pr";
    /// The pane pass over a PR's review threads, and the rail's default review verb.
    pub const HANDLE_REVIEW: &'static str = "handle-review";
    /// A review of a PR, usually someone else's, from the review queue's menu.
    /// Reads and posts; never pushes.
    pub const REVIEW: &'static str = "review";

    /// The pass a prompt asks for: `/orchd:fix-pr 4` from Claude Code,
    /// `orchd:fix-pr 4` from Codex, the shapes [`Agent::skill_line`] types. The
    /// `Skill` tool's `skill` and `args`, joined by a space, read the same.
    ///
    /// [`Agent::skill_line`]: crate::agent::Agent::skill_line
    pub fn prompted(prompt: &str) -> Option<PromptedPass> {
        let mut words = prompt.split_whitespace();
        let word = words.next()?;
        let skill = word
            .strip_prefix('/')
            .unwrap_or(word)
            .strip_prefix("orchd:")?;
        let command = [Self::FIX_PR, Self::HANDLE_REVIEW, Self::REVIEW]
            .into_iter()
            .find(|c| *c == skill)?;
        Some(PromptedPass {
            command: command.to_string(),
            pr: words
                .next()
                .and_then(|n| n.trim_start_matches('#').parse().ok()),
        })
    }

    /// The refusal for a press on a tree this pass is working in.
    ///
    /// One sentence for the press (`triage::hand_to_live_session`) and for the PR
    /// row that previews it (`state::Press`): the row's tooltip and the press's
    /// toast were the same words written twice, and an edit to one would have had
    /// the row promise a reason the press then did not give.
    pub fn holds_tree(command: &str, workspace: &str) -> String {
        format!("a {command} run is working in {workspace}; wait for it to finish or stop it first")
    }
}

/// A pass asked for in a conversation rather than started as its own run: typed,
/// pressed onto a live session, or picked up by the agent through its `Skill`
/// tool. It has no record of its own, so this is all the PR row has to go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptedPass {
    pub command: String,
    /// The PR it named. Without one it is the PR on the session's branch, and a
    /// session in main typing `/orchd:handle-review 12` is otherwise invisible.
    pub pr: Option<u64>,
}

impl PromptedPass {
    /// Whether it holds the row past the turn that asked for it. `handle-review`
    /// spends most of its life waiting on the person, for answers and for the go
    /// to post, so it holds until it says it is done (`orch done`). The others
    /// finish inside their turn.
    pub fn outlives_turn(&self) -> bool {
        self.command == Pass::HANDLE_REVIEW
    }
}

/// The refusal for a PR whose head is someone else's branch of that name.
///
/// One sentence for every press that refuses it and for the PR row that previews
/// it, for the reason [`Pass::holds_tree`] is one.
pub fn cannot_open_pr(pr: u64, why: &str) -> String {
    format!("#{pr} cannot be opened in this checkout: {why}")
}

/// An outstanding "may this session reach that folder?" question.
///
/// Both halves are needed at the moment the answer lands: the id says the question
/// was the daemon's own rather than one the agent wrote for itself, and the path
/// says what a yes grants. See [`Session::outside_ask`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideAsk {
    pub id: Uuid,
    pub path: PathBuf,
}

/// What an `orch` command wants to do to something the caller did not spawn, and
/// so has to ask the person about first. Exact, so a yes covers only what the
/// question said: a yes to one name is not a yes to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    Kill(SessionId),
    Rename(SessionId, Option<String>),
    Teardown(WorkspaceId),
    /// `orch new --project`: a session in another checkout, by its name there.
    Spawn(String, crate::elsewhere::Forwarded),
    /// `orch automations add | edit`: the rule as it will be saved, as JSON, so a yes
    /// to one rule is not a yes to the same id with another prompt. A string rather
    /// than the rule itself because `trigger` already reads this module.
    RuleSave(String),
    RuleDelete(Uuid),
    /// `orch automations run`, and what the run is for.
    RuleRun(Uuid, String),
}

/// An outstanding [`Approval`] question, and whether the person said yes.
///
/// The id for the same reason as [`OutsideAsk`]'s: only the daemon's own question
/// may grant, never one the agent wrote. `granted` is set by the answer and spent
/// by the call that follows, so one yes does the thing once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalAsk {
    pub id: Uuid,
    pub act: Approval,
    pub granted: bool,
}

/// A merged lower PR whose upper branch still carries its commits: the restack
/// onto the base that is owed, queued by the PR poll and done off its lock.
#[derive(Debug, Clone)]
pub struct MergedUnder {
    pub upper: String,
    pub number: u64,
    pub stack: crate::overlap::Stack,
}

/// What one preview token may read. See `preview`.
///
/// Here rather than beside the handler because [`crate::state::AppState`] holds
/// the map, and `state` importing `preview` would be a cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewGrant {
    pub workspace: WorkspaceId,
    /// The page the token was minted for, workspace-relative.
    pub page: String,
    /// Whether git ignores that page, which makes it build output: its own
    /// directory is then served even though git ignores it too.
    pub page_ignored: bool,
    /// A page no workspace holds (`preview::outside_file`), resolved. Only that
    /// file is served: its folder is somewhere an agent left it, not a site, so
    /// nothing beside it is read. `workspace` and `page_ignored` are unused then.
    pub outside: Option<std::path::PathBuf>,
    /// Minted for a picture on a refinement's question: the page is served with the
    /// script that answers the card in it (`preview::with_picture`). Part of the
    /// grant, so the file pane's token for the same page never carries it.
    pub picture: bool,
    /// The real folder of a picture's page that the worktree only links to, a `.plan`
    /// shared by every worktree: that folder is served and nothing beside it.
    pub linked: Option<std::path::PathBuf>,
}

/// How to rebuild a torn-down worktree so an archived session can be resumed (§2).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "recovery", rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum ArchiveState {
    Recoverable {
        name: String,
        branch: String,
        head_sha: String,
    },
    /// Branch gone and sha unreachable — the transcript is readable, the
    /// session cannot be continued.
    TranscriptOnly,
}

pub struct Session {
    /// Also `$ORCH_SESSION_ID` and the `--session-id` handed to Claude, so the
    /// daemon's id and the Claude session id are the same value.
    pub id: SessionId,
    pub workspace: WorkspaceId,
    pub state: State,
    /// The PR pass this session runs, if it was started as one. See [`Pass`].
    pub pass: Option<Pass>,
    pub pty: Option<Arc<PtyHandle>>,
    pub pid: Option<u32>,
    pub cwd: PathBuf,
    pub title: Option<String>,
    /// A name you typed, which stands in for `title` for as long as it is set.
    ///
    /// Its own field rather than a write into `title`, because `Stop` refreshes the
    /// ai-title on every turn (`hooks::stop`) — a rename stored there would hold
    /// until the agent finished its next turn and then silently revert. Cleared by
    /// renaming to nothing, which hands the row back to Claude Code's own naming.
    pub name: Option<String>,
    pub transcript_path: Option<PathBuf>,
    pub archived_transcript: Option<PathBuf>,
    /// True once archiving has been settled: either the transcript was copied,
    /// or there was none to copy. A session killed before its first turn never
    /// gets a `.jsonl`, and must not block teardown forever.
    pub transcript_archived: bool,
    pub recovery: Option<ArchiveState>,
    pub created_at: SystemTime,
    pub state_since: SystemTime,
    /// The branch this conversation is about, as opposed to the tree it sits in.
    ///
    /// Those are the same thing right up until a swap, which exchanges what two
    /// trees have checked out. Without this the daemon can only pair a
    /// conversation with a *directory*, so a swap moved the branch and left the
    /// conversation behind: a pane whose transcript and whose changed files were
    /// about different pieces of work, with nothing saying so.
    ///
    /// Read from the tree when a session is created and carried across a resume or
    /// a fork, because a conversation already knows its branch and the tree it
    /// comes back to may have drifted. `None` for a record written before this
    /// existed, which is why nothing here ever treats it as an assertion: an
    /// unknown branch travels nowhere.
    pub branch: Option<String>,
    /// Paths reported dirty by `PostToolUse` since the last reconcile (§4).
    pub dirty_paths: HashSet<PathBuf>,
    /// The agent's background commands still running. In memory only: Claude Code
    /// kills them with the process, so the exit watcher empties this and a load
    /// from disk starts without any.
    pub background: Vec<BackgroundTask>,
    /// Blocked tool calls surfaced by `worktree-edit-boundary` (§11) — an agent
    /// editing outside its worktree is a prompt problem worth seeing.
    pub boundary_violations: Vec<String>,
    pub last_reconcile: Option<SystemTime>,
    /// The agent's own credential, and only for asking.
    ///
    /// `ORCHD_TOKEN` opens all 41 API routes, including the ones that post to
    /// GitHub and tear down worktrees. Handing that to the agent would make "the
    /// daemon owns outward writes" a sentence in a prompt rather than something
    /// the API enforces, so a session gets a token of its own that unlocks the
    /// interaction routes and nothing else. Never serialized: it lives as long as
    /// the process it was minted for.
    pub ask_token: String,
    /// What this session is blocked on, waiting for you to answer.
    ///
    /// The one place the daemon holds state *for* a running agent rather than
    /// about it: the agent asks, the SPA renders this from the snapshot, and the
    /// answer releases the tool call the agent is sitting in.
    pub interaction: Option<Interaction>,
    /// The folders you said this session may run git in, beyond its own worktree.
    ///
    /// `guard::isolation` refuses every other one by default, and the refusal
    /// tells the agent to ask; `orch outside <path>` puts the question to you
    /// through the ordinary ask box and this is what a yes appends.
    ///
    /// **One folder per yes, not one per session.** It was a `bool`, so the first
    /// grant — a `git -C` at one checkout you had a reason for — let the session
    /// reach *every* checkout for the rest of the conversation, and the question
    /// that named a folder was answered about all of them. A grant covers the
    /// folder it names and what is under it ([`Session::outside_granted`]), which
    /// is the smallest thing that still answers the case the ask is raised for.
    ///
    /// **Deliberately not on `store::SessionRecord`**: these are
    /// decisions about the conversation in front of you, and a restart is exactly
    /// the moment to ask again rather than to assume.
    ///
    /// Compared textually, like the rule that reads them: `guard::resolve` folds
    /// `.` and `..` and follows no symlink, and a grant that canonicalised would
    /// stop matching the paths the refusal names.
    pub outside_grants: Vec<PathBuf>,
    /// The ask that would grant one, and the folder it would grant.
    ///
    /// The id is here so only the daemon's own question can grant: without it the
    /// grant would key on an option *value*, and an agent can write any value it
    /// likes into `orch ask` — it would be asking itself. The path is here because
    /// the answer route sees an id and an option, and the folder being granted is
    /// no longer derivable from either.
    pub outside_ask: Option<OutsideAsk>,
    /// The `orch kill`, `rename` or `teardown` question about something the caller
    /// did not spawn, and whether the person said yes. Memory only, like
    /// [`Session::outside_ask`]: a yes is about the conversation in front of them,
    /// not one after a restart.
    pub approval_ask: Option<ApprovalAsk>,
    /// Whether the last turn was cut off rather than allowed to finish.
    ///
    /// Every resumed session comes back `YourTurn { Ready }`: `SessionStart`
    /// cannot tell what the conversation was doing before the daemon went down,
    /// so one that was killed mid-sentence and one that had finished look
    /// identical at the prompt. This is the difference, carried across the
    /// restart, and it is what makes "continue" a true thing to say to some of
    /// them and an invented instruction to the rest.
    ///
    /// Maintained by [`Session::set_state`], because a turn starting and a turn
    /// ending are the only two things that change the answer.
    pub interrupted: bool,
    /// What the last `Stop` left out that a restart kills, in words: "monitor",
    /// "background agent", "workflow", "scheduled wake-up". Continue names them
    /// to a session the restart cut off ("continue, and start your monitor
    /// again"), so the agent knows its watcher is gone. Empty when nothing was
    /// left out, and for a record from before this existed.
    pub left_kinds: Vec<String>,
    /// The restart that brought this session back killed a shell its agent had left
    /// running in the background. The turn had ended, so `interrupted` is false,
    /// and nothing would wake the agent again: Claude Code writes a notice into the
    /// conversation and starts no turn for it.
    ///
    /// Set from [`Session::background_shell`] where the record is saved, and cleared
    /// by the next turn. A dev server counts too, because the hook cannot tell one
    /// from a test run, which is why Continue says "if you still need it".
    pub shell_lost: bool,
    /// The idle state a respawn under the same id comes back in, instead of `Ready`.
    ///
    /// `SessionStart` turns a `Starting` record into `Ready`, which is right for a
    /// session you just opened and wrong for one the daemon restarted under you: a
    /// restart onto the installed Claude Code turned "turn complete" into "ready" and
    /// reset the wait clock to zero, and the rail then said you owed it nothing.
    /// Taken by that hook, so it applies once.
    pub comes_back_as: Option<State>,
    /// Whether a turn has *ever* started in this session.
    ///
    /// A session that spawned and was never typed into owns a headers-only
    /// transcript, which `claude --resume` opens and then exits — so "is there a
    /// file" is the wrong question before a resume or a fork, and this is the right
    /// one. Set once, when the first `Working` is entered, and never cleared: the
    /// point is only whether the conversation ever became real. Read in place of a
    /// per-snapshot file stat, so the answer is free on the hot path.
    pub had_a_turn: bool,
    /// The conversation this one was cut from, if it was forked.
    ///
    /// Kept as the id rather than a flag: the fork shares every earlier turn with
    /// it, so knowing *which* one is the difference between two rows that read
    /// identically and two you can tell apart.
    pub forked_from: Option<SessionId>,
    /// The last open PR seen on this session's branch.
    ///
    /// **Kept on the session, because the forge forgets it.** The poller only
    /// answers for open PRs, and the daemon remembers ten ended ones in memory —
    /// so an archive row weeks old had no way to say which PR it was. Written by
    /// [`crate::state::Inner::note_session_prs`], and not cleared when a PR ends:
    /// a PR that merged is still the PR this conversation was about. A hand edit
    /// changes it (`Inner::edit_session_prs`): unlinking this one moves it to the
    /// newest still linked, or clears it when none is.
    pub pr: Option<u64>,
    /// Every branch this session's tree held while the session was live, oldest
    /// first, beside [`Self::branch`] which follows the tree and so is only ever the
    /// current one.
    ///
    /// **What lets a session own more than one PR.** An agent cuts a branch off its
    /// own PR and opens the next one, and a session that only knew its current
    /// branch lost the PRs behind it: the rail said `merged` while the next one was
    /// red. Credited to every live session in the tree, so main with
    /// sharing on gives each of them the branch; there is no way yet to tell which
    /// of them moved it.
    pub branches: Vec<String>,
    /// Every PR seen on [`Self::branches`], in the order they were opened, kept
    /// after they end for the reason [`Self::pr`] is. Edited by hand too: the
    /// app's PR menu and `orch pr` add one by number and take one off.
    pub prs: Vec<SessionPr>,
    /// PRs taken off this session by hand. The branch match in
    /// `Inner::note_session_prs` would link them again on the next poll, so it
    /// skips these; adding one back takes it off this list.
    pub prs_unlinked: Vec<u64>,
    /// The tool a question or a permission prompt is waiting on. Only that tool
    /// finishing, or its own agent starting the next one, lifts the wait: a tool
    /// started beside it, or another agent's, finishes while the prompt is still
    /// open. Memory only, like the state it qualifies.
    pub waits_on_tool: Option<WaitedTool>,
    /// The tool that asked for permission last, from `PermissionRequest`, which
    /// comes before the prompt's `Notification` and names what that one does not.
    /// Not a wait by itself: another hook may approve the request. Memory only,
    /// like `waits_on_tool`.
    pub permission_asked: Option<WaitedTool>,
    /// Set while a wait is one the agent's own status report says
    /// ([`Session::agent_says`]), and what it said, which may be nothing. **That report
    /// also ends it**, so no hook does. Memory only, like `waits_on_tool`.
    pub said_wait: Option<Option<String>>,
    /// The tool the session's own agent started last, from `PreToolUse`. A
    /// permission prompt arrives right after the start of the tool it is for, and
    /// this is how a question is told from a permission prompt without trusting
    /// the prompt's wording. Memory only, like `waits_on_tool`.
    pub last_tool: Option<String>,
    /// The PR pass the last prompt asked for, typed by a PR row's button or by
    /// hand (`/orchd:fix-pr`), or started by the agent's `Skill` tool. While it
    /// holds ([`PromptedPass::outlives_turn`]), the row shows the pass running
    /// rather than offering it again. Memory only, like the state it qualifies.
    pub prompted_pass: Option<PromptedPass>,
    /// The session whose `orch new` created this one.
    ///
    /// What lets `orch kill` end a session without asking: the ask token opens
    /// asking and spawning, so the destroy it reaches unasked is exactly the
    /// sessions that same token brought into being. Any other session is a question
    /// to the person first, or an agent that misread an id could end the
    /// conversation you were sitting in.
    pub spawned_by: Option<SessionId>,
    /// The sessions that may `orch rename` this one without asking each time (#82).
    ///
    /// A session that keeps other names up to date asked for every change, and the
    /// person clicked yes to the same thing all day. There is no way to take it back but
    /// to close one of the two, which was decided: a wrong name costs a rename. A rename
    /// only: `orch kill` and `teardown` stay a question every time. Persisted, and
    /// ended by [`crate::state::Inner::end_rename_grants`].
    pub rename_grants: Vec<SessionId>,
    /// Whether that same `orch new` cut the worktree this session sits in.
    ///
    /// Separate from [`Session::spawned_by`] because it decides a *destructive*
    /// step: discarding a session the daemon cut a tree for should take the tree
    /// with it, and discarding one that was put into a tree you already had must
    /// leave that tree alone. Teardown's preflight would refuse a dirty or unpushed
    /// tree either way, but a clean worktree of yours is not the agent's to remove.
    pub spawn_cut_worktree: bool,
    /// The model and effort it was spawned on (`orch new --model --effort`), handed
    /// to the agent again on every resume ([`crate::agent::Launch`]).
    pub launch: crate::agent::Launch,
    /// A one-off message for the agent, delivered as the refusal of its next tool
    /// call (`pre_edit`).
    ///
    /// The daemon can move a conversation between checkouts, and until this the
    /// agent was never told: it came back believing it was in the tree it had been
    /// reading all along, and the first thing it did with a remembered path was
    /// wrong. The moment it reaches for a tool is the moment that starts to matter.
    ///
    /// Taken, not read: delivered exactly once. Carried across a resume and
    /// persisted, because a session moved while it was not running is told when
    /// auto-resume brings it back, which may be days later.
    pub arrival_notice: Option<String>,
    /// The overlaps this session's agent has been told about, as `(path, other
    /// workspace, conflict)`, so each is said once.
    ///
    /// An overlap that grows from the same file to a conflict is a new entry and
    /// is said again. Persisted (`SessionRecord`) and carried on a resume: a card
    /// that said "is told on its next prompt" after every restart, about sessions
    /// that had been told, read as if they had not.
    pub told_overlaps: HashSet<(String, String, bool)>,
    /// The files this session was warned about at an edit, as `(path, other
    /// workspace)`: another live session had changed the file first. Said once,
    /// because the warning is a refused edit. Memory only.
    pub edit_warned: HashSet<(String, String)>,
    /// The files git could not merge with upstream when this session was last
    /// told, so a list it has heard is not said again. Persisted, like the above.
    pub told_upstream: Vec<String>,
    /// What orchd did to this session's branch (a restack, a stack rebase),
    /// said on its next prompt: its commit ids changed under it. The one note a
    /// prompt still carries; everything about conflicts waits for a push.
    pub restacked: Option<String>,
    /// What waits for this session's next `git push` or `gh pr create`, beside
    /// what is worked out then (`crate::push`): a merge under its stack that it
    /// has to move off, a stack base it has to see to.
    pub push_notes: Vec<String>,
    /// The push note this session was last held on, so the retry goes through.
    pub push_held: Option<u64>,
    /// Every point a push note has said to this session, so each is said once
    /// and a later push is not held again over what it already knows.
    pub push_said: HashSet<u64>,
    /// Messages from other agents (`orch tell`), typed in as one turn once this
    /// session is idle, so a message never lands in the middle of a turn.
    ///
    /// Memory only: a restart ends the turns these were answering anyway, and a
    /// message typed into a conversation that has moved on is noise.
    pub inbox: Vec<crate::sender::Waiting>,
    /// What was typed for a device other than this desktop, so a prompt can say who sent it.
    pub sent: Vec<crate::sender::Sent>,
    /// The half-typed line every device but the desk shares.
    pub draft: crate::sender::Draft,
    /// How many messages this session has sent each other session, held to
    /// [`crate::state::TELL_CAP`] so two agents cannot talk until the budget is
    /// gone. Memory only, like the inbox.
    pub told: HashMap<SessionId, u32>,
    /// Written into the pty once `SessionStart` fires.
    ///
    /// `initialUserMessage` is only honoured in non-interactive mode, and a
    /// `/resolve` session is interactive so you can take it over mid-flight — so
    /// the invocation is typed in instead (§8). Taken with [`Session::first_prompt`].
    pub pending_prompt: Option<crate::sender::Waiting>,
    /// Respawn this session once it is safe to interrupt, so it picks up the
    /// `claude` installed now rather than the one it started with.
    ///
    /// **On the record, and cleared by nothing.** The restart rebuilds the record
    /// from [`Session::new`] under the same id, and that fresh record carries
    /// `false` — so the flag is gone the moment the respawn lands, and a restart
    /// that fails leaves it set for the watcher's next look.
    ///
    /// Not persisted, deliberately: a daemon that goes down respawns every
    /// session at boot, which is the restart this was waiting to do.
    pub restart_queued: bool,
    /// Quit because its checkout was folded away, and owed a resume when it
    /// unfolds — see [`crate::sleep`].
    ///
    /// Persisted, because the fold outlives the daemon: an app restart with the
    /// checkout still folded leaves this session archived rather than
    /// auto-resumed, and the unfold after it is what brings it back. Cleared the
    /// way [`Session::restart_queued`] is: the resume's fresh record carries `false`.
    pub asleep: bool,
    /// Ended by a signal orchd did not send, and owed a resume you start.
    ///
    /// The row stays among the live ones, says **stopped**, and its pane names the
    /// reason and offers Resume. **No auto-resume**: the usual sender is memory
    /// pressure, and a resume into the same pressure is killed again. Persisted,
    /// so a restart keeps the row where it was; cleared by the resume's fresh
    /// record, like [`Session::asleep`].
    pub killed: Option<Killed>,
    /// The last `Stop` listed a shell the agent left running in the background: a
    /// dev server, a test watcher. A sleep has to see them, because quitting the
    /// agent kills them. Saved only as [`Session::shell_lost`]: a resume starts none.
    pub background_shell: bool,
    /// The subagents Antigravity has running, by its ids. It says at a `Stop` that
    /// something still runs and not whether that is one of these, which will wake the
    /// session, or a dev server, which never does. Memory only: a resume starts none.
    pub subagents: std::collections::BTreeSet<String>,
    /// Its last `Stop` was left as [`State::Working`] for those subagents, and it was
    /// not woken since.
    pub stop_held: bool,
    /// The file this session's agent was executed from, symlinks resolved — see
    /// [`orchd_base::pty::which`]. `None` until the pty exists.
    ///
    /// Not persisted: every spawn records its own, and a record restored from disk
    /// is respawned before anything asks.
    pub agent_exe: Option<std::path::PathBuf>,
    /// Whether that file is no longer what a new spawn here would run — the agent
    /// was upgraded underneath this session. Set by `update::mark_stale`, and
    /// cleared the same way a restart clears [`Session::restart_queued`]: the
    /// respawn's fresh record carries `false`.
    pub agent_stale: bool,
    /// Which agent this conversation is, carried across a resume and a fork:
    /// a conversation cannot change agents, only be continued by its own.
    pub agent: crate::agent::Agent,
    /// The agent's own id for this conversation, when it is not [`Session::id`].
    ///
    /// Codex chooses its id and takes none, so it is read off the first hook that
    /// carries one and `codex resume` is given it. `None` for a Codex session that
    /// never had a turn, which has no conversation to resume either.
    ///
    /// **Claude Code's too, once it has moved off the daemon's.** `/clear` and an
    /// in-pane `/resume` start or open another conversation in the same process,
    /// and announce it with a `SessionStart` under its id. The record stays (the
    /// pty, the env and every hook still carry the daemon's id, which is how the
    /// hooks keep finding it), so a resume handed the daemon's id reopened the
    /// conversation you had cleared away. `None` while the two are one value.
    pub agent_session_id: Option<String>,
}

impl Session {
    pub fn new(id: SessionId, workspace: WorkspaceId, cwd: PathBuf, pass: Option<Pass>) -> Self {
        let now = SystemTime::now();
        Session {
            id,
            workspace,
            state: State::Starting,
            pass,
            pty: None,
            pid: None,
            cwd,
            title: None,
            name: None,
            transcript_path: None,
            archived_transcript: None,
            transcript_archived: false,
            recovery: None,
            created_at: now,
            state_since: now,
            branch: None,
            arrival_notice: None,
            told_overlaps: HashSet::new(),
            edit_warned: HashSet::new(),
            told_upstream: Vec::new(),
            restacked: None,
            push_notes: Vec::new(),
            push_held: None,
            push_said: HashSet::new(),
            inbox: Vec::new(),
            sent: Vec::new(),
            draft: Default::default(),
            told: HashMap::new(),
            dirty_paths: HashSet::new(),
            background: Vec::new(),
            boundary_violations: Vec::new(),
            last_reconcile: None,
            interrupted: false,
            left_kinds: Vec::new(),
            shell_lost: false,
            comes_back_as: None,
            had_a_turn: false,
            forked_from: None,
            pr: None,
            branches: Vec::new(),
            prs: Vec::new(),
            prs_unlinked: Vec::new(),
            waits_on_tool: None,
            permission_asked: None,
            said_wait: None,
            last_tool: None,
            prompted_pass: None,
            spawned_by: None,
            rename_grants: Vec::new(),
            spawn_cut_worktree: false,
            launch: Default::default(),
            outside_grants: Vec::new(),
            outside_ask: None,
            approval_ask: None,
            pending_prompt: None,
            restart_queued: false,
            asleep: false,
            killed: None,
            background_shell: false,
            subagents: Default::default(),
            stop_held: false,
            agent_exe: None,
            agent_stale: false,
            agent: crate::agent::Agent::Claude,
            agent_session_id: None,
            // Always a real one, so an empty stored token can never match an
            // empty header.
            ask_token: crate::secret::random_token(),
            interaction: None,
        }
    }

    /// What to call this session: the name you gave it, else Claude Code's own.
    ///
    /// Every place that names a session in words goes through here, so a rename
    /// shows up in the refusals too — "main already has a live session (X)" naming
    /// a title you no longer use is the same bug as a rail row doing it.
    pub fn label(&self) -> Option<&str> {
        self.name.as_deref().or(self.title.as_deref())
    }

    /// May this session run git in `path`, because you said so?
    ///
    /// A grant covers the folder it names and everything under it, which is what
    /// makes one yes enough for the command that raised the question: an agent
    /// refused at `/repo` is usually aimed at `/repo` and then at something inside
    /// it. Prefix matching, textual, like [`crate::guard`]'s own rule.
    pub fn outside_granted(&self, path: &std::path::Path) -> bool {
        self.outside_grants.iter().any(|g| path.starts_with(g))
    }

    /// Whether resuming this session would find a conversation to continue.
    ///
    /// Two conditions, both load-bearing. `TranscriptOnly` means the branch and
    /// sha are gone, so the worktree cannot be rebuilt to resume *into*. And
    /// `had_a_turn` is the same strong question fork, nudge and prune all ask: a
    /// turnless session owns a headers-only transcript, so `resumable: true` on
    /// one promises a `--resume` that finds nothing and exits instantly. The rail
    /// offered that resume, which is the weak "is there a file" answer this bit
    /// replaced everywhere else.
    ///
    /// The single reader of both fields, because three call sites computed it
    /// apart and only one of them would have been fixed.
    pub fn resumable(&self) -> bool {
        self.has_conversation() && !matches!(self.recovery, Some(ArchiveState::TranscriptOnly))
    }

    /// The id the agent itself knows this conversation by: what `--resume` takes
    /// and what its transcript is named after. The daemon's for Claude Code until
    /// `/clear` moves it, Codex's own once a hook has said it, else `None`.
    pub fn conversation_id(&self) -> Option<String> {
        self.agent_session_id
            .clone()
            .or_else(|| (!self.agent.names_its_own_session()).then(|| self.id.to_string()))
    }

    /// Whether there is a conversation the agent can be pointed back at: a turn
    /// happened, and the agent's own id for it is known.
    ///
    /// The second half is only ever in doubt for an agent that names its own
    /// conversation. Codex says the id in its first hook, which comes with the
    /// first prompt, and a session the daemon put `Working` itself before that
    /// hook landed (a typed run, a nudge) has a turn and no id. `codex resume`
    /// with no id is `codex`, so a resume or a fork of it opened a blank
    /// conversation under the old row rather than failing.
    pub fn has_conversation(&self) -> bool {
        self.had_a_turn && (!self.agent.names_its_own_session() || self.agent_session_id.is_some())
    }

    /// Whether a restart left this session owing you something: the rest of a turn
    /// it cut off, or the work a turn ended to wait for. What Continue reaches.
    pub fn owes_a_continue(&self) -> bool {
        self.interrupted || self.shell_lost
    }

    /// Whether this session can go on in another folder at all, for the menu.
    pub fn can_move(&self) -> bool {
        self.agent.resumes_anywhere() || !self.has_conversation()
    }

    /// Refuse to go on with this conversation in `dest` when its agent would work
    /// somewhere else ([`Agent::resumes_anywhere`]).
    ///
    /// **By folder and not by the kind of move**, because a restart is a relocation
    /// to where the session already is. One with nothing said in it is started
    /// afresh at the far end, so it may go anywhere.
    ///
    /// [`Agent::resumes_anywhere`]: crate::agent::Agent::resumes_anywhere
    pub fn may_continue_in(&self, dest: &std::path::Path) -> Result<(), Refusal> {
        if self.can_move() || self.cwd == dest {
            return Ok(());
        }
        Err(Refusal::Busy(format!(
            "{} can only continue in the folder it started in, so {} cannot move",
            self.agent,
            self.label().unwrap_or("this session")
        )))
    }

    /// Refuse a fork the agent has no way to start.
    pub fn may_fork(&self) -> Result<(), Refusal> {
        if self.agent.can_fork() {
            return Ok(());
        }
        Err(Refusal::Busy(format!(
            "{} cannot fork a conversation from outside its pane",
            self.agent
        )))
    }

    pub fn set_state(&mut self, state: State) {
        // The tool a wait was on means nothing once the wait is over, however it
        // ended: a prompt typed instead of an answer would leave it to hold the
        // next prompt to the wrong tool.
        if !matches!(state, State::YourTurn { .. }) {
            self.waits_on_tool = None;
        }
        if !matches!(state, State::YourTurn { reason, .. } if reason.awaits_an_answer()) {
            self.said_wait = None;
        }
        // A turn in flight is a turn that can be lost: closing the app or killing
        // the process takes whatever the agent was part-way through with it. Only
        // a turn that actually ends clears it — `Ready` deliberately does not,
        // since that is the state a resumed session comes back in and the whole
        // point is that it still owes you the rest of the turn.
        match &state {
            State::Working => {
                self.interrupted = true;
                self.left_kinds.clear();
                self.shell_lost = false;
                // `Working` is only ever entered off a prompt (`UserPromptSubmit`,
                // or the nudge that resumes a polling agent), so it is the moment a
                // conversation stops being an empty pane. Latched, never cleared.
                self.had_a_turn = true;
            }
            // `Interrupted` joins `Ready` in *not* clearing it, and for the same
            // reason: both are turns that stopped without finishing, so the
            // conversation still owes you the rest of one. Clearing it here would
            // take the resume nudge away from the sessions that most need it — the
            // ones you cut off yourself.
            //
            // A red build is drawn over a wait and is judged by that wait. A `Stop`
            // while the build is red is `BuildFailing` over a finished turn, and it
            // left the flag set: the next restart then nudged a session whose turn
            // had ended with "continue".
            //
            // **Only a finished turn clears it.** The flag means the session owes
            // you the rest of a turn, and a question or a permission prompt is a
            // turn waiting on you, not one that ended: cleared there, a restart
            // that killed the question left the session out of Continue's targets
            // and out of its held list both.
            State::YourTurn { reason, .. } | State::BuildFailing { covers: reason, .. }
                if *reason == TurnReason::TurnComplete =>
            {
                self.interrupted = false;
            }
            _ => {}
        }
        if self.state != state {
            tracing::debug!(session = %self.id, from = ?self.state, to = ?state, "state");
            self.state = state;
            self.state_since = SystemTime::now();
        }
    }

    /// The agent is up and its prompt box is empty: out of `Starting`, into
    /// `Ready`, or back to where a respawn under the same id stood
    /// ([`Session::comes_back_as`]). Nothing for a session already past it.
    ///
    /// Claude Code says so with `SessionStart`; Codex says nothing until a prompt
    /// is sent, so for Codex it is the pty going quiet (`spawn::watch_ready`).
    pub fn opened(&mut self) {
        if matches!(self.state, State::Starting) {
            let rest = self.comes_back_as.take().unwrap_or(State::YourTurn {
                since: SystemTime::now(),
                reason: TurnReason::Ready,
            });
            self.set_state(rest);
        }
    }

    /// The prompt it was started with, now that the agent can have it. Who sent it is kept
    /// here, on the clock the agent's own copy of it is compared with.
    pub fn first_prompt(&mut self) -> Option<String> {
        let line = self.pending_prompt.take()?;
        crate::sender::keep(&mut self.sent, std::slice::from_ref(&line));
        Some(line.text)
    }

    /// Whether the work this session was given is over: `orch wait-for` returns on it.
    ///
    /// **Not simply "idle".** A fresh spawn sits at its prompt before the daemon types
    /// the line it was started with, and one that was told something is idle until
    /// that lands; a wait that returned there would report a turn that never began.
    /// One asking the person something is not done either: the waiting agent cannot
    /// answer, and handing it back would only have it call again in a loop.
    pub fn at_rest(&self) -> bool {
        match &self.state {
            State::Starting | State::Working => false,
            State::YourTurn { reason, .. } | State::BuildFailing { covers: reason, .. } => {
                self.had_a_turn
                    && self.pending_prompt.is_none()
                    && self.inbox.is_empty()
                    && !reason.awaits_an_answer()
            }
            State::Error { .. } | State::Exited | State::Archived { .. } => true,
        }
    }

    /// Start waiting for you, unless this session already is.
    ///
    /// **The wait clock is the metric, so a second notice about one idle turn must
    /// not restart it.** The rail sorts on how long a session has been waiting and
    /// the waitbar counts it, and Claude Code sends more than one notification for
    /// a single stop — a permission prompt and then the stop itself, say. Re-stamping
    /// `YourTurn` there says the session became free just now, and the row you have
    /// been ignoring longest moves to the bottom.
    ///
    /// **A method because the rule was written twice**, in `hooks.rs`, in two
    /// shapes — `if !matches!(s.state, State::YourTurn { .. })` in `notification`
    /// and an `already_waiting` local in `stop`. Two spellings of one rule is how
    /// the third site gets it wrong, and the state is this type's to own.
    pub fn wait_for(&mut self, reason: TurnReason) {
        if matches!(self.state, State::YourTurn { .. }) {
            return;
        }
        self.set_state(State::YourTurn {
            since: SystemTime::now(),
            reason,
        });
    }

    /// What the agent's own open question asks. `None` once it is answered, and for
    /// a wait that is not a question.
    pub fn asking(&self) -> Option<&Asking> {
        match self.state {
            State::YourTurn {
                reason: TurnReason::AskedAQuestion,
                ..
            } => self.waits_on_tool.as_ref()?.asking.as_ref(),
            _ => None,
        }
    }

    /// What the agent wants from you, in its own words: `approve Bash: touch x`.
    pub fn wants(&self) -> Option<&str> {
        self.said_wait.as_ref()?.as_deref()
    }

    /// Take over what the agent reports about itself ([`crate::osc::Status`]).
    ///
    /// **It starts and ends waits, and ends a turn you cut short. The rest is the
    /// hooks'.** `Stop` does more than move the state, and a report that a turn began or
    /// ended would race the hook that says the same.
    pub fn agent_says(&mut self, status: &Status) -> Heard {
        let waits =
            matches!(self.state, State::YourTurn { reason, .. } if reason.awaits_an_answer());
        match status {
            Status::Blocked { on, words } => {
                let reason = match on {
                    BlockedOn::Permission => TurnReason::NeedsPermission,
                    BlockedOn::Question => TurnReason::AskedAQuestion,
                    BlockedOn::Auth => TurnReason::NeedsSignIn,
                };
                let since = match self.state {
                    // Already waiting, so the clock runs on ([`Session::wait_for`]).
                    State::YourTurn { since, .. } if waits => since,
                    State::Starting | State::Working | State::YourTurn { .. } => SystemTime::now(),
                    // A red build is drawn over the wait it covers, and the rest has no
                    // process to ask anything.
                    _ => return Heard::Nothing,
                };
                let said = Some(words.clone());
                let state = State::YourTurn { since, reason };
                if self.state == state && self.said_wait == said {
                    return Heard::Nothing;
                }
                self.set_state(state);
                self.said_wait = said;
                Heard::Moved
            }
            // At its first prompt: what it asked was on the way there.
            Status::Idle { .. } if waits && (!self.had_a_turn || self.comes_back_as.is_some()) => {
                self.set_state(State::Starting);
                self.opened();
                Heard::Moved
            }
            Status::Idle { cut_short } if waits || *cut_short => Heard::CutShort,
            Status::Working | Status::Done | Status::Error if waits => {
                self.set_state(State::Working);
                Heard::Moved
            }
            _ => Heard::Nothing,
        }
    }

    /// Take over what the terminal title says: the agent waits on you, or no longer
    /// does. Answers whether that moved the state.
    ///
    /// The end of a wait only ends a wait. An escape has made it `Interrupted` by
    /// then, and a turn that ended is over.
    pub fn title_says_waiting(&mut self, waiting: bool) -> bool {
        let waits =
            matches!(self.state, State::YourTurn { reason, .. } if reason.awaits_an_answer());
        if waiting == waits {
            return false;
        }
        if !waiting {
            self.set_state(State::Working);
            return true;
        }
        let asking = self.last_tool.as_deref() == Some(QUESTION_TOOL);
        self.wait_for(if asking {
            TurnReason::AskedAQuestion
        } else {
            TurnReason::NeedsPermission
        });
        true
    }
}

/// What [`Session::agent_says`] made of a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    Nothing,
    Moved,
    /// You stopped the turn, which is `spawn::note_interrupt`'s to settle.
    CutShort,
}

/// Claude Code's multiple-choice tool, which asks through the permission system. An
/// `agy` question arrives under the same name ([`crate::agy::translate`]).
pub const QUESTION_TOOL: &str = "AskUserQuestion";

/// A refusal the daemon knows the *kind* of.
///
/// **Everything used to be `400`,** including a git command that blew up — so a
/// session that is not there, a branch somebody else is working on and a genuine
/// daemon failure all said "your request was wrong", which for the last of those is
/// simply false. The sentence was the only signal, and matching on English is what
/// a status code exists to stop.
///
/// Two kinds, because two are what the daemon can tell apart without re-judging
/// every one of its forty-odd refusals: **`Missing`** is nothing here by that name,
/// and **`Busy`** is here, but held. Everything else stays `400`, which is what
/// most refusals honestly are — a request the daemon will never accept as written.
///
/// **Here rather than in `api`, because the kind is the daemon's and the status is
/// the HTTP layer's.** It started in `api` and the module gate refused it within
/// the hour: `state::no_such_session` builds one, so `state` imported `api`, which
/// imports everything — a ten-module cycle out of one `use`.
///
/// Carried as an `anyhow::Error` so `?` keeps working at every call site: the kind
/// is recovered by `api::ApiError::into_response` downcasting, which sees through a
/// `.context()` chain.
#[derive(Debug)]
pub enum Refusal {
    Missing(String),
    Busy(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Missing(what) | Refusal::Busy(what) => f.write_str(what),
        }
    }
}

impl std::error::Error for Refusal {}

/// A refusal the person can settle with a choice, carrying what the page needs
/// to offer it: the run gate that stopped it, as JSON beside the sentence.
///
/// **A refusal you can only read is a dead end when the fix is one click.** A
/// review of a PR whose tree had uncommitted files said "commit or stash first"
/// and nothing else, and the page has the two ways out as buttons
/// (`dirty: "bank" | "commit"` on the run routes). Here rather than in `triage`
/// for the reason [`Refusal`] is: `api` reads it, and `api` must not import the
/// modules that raise it.
#[derive(Debug)]
pub struct Settleable {
    pub message: String,
    pub gate: serde_json::Value,
}

impl std::fmt::Display for Settleable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Settleable {}

// ---------------------------------------------------------------------------
// Interaction
// ---------------------------------------------------------------------------

/// A question a running session is blocked on.
///
/// Hooks are one-way and the only daemon-to-agent path is a pty write, so this
/// is the first thing that travels *back*: the agent posts a question, blocks on
/// a long poll, and the answer you give in the ask box is what its tool call
/// returns. Deliberately structured rather than free text, so the ask box renders
/// buttons instead of asking you to type into a terminal you cannot see.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct Interaction {
    pub id: Uuid,
    /// What the agent is working on, so the card can say which thread this is
    /// about without the agent having to repeat it in the question.
    #[serde(default)]
    pub thread_id: Option<String>,
    pub question: String,
    /// Optional context: a diff, a file, the reviewer's words. Rendered as-is.
    #[serde(default)]
    pub detail: Option<String>,
    /// What you may answer. Never empty: an open question with no options is a
    /// prompt for prose the overlay has no box for.
    pub options: Vec<InteractionOption>,
    #[cfg_attr(
        any(test, feature = "test-util"),
        ts(type = "{ secs_since_epoch: number, nanos_since_epoch: number }")
    )]
    pub asked_at: SystemTime,
    /// Set when you answer, which is what releases the agent's poll.
    #[serde(default)]
    pub answer: Option<String>,
    /// The words you typed, when the option you picked asked for some.
    #[serde(default)]
    pub answer_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct InteractionOption {
    /// What comes back to the agent. Its own vocabulary, not the label, so the
    /// prompt can branch on a stable word while the card stays readable.
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub sub: String,
    /// This option wants words with it: the escape hatch, for when none of the
    /// others fit. The *value* still comes from the agent's own vocabulary, so it
    /// branches on a word it wrote; your text rides along as the reason.
    #[serde(default)]
    pub free: bool,
}

// ---------------------------------------------------------------------------
// Process
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "health", rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum Health {
    Starting,
    Ok,
    Failing { summary: String },
    Dead,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum ProcKind {
    /// Declared per workspace in config. Health is parsed from output.
    Managed { command: Vec<String> },
    /// A plain `$SHELL` opened on demand in any workspace. No health parsing,
    /// no restart policy, no rail entry — this is what makes the drawer
    /// agnostic (§2).
    Shell { exit_code: Option<i32> },
}

/// Any non-Claude pty owned by a workspace. Same hosting as a session pty —
/// ring buffer, reattach — but no hook lifecycle and no rail entry.
pub struct Process {
    pub id: String,
    pub name: String,
    pub kind: ProcKind,
    pub health: Health,
    /// Always the owning workspace's path — the same directory as the Claude
    /// session above it.
    pub cwd: PathBuf,
    pub pty: Option<Arc<PtyHandle>>,
}

impl Process {
    pub fn is_managed(&self) -> bool {
        matches!(self.kind, ProcKind::Managed { .. })
    }
}

// ---------------------------------------------------------------------------
// What an update looks like
// ---------------------------------------------------------------------------
//
// Three shapes the snapshot carries and `update` fills in. Here rather than in
// `update` because `state::Inner` holds all three, and a feature module that owns
// the shape its own caller stores is how `state` and `update` became one module
// with a line through it. `git::Bank` and `diff::DiffFile` moved for the same
// reason.

/// A newer agent build than the one installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct AgentUpdate {
    /// The mise tool name to upgrade — `claude-code` or `claude`, whichever this
    /// checkout pins. Carried rather than assumed so the button upgrades the tool
    /// that actually provides the binary.
    pub tool: String,
    pub current: String,
    pub latest: String,
    /// Which agent that tool is, so the bar names it.
    pub agent: crate::agent::Agent,
}

/// An upgrade the daemon is running, or the failure it left behind.
///
/// The run used to be a process in main's drawer, which was the wrong home twice:
/// the drawer is *this workspace's* processes, and upgrading the agent belongs to
/// no workspace — so from any worktree the run was invisible, and main's drawer
/// grew a tab that was not a process of main's at all. It reports through the same
/// bar that offered the button instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct UpgradeRun {
    /// The version being installed. Carried so the bar can say it even after the
    /// check that found it has been refreshed away.
    pub to: String,
    pub running: bool,
    /// The tail of the output, for a run that failed. Empty while it runs, and
    /// empty on success — which, with `running` false, is how the bar tells the two
    /// finished states apart.
    ///
    /// Success used to clear the run outright, on the reasoning that the nudge
    /// going away *is* the report. It is not: the sessions you have open go on
    /// printing Claude Code's own upgrade notice, because they really are still the
    /// old build, so a bar that vanishes silently against a terminal that still
    /// says "update available" reads as a button that did nothing. It is reported,
    /// and dismissed like any other.
    pub tail: String,
    /// The agent being upgraded, carried for the same reason as `to`; `None` for
    /// the app's own upgrade.
    pub agent: Option<crate::agent::Agent>,
    /// The installed app a restart must start, when that is not this build.
    ///
    /// Set only after a build in a checkout upgraded the app its checkout pins:
    /// restarting that build would bring the dev build back, not the release it
    /// just installed. `None` everywhere else, which is the ordinary restart.
    pub restart_into: Option<String>,
}

/// A release newer than what is running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub url: String,
    /// The mise tool that installed this binary, when one did.
    ///
    /// Still here because it is what `mise upgrade` is given, and because it is the
    /// one install kind that cannot be read off a path — `update::app_providing_tool`
    /// asks mise itself. What the *bar* branches on is [`Offer`], which this is only
    /// one input to.
    pub tool: Option<String>,
    /// What the bar may offer, and it is the whole of what the page decides from.
    ///
    /// The page used to derive this from `tool` being `None`, and got it wrong for
    /// everything that is not mise: it told a `.deb`, a cask, an AppImage and a
    /// checkout alike to "Run mise up". The daemon knows which install it is, so
    /// the daemon says what can be done about it.
    pub offer: Offer,
}

/// What the update bar may offer for this install.
///
/// Three arms because there are three honest answers, not because there are three
/// install kinds: something the app can run for you, something only you can run,
/// and nothing beyond the release link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum Offer {
    /// A button, and `command` is what pressing it runs — named so the tooltip
    /// does not have to rebuild the string the daemon already built.
    Button { command: String },
    /// No button: this needs a terminal, so the bar names the command instead of
    /// pretending it can run it.
    Advice { command: String },
    /// Neither. The release link is the whole offer, which is what a downloaded
    /// file or a checkout has always had.
    LinkOnly,
}

// ---------------------------------------------------------------------------
// A PR the daemon is fixing
// ---------------------------------------------------------------------------
//
// The record, here rather than in `fix_pr`, because `state::Inner` holds the store
// and `state` may not import the module that fills it. `fix_pr` keeps the guards,
// the verdict and the run.

/// Per-PR automation state (§8): a `fix-pr` run that is going.
///
/// Retry lives in the prompt, not here: `fix-pr` amends and rebases, so the head
/// SHA changes on every internal attempt and SHA-based provenance is impossible
/// *and* unnecessary. The daemon's job is only to avoid starting a second run.
///
/// **There was a second state, `Exhausted`, and nothing read it.** A run that
/// ended red was recorded as having given up, with a head the poller kept
/// reconciling — but `fix_pr::evaluate` refuses only `Running`, the review gate
/// ignored it on purpose, and the rail had stopped drawing it because a restart
/// made it lie: boot demoted every live `Running` to `Exhausted` while
/// auto-resume brought the same runs back, so three working runs read as given
/// up, and their exits then settled nothing. A state with no reader is one only a
/// test keeps honest, so it went. An old `automation.json` still loads: the store
/// drops a record it cannot read (`store::load_automation`).
///
/// An enum of one, so the wire shape (`{"state":"running",…}`) the page and old
/// files carry stays what it was.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub enum PrAutomation {
    Running {
        session: SessionId,
        #[cfg_attr(
            any(test, feature = "test-util"),
            ts(type = "{ secs_since_epoch: number, nanos_since_epoch: number }")
        )]
        started: SystemTime,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AutomationStore {
    #[serde(default)]
    pub by_pr: HashMap<u64, PrAutomation>,
}

impl AutomationStore {
    pub fn get(&self, pr: u64) -> Option<&PrAutomation> {
        self.by_pr.get(&pr)
    }

    /// A resumed fix run takes its record back: `Ok(true)` written, `Ok(false)`
    /// already its own, `Err` with the session of another run holding the PR.
    ///
    /// **A resume is the same run**, so it is held to the same one-run-per-PR rule
    /// and settles on its own exit like the first spawn. Without this a resumed
    /// run had no record: `evaluate` would start a second run on the same branch
    /// beside it, the review gate could not see it, and `settle` ignored its exit.
    pub fn take_back(&mut self, pr: u64, session: SessionId) -> Result<bool, SessionId> {
        match self.by_pr.get(&pr) {
            Some(PrAutomation::Running { session: s, .. }) if *s == session => Ok(false),
            Some(PrAutomation::Running { session: s, .. }) => Err(*s),
            None => {
                self.by_pr.insert(
                    pr,
                    PrAutomation::Running {
                        session,
                        started: SystemTime::now(),
                    },
                );
                Ok(true)
            }
        }
    }

    /// Forget `session`'s run on `pr`, and only that run. Whether anything changed.
    ///
    /// The record is keyed on the PR and a second run replaces it, so dropping
    /// whatever is there when the *first* run exits would unguard the live one.
    pub fn let_go(&mut self, pr: u64, session: SessionId) -> bool {
        let ours = matches!(
            self.by_pr.get(&pr),
            Some(PrAutomation::Running { session: s, .. }) if *s == session
        );
        if ours {
            self.by_pr.remove(&pr);
        }
        ours
    }

    /// Keep only the runs whose session `keep` names. Whether anything changed.
    ///
    /// For boot, where every recorded run's process died with the last daemon:
    /// the ones auto-resume will bring back keep their record — so a press in the
    /// seconds before their turn in the stagger is still refused — and the rest
    /// are not running and must not block the PR.
    pub fn keep_runs(&mut self, keep: impl Fn(&SessionId) -> bool) -> bool {
        let before = self.by_pr.len();
        self.by_pr
            .retain(|_, a| matches!(a, PrAutomation::Running { session, .. } if keep(session)));
        self.by_pr.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn your_turn(reason: TurnReason) -> State {
        State::YourTurn {
            since: SystemTime::now(),
            reason,
        }
    }

    /// A background `Bash` call is a task named by its program; a call that ran to
    /// the end is none.
    #[test]
    fn a_background_command_is_a_task_named_by_its_program() {
        let input = serde_json::json!({
            "command": "cd /x && FOO=1 /usr/bin/mise run release > log 2>&1",
            "description": "Run the release",
            "run_in_background": true,
        });
        let answer = serde_json::json!({ "backgroundTaskId": "b2yq0fk64", "stdout": "" });
        let task = background_started(Some(&input), Some(&answer)).expect("a task");
        assert_eq!(task.id, "b2yq0fk64");
        assert_eq!(task.program, "mise");
        assert_eq!(task.description, "Run the release");
        let done = serde_json::json!({ "stdout": "ok" });
        assert!(background_started(Some(&input), Some(&done)).is_none());

        assert_eq!(program_of("cargo test; npm run dev"), "npm");
        assert_eq!(program_of("$(weird) | x"), "bash");
        assert_eq!(program_of(""), "bash");
    }

    /// Both agents' spellings name the pass, and nothing else does.
    #[test]
    fn a_prompt_names_the_pass_it_types() {
        let named = |p: &str| Pass::prompted(p).map(|p| (p.command, p.pr));
        assert_eq!(
            named("/orchd:fix-pr 4"),
            Some((Pass::FIX_PR.into(), Some(4)))
        );
        assert_eq!(
            named("orchd:handle-review"),
            Some((Pass::HANDLE_REVIEW.into(), None))
        );
        assert_eq!(
            named("orchd:handle-review #12"),
            Some((Pass::HANDLE_REVIEW.into(), Some(12)))
        );
        assert_eq!(
            named("/orchd:review 4"),
            Some((Pass::REVIEW.into(), Some(4)))
        );
        for not in [
            "fix-pr 4",
            "/orchd:fix-pr-later",
            "/orchd:reviewer 4",
            "please /orchd:fix-pr",
            "",
        ] {
            assert_eq!(Pass::prompted(not), None, "{not:?}");
        }
    }

    /// The rail called four resumed sessions "paused mid-work" when one of them
    /// had finished before the restart. `Ready` cannot tell them apart; this can.
    #[test]
    fn only_a_turn_that_was_cut_off_survives_as_interrupted() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            std::path::Path::new("/tmp").to_path_buf(),
            None,
        );
        assert!(
            !s.interrupted,
            "a session that has done nothing owes no turn"
        );

        s.set_state(State::Working);
        assert!(s.interrupted);

        // Killed mid-turn: `Exited` must not clear it, or the record loses the
        // one fact the restart needs.
        s.set_state(State::Exited);
        assert!(s.interrupted);

        // A resumed one stays interrupted at its prompt, which is what makes it
        // the session "continue" is true of.
        s.set_state(your_turn(TurnReason::Ready));
        assert!(s.interrupted);

        // A question or a permission prompt is a turn waiting on you, not one
        // that ended: a restart that kills it still owes you the rest.
        s.set_state(State::Working);
        s.set_state(your_turn(TurnReason::AskedAQuestion));
        assert!(s.interrupted, "a question does not end the turn");
        s.set_state(your_turn(TurnReason::NeedsPermission));
        assert!(s.interrupted, "nor does a permission prompt");

        // A turn that ends is not an interrupted one.
        s.set_state(your_turn(TurnReason::TurnComplete));
        assert!(!s.interrupted);
    }

    /// A second notice about one idle turn must not restart the wait clock.
    ///
    /// **That clock is the metric.** The rail sorts on how long a session has been
    /// waiting and the waitbar counts it, and Claude Code sends more than one
    /// notification for a single stop — a permission prompt, then the stop. Restamp
    /// it and the row you have been ignoring longest moves to the bottom. The rule
    /// was written twice in `hooks.rs`, in two shapes, and tested in neither.
    #[test]
    fn a_second_notice_does_not_restart_the_wait_clock() {
        let mut s = Session::new(
            Uuid::new_v4(),
            "wt".into(),
            std::path::PathBuf::from("/tmp"),
            None,
        );
        s.set_state(State::Working);
        s.wait_for(TurnReason::AskedAQuestion);
        let State::YourTurn { since: first, .. } = s.state else {
            panic!("the first notice did not start a wait: {:?}", s.state);
        };
        let began = s.state_since;

        s.wait_for(TurnReason::TurnComplete);
        let State::YourTurn { since, reason } = s.state else {
            panic!("the second notice ended the wait: {:?}", s.state);
        };
        assert_eq!(since, first, "the clock restarted");
        assert_eq!(s.state_since, began, "so did the one the rail sorts on");
        assert_eq!(
            reason,
            TurnReason::AskedAQuestion,
            "the first notice is what the session is waiting for"
        );

        /* And a turn that really starts again waits afresh: the rule is about a
        second notice, not about ever leaving the state.

        **Asserted on the reason, not on the clock.** The obvious assertion is that
        the new `since` differs from the old one, and it fails on macOS: two
        `SystemTime::now()` calls this close together return the *same* value there,
        where a Linux clock ticks between them. The test went out green and CI's
        macos-14 runner caught it, which is what that runner is for. The reason
        changing is the same fact and depends on no clock — a skipped `wait_for`
        leaves the old reason standing, as the assertions above require. */
        s.set_state(State::Working);
        s.wait_for(TurnReason::TurnComplete);
        let State::YourTurn { reason, .. } = s.state else {
            panic!("a finished turn did not wait: {:?}", s.state);
        };
        assert_eq!(
            reason,
            TurnReason::TurnComplete,
            "a new turn's notice was skipped as though the old wait were still on"
        );
    }

    #[test]
    fn a_freshly_opened_session_is_not_busy() {
        // The bug this exists for: it read as Working, so rebasing in that
        // workspace was refused as "a session is working here".
        assert!(!your_turn(TurnReason::Ready).is_busy());
    }

    #[test]
    fn only_a_running_agent_counts_as_busy() {
        assert!(State::Working.is_busy());
        assert!(State::Starting.is_busy());
        assert!(!your_turn(TurnReason::TurnComplete).is_busy());
        // Stopped on a red build is idle too: it reached Stop and wants you.
        assert!(!State::BuildFailing {
            summary: "x".into(),
            covers: TurnReason::TurnComplete,
        }
        .is_busy());
        assert!(!State::Exited.is_busy());
    }

    #[test]
    fn ready_is_idle_without_demanding_attention() {
        assert!(!your_turn(TurnReason::Ready).wants_attention());
        assert!(your_turn(TurnReason::TurnComplete).wants_attention());
        assert!(your_turn(TurnReason::AskedAQuestion).wants_attention());
        assert!(State::BuildFailing {
            summary: "x".into(),
            covers: TurnReason::TurnComplete,
        }
        .wants_attention());
        assert!(!State::Working.wants_attention());
    }

    /// A red build is drawn over a wait, and the wait is still there underneath:
    /// a restart under a question is not safe because the build is red.
    #[test]
    fn a_session_is_at_rest_only_once_its_own_work_is_over() {
        let mut s = Session::new(Uuid::new_v4(), MAIN.to_string(), "/x".into(), None);
        assert!(!s.at_rest(), "starting");
        s.pending_prompt = Some("do it".into());
        s.opened();
        assert!(!s.at_rest(), "its prompt is still to be typed");
        s.pending_prompt = None;
        assert!(!s.at_rest(), "typed, and the agent has not said so yet");
        s.set_state(State::Working);
        assert!(!s.at_rest(), "mid-turn");
        let turn = |reason| State::YourTurn {
            since: SystemTime::now(),
            reason,
        };
        s.set_state(turn(TurnReason::AskedAQuestion));
        assert!(!s.at_rest(), "it waits on the person and then goes on");
        s.set_state(turn(TurnReason::TurnComplete));
        assert!(s.at_rest());
        s.inbox.push("orchd: a message".into());
        assert!(!s.at_rest(), "a message is its next turn");
        s.set_state(State::Exited);
        assert!(s.at_rest(), "nothing goes on in a session that ended");
    }

    #[test]
    fn a_red_build_over_a_question_is_still_a_question() {
        let red = |covers| State::BuildFailing {
            summary: "x".into(),
            covers,
        };
        assert!(red(TurnReason::TurnComplete).safe_to_restart());
        assert!(!red(TurnReason::AskedAQuestion).safe_to_restart());
        assert!(!red(TurnReason::NeedsPermission).safe_to_restart());
    }

    /// "Copy id" copies what the agent would answer to: the daemon's id for
    /// Claude Code until `/clear` moves it, and Codex's own or nothing.
    #[test]
    fn the_conversation_id_is_the_one_the_agent_knows() {
        let id = uuid::Uuid::new_v4();
        let mut s = Session::new(id, "main".into(), std::path::PathBuf::from("/tmp"), None);
        assert_eq!(s.conversation_id(), Some(id.to_string()));
        s.agent_session_id = Some("after-clear".into());
        assert_eq!(s.conversation_id().as_deref(), Some("after-clear"));

        s.agent = crate::agent::Agent::Codex;
        s.agent_session_id = None;
        assert_eq!(s.conversation_id(), None, "codex has never heard of ours");
        s.agent_session_id = Some("019a".into());
        assert_eq!(s.conversation_id().as_deref(), Some("019a"));
    }

    /// A turn that ends while the build is red has still ended.
    #[test]
    fn a_stop_on_a_red_build_is_the_end_of_the_turn() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "main".into(),
            std::path::PathBuf::from("/tmp"),
            None,
        );
        s.set_state(State::Working);
        assert!(s.interrupted);
        s.set_state(crate::health::at_rest(
            Some("red"),
            TurnReason::TurnComplete,
        ));
        assert!(!s.interrupted, "the turn finished, red or not");

        // Red over a turn you cut short is still a turn owed.
        s.set_state(State::Working);
        s.set_state(State::YourTurn {
            since: SystemTime::now(),
            reason: TurnReason::Interrupted,
        });
        s.set_state(crate::health::at_rest(Some("red"), TurnReason::Interrupted));
        assert!(s.interrupted);
    }

    /// The shape is Claude Code's, so a field it drops or adds costs that field and
    /// not the question, and an input with no question in it is no question.
    #[test]
    fn a_question_is_read_as_far_as_it_can_be() {
        let read = |v: serde_json::Value| Asking::read(Some(&v));
        let full = read(serde_json::json!({ "questions": [
            { "question": "Which?", "header": "Pick", "multiSelect": true, "new": 1,
              "options": [{ "label": "A", "description": "a", "preview": "x" }] },
            { "question": "And?" },
            { "header": "no words" },
            "not an object",
        ]}))
        .unwrap();
        assert_eq!(full.questions.len(), 2);
        assert!(full.questions[0].multi_select);
        assert_eq!(full.questions[0].options[0].label, "A");
        assert!(full.questions[1].options.is_empty());

        assert_eq!(read(serde_json::json!({})), None);
        assert_eq!(read(serde_json::json!({ "questions": "later" })), None);
        assert_eq!(Asking::read(None), None);
    }

    /// An interrupted turn is a turn still owed, so the flag the resume nudge reads
    /// has to survive it.
    ///
    /// The trap this guards: `set_state` clears `interrupted` on *every* `YourTurn`
    /// but `Ready`, so giving the interrupt any other reason would have ended the
    /// turn correctly in the rail and quietly dropped the session out of the one
    /// button that offers to finish it.
    #[test]
    fn an_interrupted_turn_is_still_owed() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            std::path::Path::new("/tmp").to_path_buf(),
            None,
        );
        s.set_state(State::Working);
        assert!(s.interrupted);

        s.set_state(your_turn(TurnReason::Interrupted));
        assert!(s.interrupted, "you cut it off; it still owes you the rest");
        // And it is idle, so nothing that refuses to run under a working agent is
        // held back by a turn nobody is taking.
        assert!(!s.state.is_busy());
        assert!(s.state.wants_attention(), "stopped, and it is your move");

        // A turn that really finished clears it, which is the contrast that makes
        // the reason worth having.
        s.set_state(State::Working);
        s.set_state(your_turn(TurnReason::TurnComplete));
        assert!(!s.interrupted);
    }

    /// A yes about one folder is a yes about that folder, and the sibling next to
    /// it is a different question.
    ///
    /// Pinned because the field was a `bool`: the first grant let the session reach
    /// every checkout for the rest of the conversation, and the question that named
    /// a folder had answered about all of them.
    #[test]
    fn a_grant_covers_one_folder_and_what_is_under_it() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            std::path::Path::new("/repo/.worktrees/invoice").to_path_buf(),
            None,
        );
        assert!(
            !s.outside_granted(std::path::Path::new("/repo")),
            "nothing is granted yet"
        );

        s.outside_grants.push(PathBuf::from("/repo"));
        assert!(s.outside_granted(std::path::Path::new("/repo")));
        // Under it, which is where an agent refused at a checkout aims next.
        assert!(s.outside_granted(std::path::Path::new("/repo/apps/web")));
        // A sibling is not under it, and neither is a name that merely starts the
        // same way — `starts_with` compares components, not characters.
        assert!(!s.outside_granted(std::path::Path::new("/other")));
        assert!(!s.outside_granted(std::path::Path::new("/repo-two")));
    }

    #[test]
    fn a_finished_turn_outranks_one_you_never_typed_into() {
        assert!(your_turn(TurnReason::TurnComplete).rank() < your_turn(TurnReason::Ready).rank());
        assert!(
            State::BuildFailing {
                summary: "x".into(),
                covers: TurnReason::TurnComplete,
            }
            .rank()
                < your_turn(TurnReason::TurnComplete).rank()
        );
    }

    // -----------------------------------------------------------------------
    // A PR the daemon is fixing
    // -----------------------------------------------------------------------

    /// A resumed run takes its record back, and a second run on the same PR is
    /// what it refuses — the one-run-per-PR rule, held across a restart.
    #[test]
    fn a_resumed_run_takes_its_record_back_unless_another_holds_the_pr() {
        let (mine, other) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let mut store = AutomationStore::default();
        assert_eq!(store.take_back(7, mine), Ok(true), "written");
        assert_eq!(store.take_back(7, mine), Ok(false), "already its own");
        assert_eq!(store.take_back(7, other), Err(mine), "another run holds #7");

        // Only the run that holds it lets go of it.
        assert!(!store.let_go(7, other));
        assert!(store.get(7).is_some());
        assert!(store.let_go(7, mine));
        assert!(store.get(7).is_none());
    }

    /// Boot keeps the runs auto-resume will bring back and drops the rest, which
    /// died with the last daemon and must not refuse the next press.
    #[test]
    fn boot_keeps_only_the_runs_coming_back() {
        let (back, gone) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let mut store = AutomationStore::default();
        let _ = store.take_back(1, back);
        let _ = store.take_back(2, gone);
        assert!(store.keep_runs(|s| *s == back));
        assert!(store.get(1).is_some());
        assert!(store.get(2).is_none());
        assert!(!store.keep_runs(|s| *s == back), "nothing left to drop");
    }

    /// A report starts and ends a wait and ends a turn cut short, and no more.
    #[test]
    fn a_report_moves_only_what_no_hook_says() {
        let mut s = Session::new(Uuid::new_v4(), "main".into(), PathBuf::from("/x"), None);
        let on = |on, words: &str| Status::Blocked {
            on,
            words: Some(words.to_string()),
        };
        let reason = |s: &Session| match s.state {
            State::YourTurn { reason, .. } => Some(reason),
            _ => None,
        };
        // Before its first prompt: signed in, and then ready rather than interrupted.
        let sign_in = on(BlockedOn::Auth, "Sign in required");
        assert_eq!(s.agent_says(&sign_in), Heard::Moved);
        assert_eq!(reason(&s), Some(TurnReason::NeedsSignIn));
        assert_eq!(s.agent_says(&sign_in), Heard::Nothing, "said twice");
        let idle = |cut_short| Status::Idle { cut_short };
        assert_eq!(s.agent_says(&idle(true)), Heard::Moved);
        assert_eq!(reason(&s), Some(TurnReason::Ready));

        // A turn's start and end are the hooks'.
        assert_eq!(s.agent_says(&Status::Working), Heard::Nothing);
        s.set_state(State::Working);
        assert_eq!(s.agent_says(&Status::Done), Heard::Nothing);
        assert_eq!(s.agent_says(&idle(false)), Heard::Nothing);
        assert_eq!(s.agent_says(&idle(true)), Heard::CutShort);

        // A second prompt behind the first is new words on one wait.
        s.agent_says(&on(BlockedOn::Permission, "approve Bash: a"));
        let State::YourTurn { since, .. } = s.state else {
            panic!("not waiting")
        };
        assert_eq!(s.agent_says(&on(BlockedOn::Question, "b")), Heard::Moved);
        assert_eq!(s.wants(), Some("b"));
        assert!(matches!(s.state, State::YourTurn { since: t, .. } if t == since));
        assert_eq!(s.agent_says(&Status::Working), Heard::Moved);
        assert_eq!((&s.state, s.wants()), (&State::Working, None));

        s.set_state(State::Exited);
        assert_eq!(s.agent_says(&sign_in), Heard::Nothing);
    }
}
