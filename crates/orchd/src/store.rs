use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::config::Config;
use crate::model::*;
use crate::pty::pid_alive;

/// The `kind` field as the state file spells it, which is not what a session
/// carries any more.
///
/// Records on disk hold `{"kind":"interactive"}` or
/// `{"kind":"automation","pr":N,"command":…}`, and older ones spell that last key
/// `skill`. A session has no kind now — only an optional [`Pass`] — so this is the
/// one place the translation happens, in both directions.
///
/// **Not a migration, and nothing here expires.** It is how the file is read,
/// permanently, the way `alias = "skill"` already was: a daemon that cannot read
/// its own state file loses every archived session, and there is no message that
/// would make that acceptable. New records are written in the same shape, so a
/// downgrade keeps working too.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OnDiskKind {
    #[default]
    Interactive,
    Automation {
        pr: u64,
        #[serde(alias = "skill")]
        command: String,
    },
}

impl OnDiskKind {
    fn of(pass: Option<&Pass>) -> Self {
        match pass {
            Some(p) => OnDiskKind::Automation {
                pr: p.pr,
                command: p.command.clone(),
            },
            None => OnDiskKind::Interactive,
        }
    }

    /// The pass, or `None` for a command this build no longer runs.
    ///
    /// **A retired pass loads as an ordinary conversation.** The overlay's
    /// `review` and `story`, and the older `triage`, `resolve-run` and `green`,
    /// left a record behind on any install that had one when it upgraded. Kept
    /// as a pass, such a row is one nothing settles, and it blocks `handle` and
    /// `fix` on its PR as "a review run is working". The conversation itself is
    /// still worth keeping, so the row stays and only the pass goes.
    pub fn pass(self) -> Option<Pass> {
        match self {
            OnDiskKind::Interactive => None,
            OnDiskKind::Automation { .. } if self.is_retired() => None,
            OnDiskKind::Automation { pr, command } => Some(Pass { pr, command }),
        }
    }

    /// Whether this record's pass is one this build no longer runs. Asked by
    /// auto-resume, which must not bring one back: its skill is gone from the
    /// plugin dir and every route it called is gone from the daemon, so a resumed
    /// conversation would carry on calling them and be refused each time.
    pub fn is_retired(&self) -> bool {
        match self {
            OnDiskKind::Interactive => false,
            OnDiskKind::Automation { command, .. } => {
                ![Pass::FIX_PR, Pass::HANDLE_REVIEW, Pass::REVIEW].contains(&command.as_str())
            }
        }
    }
}

/// The durable half of a session.
///
/// Ring buffers are in-memory and are not persisted — session *records* are
/// (§2). On restart every previously live session becomes `Archived` and the
/// rail offers resume; their worktrees still exist, so those resume without a
/// rebuild step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: SessionId,
    pub workspace: WorkspaceId,
    pub cwd: PathBuf,
    #[serde(default)]
    pub kind: OnDiskKind,
    pub title: Option<String>,
    /// The name you gave this session. Persisted, or a rename would last exactly
    /// as long as the daemon.
    #[serde(default)]
    pub name: Option<String>,
    pub transcript_path: Option<PathBuf>,
    pub archived_transcript: Option<PathBuf>,
    #[serde(default)]
    pub transcript_archived: bool,
    pub recovery: Option<ArchiveState>,
    pub created_at: SystemTime,
    /// Recorded next to the session so a crashed daemon's orphans can be found
    /// in the process table on the next start (§8b).
    ///
    /// **Only while the process is the session's.** The exit watcher clears it and
    /// a restore never carries it back, because the next start *kills* what this
    /// names: a number left on a record outlives its process, the kernel hands it
    /// to something else, and that something — another checkout's agent, an
    /// editor — took a `SIGTERM` from a daemon that had never heard of it.
    pub pid: Option<u32>,
    /// Whether this was live when the record was last written. The daemon owns
    /// the pty, so a crash kills the process — this is the only way to know
    /// afterwards which sessions were actually going.
    #[serde(default)]
    pub was_live: bool,
    /// See `Session::asleep`.
    #[serde(default)]
    pub asleep: bool,
    /// See `Session::killed`.
    #[serde(default)]
    pub killed: Option<crate::model::Killed>,
    /// Survives a restart, or every fork in the archive loses the one thing that
    /// explains why two rows share a title.
    #[serde(default)]
    pub forked_from: Option<SessionId>,
    /// The PR this conversation was about. See `Session::pr`.
    #[serde(default)]
    pub pr: Option<u64>,
    /// See `Session::branches` and `Session::prs`.
    #[serde(default)]
    pub branches: Vec<String>,
    #[serde(default)]
    pub prs: Vec<crate::model::SessionPr>,
    /// See `Session::prs_unlinked`.
    #[serde(default)]
    pub prs_unlinked: Vec<u64>,
    /// Whether the last turn was cut off rather than finished.
    ///
    /// The one thing a resumed session cannot work out for itself: it comes back
    /// at an empty prompt either way. Recorded so the restart can tell a
    /// conversation that was interrupted from one that was done.
    #[serde(default)]
    pub interrupted: bool,
    /// See `Session::left_kinds`.
    #[serde(default)]
    pub left_kinds: Vec<String>,
    /// See `Session::shell_lost`. True too for a live session with a background
    /// shell out, since the restart that reads this record is what kills it.
    #[serde(default)]
    pub shell_lost: bool,
    /// Whether a turn ever started — see [`Session::had_a_turn`]. Persisted so a
    /// restart keeps the difference between an empty pane and a real conversation
    /// without re-reading every transcript. A record written before this field
    /// existed defaults to `false` and is repaired once in [`prune_ghosts`], where
    /// the file is already being read.
    #[serde(default)]
    pub had_a_turn: bool,
    /// The branch this conversation is about. See [`crate::model::Session::branch`].
    ///
    /// Persisted because the pairing it exists to protect is exactly what a restart
    /// used to lose: auto-resume brings a session back in its recorded *directory*,
    /// and without the branch beside it nothing can tell that the directory now
    /// holds somebody else's work.
    #[serde(default)]
    pub branch: Option<String>,
    /// An undelivered [`crate::model::Session::arrival_notice`]. A conversation
    /// carried by a swap while it was not running is told when auto-resume brings
    /// it back, so the note has to outlive the daemon that wrote it.
    #[serde(default)]
    pub arrival_notice: Option<String>,
    /// Who spawned this session, and whether that spawn cut its worktree — see
    /// [`crate::model::Session::spawned_by`].
    ///
    /// Persisted so `orch kill` still works after a restart: the spawner comes back
    /// under the same id, its worktree is still on disk, and a spawn you want to be
    /// rid of is exactly the kind that outlives the daemon that made it.
    #[serde(default)]
    pub spawned_by: Option<SessionId>,
    /// See [`crate::model::Session::rename_grants`].
    #[serde(default)]
    pub rename_grants: Vec<SessionId>,
    #[serde(default)]
    pub spawn_cut_worktree: bool,
    /// Persisted because the agent does not keep it across a resume. See
    /// [`crate::agent::Launch`].
    #[serde(default)]
    pub launch: crate::agent::Launch,
    /// See [`crate::model::Session::agent`]. A record from before the choice
    /// existed is Claude Code's, which the default says.
    #[serde(default)]
    pub agent: crate::agent::Agent,
    #[serde(default)]
    pub agent_session_id: Option<String>,
    /// What the agent has been told about overlaps and upstream conflicts, so a
    /// restart neither tells it again nor shows a card saying it still will be.
    /// The conversation is resumed with everything it was told, so the record
    /// keeps that too.
    #[serde(default)]
    pub told_overlaps: std::collections::HashSet<(String, String, bool)>,
    #[serde(default)]
    pub told_upstream: Vec<String>,
    /// See [`crate::model::Session::sent`]. Kept, because the conversation is.
    #[serde(default)]
    pub sent: Vec<crate::sender::Sent>,
}

impl SessionRecord {
    pub fn of(s: &Session) -> Self {
        /* Every field named, so a new one does not compile until somebody says
        whether a restart keeps it. */
        let Session {
            id,
            workspace,
            state,
            pass,
            pid,
            cwd,
            title,
            name,
            transcript_path,
            archived_transcript,
            transcript_archived,
            recovery,
            created_at,
            branch,
            interrupted,
            left_kinds,
            shell_lost,
            background_shell,
            had_a_turn,
            forked_from,
            pr,
            branches,
            prs,
            prs_unlinked,
            spawned_by,
            rename_grants,
            spawn_cut_worktree,
            launch,
            arrival_notice,
            told_overlaps,
            told_upstream,
            sent,
            asleep,
            killed,
            agent,
            agent_session_id,
            // Not saved: the running process's, or this run's own bookkeeping.
            pty: _,
            state_since: _,
            dirty_paths: _,
            background: _,
            boundary_violations: _,
            last_reconcile: _,
            ask_token: _,
            interaction: _,
            outside_grants: _,
            outside_ask: _,
            approval_ask: _,
            comes_back_as: _,
            waits_on_tool: _,
            permission_asked: _,
            said_wait: _,
            last_tool: _,
            prompted_pass: _,
            edit_warned: _,
            restacked: _,
            push_notes: _,
            push_held: _,
            push_said: _,
            inbox: _,
            draft: _,
            told: _,
            pending_prompt: _,
            restart_queued: _,
            subagents: _,
            stop_held: _,
            agent_exe: _,
            agent_stale: _,
        } = s;
        SessionRecord {
            id: *id,
            workspace: workspace.clone(),
            cwd: cwd.clone(),
            kind: OnDiskKind::of(pass.as_ref()),
            title: title.clone(),
            name: name.clone(),
            transcript_path: transcript_path.clone(),
            archived_transcript: archived_transcript.clone(),
            transcript_archived: *transcript_archived,
            recovery: recovery.clone(),
            created_at: *created_at,
            pid: *pid,
            was_live: state.is_live(),
            asleep: *asleep,
            killed: *killed,
            forked_from: *forked_from,
            pr: *pr,
            branches: branches.clone(),
            prs: prs.clone(),
            prs_unlinked: prs_unlinked.clone(),
            interrupted: *interrupted,
            left_kinds: left_kinds.clone(),
            shell_lost: *shell_lost || (state.is_live() && *background_shell),
            had_a_turn: *had_a_turn,
            branch: branch.clone(),
            arrival_notice: arrival_notice.clone(),
            spawned_by: *spawned_by,
            rename_grants: rename_grants.clone(),
            spawn_cut_worktree: *spawn_cut_worktree,
            launch: launch.clone(),
            agent: *agent,
            agent_session_id: agent_session_id.clone(),
            told_overlaps: told_overlaps.clone(),
            told_upstream: told_upstream.clone(),
            sent: sent.clone(),
        }
    }

    /// Rebuild a session from its record. It comes back `Archived`, never live:
    /// the daemon owned the pty and restarting it killed the process.
    pub fn restore(self) -> Session {
        let mut s = Session::new(self.id, self.workspace, self.cwd, self.kind.pass());
        s.title = self.title;
        s.name = self.name;
        s.transcript_path = self.transcript_path;
        s.archived_transcript = self.archived_transcript;
        s.transcript_archived = self.transcript_archived;
        s.recovery = self.recovery;
        s.created_at = self.created_at;
        // `pid` is deliberately not carried: whatever it named died with the daemon
        // that spawned it, and `reap_orphans` has already acted on the record. A
        // restored session that kept it would write it back on every persist until
        // the number was reused — see `SessionRecord::pid`.
        s.forked_from = self.forked_from;
        s.pr = self.pr;
        s.branches = self.branches;
        s.prs = self.prs;
        s.prs_unlinked = self.prs_unlinked;
        s.interrupted = self.interrupted;
        s.left_kinds = self.left_kinds;
        s.shell_lost = self.shell_lost;
        s.had_a_turn = self.had_a_turn;
        s.asleep = self.asleep;
        s.killed = self.killed;
        s.branch = self.branch;
        s.arrival_notice = self.arrival_notice;
        s.spawned_by = self.spawned_by;
        s.rename_grants = self.rename_grants;
        s.spawn_cut_worktree = self.spawn_cut_worktree;
        s.launch = self.launch;
        s.agent = self.agent;
        s.agent_session_id = self.agent_session_id;
        s.told_overlaps = self.told_overlaps;
        s.told_upstream = self.told_upstream;
        s.sent = self.sent;
        // After the fields, not before: `resumable` reads `recovery` and
        // `had_a_turn`, so computing it on a half-built session answers about the
        // defaults.
        s.state = State::Archived {
            resumable: s.resumable(),
        };
        s
    }
}

/// What the window looked like when it was last written down.
///
/// Its own file rather than a field in `config.json`: that file is yours to edit,
/// and a number the app rewrites on every close does not belong in it.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct WindowRecord {
    pub width: u32,
    pub height: u32,
    /* **The position is stored too, and it is the half that was missing.** Only
    the size was remembered, so every launch handed placement to the window
    manager and the window appeared somewhere new each time. Absent where the
    display server will not say — a Wayland client is never told where it is. */
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    /// `maximized` or `fullscreen`; absent for an ordinary window.
    ///
    /// **The size of a maximised window belongs to the screen, not to the
    /// window**, so it is never saved as a size: restoring it would open every
    /// launch full-screen with nothing to un-maximise back to. The state is
    /// recorded instead, beside the size it is not, so what comes back is the same
    /// window in the same state over the same underlying geometry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Which display it was on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<MonitorRef>,
}

/// A display, named well enough to find again.
///
/// **The model is not an identifier.** Two of the three monitors this was written
/// on report `LG IPS QHD`, so a name alone puts a window back on whichever of them
/// the display server happens to list first. The geometry is what tells them
/// apart; the name is the fallback for a desk that has been rearranged since.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorRef {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl WindowRecord {
    /// The size, when it is one the layout can use. A size below the three-column
    /// minimum is ignored rather than honoured.
    pub fn size(&self) -> Option<(u32, u32)> {
        (self.width >= 1000 && self.height >= 600).then_some((self.width, self.height))
    }

    /// Where it was, if that was ever written down.
    ///
    /// Deliberately unvalidated here. Whether a position is *usable* depends on
    /// the monitors attached right now — a spot on a screen that has since been
    /// unplugged would put the window where nobody can reach it — and this module
    /// knows nothing about monitors. The desktop shell checks it against the real
    /// ones.
    pub fn pos(&self) -> Option<(i32, i32)> {
        self.x.zip(self.y)
    }

    pub fn is(&self, state: &str) -> bool {
        self.state.as_deref() == Some(state)
    }
}

pub fn save_window(rec: &WindowRecord) {
    let Ok(dir) = Config::config_dir() else {
        return;
    };
    // Through `save_json` like every other store, for its write-and-rename: this
    // is written on every resize and every move, so a crash mid-write could leave
    // a truncated file, which reads back as no opinion at all and loses the
    // geometry it was in the middle of remembering.
    let _ = save_json(&dir.join("window.json"), rec);
}

/// What [`save_window`] wrote, if it can still be read.
pub fn load_window() -> Option<WindowRecord> {
    let raw = std::fs::read_to_string(Config::config_dir().ok()?.join("window.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

fn path() -> Result<PathBuf> {
    Ok(Config::config_dir()?.join("sessions.json"))
}

/// Which branch of a pair is the lower one of their stack, as last *proved*:
/// one head contained the other when it was measured. A direction guessed from
/// the branches' ages is never kept, because a kept direction is what lets orchd
/// restack by itself.
///
/// **Kept because git cannot always say again.** When both branches have moved
/// past their shared commit (a lower branch rewritten after the upper one was
/// cut), only the direction known from before tells them apart, and a restart
/// used to forget it and turn the stack upside down. Keyed by branch names in
/// order, so it outlives a worktree's name.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StackDirection {
    pub branches: [String; 2],
    pub lower: String,
}

/// The directions [`save_stack_directions`] wrote; empty when there are none.
pub fn load_stack_directions() -> Vec<StackDirection> {
    let Ok(dir) = Config::config_dir() else {
        return Vec::new();
    };
    std::fs::read_to_string(dir.join("stack-directions.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Write the stack directions. Blocking file IO.
pub fn save_stack_directions(all: &[StackDirection]) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(all)?;
    crate::atomic::write(&Config::config_dir()?.join("stack-directions.json"), &bytes)
}

fn automation_path() -> Result<PathBuf> {
    Ok(Config::config_dir()?.join("automation.json"))
}

/// Write a store under the config dir, through [`crate::atomic::write`] — one
/// discipline for every durable file, so a change to it lands everywhere.
fn save_json<T: Serialize + ?Sized>(p: &Path, value: &T) -> Result<()> {
    crate::atomic::write(p, serde_json::to_string_pretty(value)?.as_bytes())
}

/// Read a store, or its default when the file is missing or corrupt. A corrupt
/// store must not stop the daemon booting; what the degradation costs is each
/// caller's to say.
fn load_json<T: serde::de::DeserializeOwned + Default>(p: Result<PathBuf>) -> T {
    let Ok(p) = p else {
        return T::default();
    };
    let Ok(raw) = std::fs::read_to_string(&p) else {
        return T::default();
    };
    match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            // For `sessions.json` the default written over it would be every record
            // of every conversation — see `atomic::set_aside`.
            crate::atomic::set_aside(&p, &e);
            T::default()
        }
    }
}

/// §8 says SQLite; a JSON file with the same write-and-rename discipline holds
/// a handful of PR numbers just as safely and keeps the dependency list short.
pub fn save_automation(store: &crate::model::AutomationStore) -> Result<()> {
    save_json(&automation_path()?, store)
}

/// The runs recorded at the last shutdown, every one of them `Running`.
///
/// **Kept, not demoted.** This turned each into `Exhausted` — "the run is not
/// going to finish" — while auto-resume brought the same runs straight back, so a
/// resumed run had no record guarding it and its exit settled nothing. Boot now
/// prunes this to the runs it will resume (`AutomationStore::keep_runs`, in
/// `orchd-serve`'s auto-resume) and a resume takes its record back
/// (`AutomationStore::take_back`), so a record means a run that is, or is about to
/// be, going.
pub fn load_automation() -> crate::model::AutomationStore {
    automation_from(load_json(automation_path()))
}

/// What `automation.json` holds, read one record at a time.
#[derive(Default, Deserialize)]
struct RawAutomation {
    #[serde(default)]
    by_pr: std::collections::HashMap<u64, serde_json::Value>,
}

/// Keep every record this build can read, and drop the rest.
///
/// One at a time because a file written before `Exhausted` went still carries
/// some, and reading the store as a whole would fail on the first of them — which
/// `load_json` answers by moving the whole file aside, live runs included. A
/// record nobody reads any more is worth nothing, so it goes quietly.
fn automation_from(raw: RawAutomation) -> crate::model::AutomationStore {
    let mut store = crate::model::AutomationStore::default();
    let mut dropped = 0usize;
    for (pr, v) in raw.by_pr {
        match serde_json::from_value(v) {
            Ok(a) => {
                store.by_pr.insert(pr, a);
            }
            Err(_) => dropped += 1,
        }
    }
    if dropped > 0 {
        tracing::info!("automation: dropped {dropped} record(s) this build no longer keeps");
    }
    store
}

fn last_agent_path() -> Result<PathBuf> {
    Ok(Config::config_dir()?.join("agent.json"))
}

/// The agent you named last, which a plain `+` starts. A preference, so a
/// missing or unreadable file is Claude Code and nothing else.
pub fn save_last_agent(agent: crate::agent::Agent) -> Result<()> {
    save_json(&last_agent_path()?, &agent)
}

pub fn load_last_agent() -> crate::agent::Agent {
    load_json(last_agent_path())
}

fn spare_path() -> Result<PathBuf> {
    Ok(Config::config_dir()?.join("spare.json"))
}

/// The workspaces the spare pool is holding, by id.
///
/// **Persisted because workspace records are not.** They are rediscovered every
/// boot by `adopt_existing_worktrees`, which reads `git worktree list` and names
/// each tree after its own directory — so a spare comes back from a restart
/// indistinguishable from an ordinary workspace nobody has opened yet. Without
/// this file every restart would abandon its spare as silt and cut another, which
/// is the shape `reap_old` was written to clean up after.
///
/// Written only once a spare is *finished* — cut, hooked and registered. A daemon
/// killed mid-cut therefore leaves a tree the next boot adopts as an ordinary
/// workspace, which is what an interrupted create has always left, rather than a
/// pool entry pointing at something half-made.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpareStore {
    #[serde(default)]
    pub ids: Vec<String>,
}

pub fn save_spare(store: &SpareStore) -> Result<()> {
    save_json(&spare_path()?, store)
}

/// A corrupt or missing file costs the pool, never the daemon: an empty list
/// means the next tick cuts a fresh spare, and the tree the old file named is
/// left standing as an ordinary workspace.
pub fn load_spare() -> SpareStore {
    load_json(spare_path())
}

fn trigger_path(file: &str) -> Result<PathBuf> {
    Ok(Config::config_dir()?.join(file))
}

pub fn save_trigger_rules(rules: &crate::trigger::Rules) -> Result<()> {
    save_json(&trigger_path("automations.json")?, rules)
}

pub fn save_triggers(store: &crate::trigger::Store) -> Result<()> {
    save_json(&trigger_path("automation-state.json")?, store)
}

/// The automation rules and what they last saw. Rules that will not parse are set
/// aside and read as none, so nothing fires; a lost state file makes the next poll a
/// new baseline.
pub fn load_triggers() -> (crate::trigger::Rules, crate::trigger::Store) {
    (
        load_json(trigger_path("automations.json")),
        load_json(trigger_path("automation-state.json")),
    )
}

pub fn save(records: &[SessionRecord]) -> Result<()> {
    save_json(&path()?, records)
}

/// A corrupt store only costs the resume offers.
pub fn load() -> Vec<SessionRecord> {
    load_json(path())
}

/// Drop records with nothing left to come back to.
///
/// A session whose transcript is not on disk has no conversation, and ring
/// buffers are not persisted, so its record carries no scrollback either — there
/// is literally nothing behind it. The rail knows this and draws no row for one
/// (`isArchived && !has_transcript` lands in neither group), so these accumulate
/// as records that exist, count, and cannot be seen or reached. Three had built up
/// on the author's machine and were only noticed because `Ctrl+Tab` used to step
/// onto them and show an empty terminal.
///
/// Only ever the ones with no transcript **and** no archived copy: those are the
/// two places a conversation can be, and a session that still has either is a
/// resume offer, not a ghost. The worktree is not the record's to lose —
/// `adopt_existing_worktrees` finds those on disk independently — so dropping a
/// ghost cannot orphan work.
///
/// Returns the records worth keeping, and how many went.
pub fn prune_ghosts(mut records: Vec<SessionRecord>) -> (Vec<SessionRecord>, usize) {
    let before = records.len();
    /* Pin first, exactly as `restore_sessions` does, and for the reason its own
    comment gives: a worktree session files its transcript under the checkout it
    started in, not the worktree, so `transcript_path` is usually `None` on disk
    and the cwd-derived slug finds nothing either. Only `find_transcript`'s hunt
    does.

    This is not a hypothetical. The first version of this checked the narrow
    path *before* pinning, decided all five records on a real machine had no
    transcript, and deleted every one of them — while the unit test passed,
    because it set `transcript_path` explicitly and so never exercised the case
    that actually occurs. Pinning here also repairs the record, so the path is
    written back correct rather than re-hunted on every start. */
    for r in &mut records {
        pin_transcript(r.id, &r.cwd, &mut r.transcript_path);
        // Repair a record written before `had_a_turn` existed: it defaults to
        // `false`, but the file on disk knows. Done here because this is the one
        // place already paying for a read per record, and writing it back means the
        // question is answered from the field forever after.
        if !r.had_a_turn && has_conversation(r.id, &r.cwd, r.transcript_path.as_deref()) {
            r.had_a_turn = true;
        }
        // And the other way, for an agent that names its own conversation: without
        // that name there is nothing to resume, whatever the bit says. A Codex fork
        // was written that way until the spawn stopped claiming a turn for it, and
        // auto-resume then brought it back as a blank conversation under its row.
        if r.agent.names_its_own_session() && r.agent_session_id.is_none() {
            r.had_a_turn = false;
        }
    }
    let kept: Vec<SessionRecord> = records
        .into_iter()
        .filter(|r| {
            // A record is worth keeping only if there is a conversation to come back
            // to: `had_a_turn` (repaired from disk just above), or an archived copy
            // on disk. Not "a file exists" — a session opened and never typed into
            // owns a headers-only `.jsonl` that resumes into an instant exit.
            //
            // `was_live` is deliberately *not* a keeper on its own. It once was, to
            // protect records `auto_resume` relaunches — but `auto_resume` now
            // refuses a `!had_a_turn` record (it would exit instantly), so a
            // `was_live && !had_a_turn` record is kept by nothing that can bring it
            // back: it restores as an `Archived` row with `has_transcript=false`,
            // which `isConversation` hides — present and counted, but unseeable and
            // unreachable, the exact ghost this prune exists to remove.
            r.had_a_turn || r.archived_transcript.as_deref().is_some_and(Path::exists)
        })
        .collect();
    let dropped = before - kept.len();
    (kept, dropped)
}

/// Kill processes left behind by a crashed daemon.
///
/// Anything still alive from a previous run is an orphan: the daemon spawns
/// every session and nothing else adopts them (§8b).
///
/// **Only a record that was live.** A session that had already exited when the
/// record was written left nothing running, so its number is either nobody's or
/// somebody else's — and `kill` cannot tell those apart.
pub fn reap_orphans(records: &[SessionRecord]) -> usize {
    let mut killed = 0;
    for r in records.iter().filter(|r| r.was_live) {
        let Some(pid) = r.pid else { continue };
        if !pid_alive(pid) {
            continue;
        }
        // SIGTERM only. These are Claude sessions mid-turn, and a signal they
        // can handle beats one they cannot.
        let ok = std::process::Command::new("kill")
            .arg(pid.to_string())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            tracing::warn!(pid, session = %r.id, "killed an orphan from a crashed daemon");
            killed += 1;
        }
    }
    killed
}

/// When this conversation was last worked in, as evidence rather than bookkeeping.
///
/// The transcript's own mtime. Claude Code appends a line per turn, so the file's
/// last write *is* the conversation's last activity, and the daemon only ever reads
/// it — `ai_title` tails it, `has_conversation` reads its head, neither touches the
/// mtime. Measured across 102 records here: readable for 87 of them, and it puts a
/// session that ran for 66 hours 66 hours later than its start.
///
/// Retention counts from this rather than from `created_at`, which is the flaw in
/// dating a conversation by its beginning: a session you worked in for weeks would
/// read as ancient the day after you stopped, and its tree would go while you still
/// remembered it.
///
/// The ladder ends at `created_at` on purpose. Claude Code prunes transcripts, so a
/// missing file is a normal state, and the archived copy is then the best remaining
/// evidence — its mtime is when the daemon copied it, which is close to when the
/// session ended. Falling back to the start is the conservative end: it can only
/// make a tree look *older* than it is, and the seven-check preflight is what stands
/// between that and losing anything.
pub fn last_used(s: &crate::model::Session) -> std::time::SystemTime {
    let mtime = |p: Option<&Path>| {
        p.and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok())
    };
    mtime(s.transcript_path.as_deref())
        .or_else(|| mtime(s.archived_transcript.as_deref()))
        .unwrap_or(s.created_at)
}

/// `--resume`: a session that has started but never had a turn *does* have a
/// `.jsonl`, holding only its `mode` / `permission-mode` / `ai-title` headers —
/// 266 bytes of it. Resuming that answers "no conversation found" and the process
/// exits instantly, which cost a live session when the swap's carry trusted the
/// file's existence and then closed the original.
///
/// A `user` entry is the cheapest proof that somebody said something, and the
/// first one sits just past those headers and never moves — so this reads the
/// *head*, unlike [`ai_title`], whose answer is rewritten on every append and so
/// is only ever current at the tail. Tailing here would also answer *wrongly*: a
/// conversation whose last 128KB is one long run of tool output holds no `user`
/// line in it at all.
pub fn has_conversation(id: uuid::Uuid, cwd: &Path, recorded: Option<&Path>) -> bool {
    let Some(path) = transcript_file(id, cwd, recorded) else {
        return false;
    };
    if crate::codex::rollout_id(&path).is_some() {
        return rollout_has_turn(&path);
    }
    if crate::agy::conversation_id(&path).is_some() {
        return agy_has_turn(&path);
    }
    let Ok(head) = read_head(&path, FIRST_TURN_BYTES) else {
        return false;
    };
    // The pattern holds no newline, so searching the buffer whole is the same
    // search as scanning it by line, without the split.
    String::from_utf8_lossy(&head).contains(r#""type":"user""#)
}

/// Whether a transcript holds anything said, for the delete guard: a `user` or an
/// `assistant` entry, or a rollout turn. Stricter than [`has_conversation`] where
/// it matters: a file it cannot read counts as holding one, because the question
/// here is whether deleting it could lose work.
fn holds_a_conversation(path: &Path) -> bool {
    if crate::codex::rollout_id(path).is_some() {
        return rollout_has_turn(path);
    }
    if crate::agy::conversation_id(path).is_some() {
        return agy_has_turn(path);
    }
    let Ok(head) = read_head(path, FIRST_TURN_BYTES) else {
        return true;
    };
    let text = String::from_utf8_lossy(&head);
    text.contains(r#""type":"user""#) || text.contains(r#""type":"assistant""#)
}

/// Whether the last thing in an Antigravity transcript is your refusal of a tool.
pub fn agy_was_refused(path: &Path) -> bool {
    read_tail(path, TITLE_TAIL_BYTES).is_ok_and(|tail| {
        let text = String::from_utf8_lossy(&tail);
        text.lines().last().is_some_and(crate::agy::is_refusal)
    })
}

/// Whether an Antigravity transcript holds a turn: a `USER_INPUT` step, which is what
/// it opens with. A file that cannot be read counts as holding one, since both
/// callers may delete what does not.
fn agy_has_turn(path: &Path) -> bool {
    read_head(path, FIRST_TURN_BYTES).map_or(true, |head| {
        String::from_utf8_lossy(&head).contains(r#""type":"USER_INPUT""#)
    })
}

/// Whether a Codex rollout holds a turn: a `task_started` line, which opens each.
///
/// **Not the fixed 8KB window a Claude Code transcript gets.** The rollout opens
/// with `session_meta`, ~19KB of base instructions, and then one
/// `thread_settings_applied` of ~2.2KB per settings change made before the first
/// prompt. The window missed the turn behind them, and a restart then started a
/// fresh conversation in place of the one it was asked to resume. So it reads line
/// by line and stops at the first turn, which [`read_head`] cannot, bounded at 1MB
/// so a file that is something else is never read whole.
fn rollout_has_turn(path: &Path) -> bool {
    use std::io::{BufRead, Read};

    let Ok(f) = std::fs::File::open(path) else {
        return false;
    };
    std::io::BufReader::new(f.take(1 << 20))
        .split(b'\n')
        .map_while(Result::ok)
        .any(|line| String::from_utf8_lossy(&line).contains(r#""type":"task_started""#))
}

/// Whether a conversation was ever written to disk.
///
/// A session killed before its first turn has no `.jsonl` at all, and there is
/// nothing to come back to: `claude --resume` answers "no conversation found"
/// and exits. Test-only now: every caller that had to decide something asks
/// [`has_conversation`] instead, which is the question worth asking.
///
/// Says nothing about whether the file holds a *turn* — see [`has_conversation`]
/// for that, which is what anything about to `--resume` should ask.
#[cfg(test)]
fn transcript_exists(id: uuid::Uuid, cwd: &Path, recorded: Option<&Path>) -> bool {
    transcript_file(id, cwd, recorded).is_some()
}

/// The transcript on disk, if there is one.
///
/// The path the hook reported is preferred and the slug is the fallback, because
/// a session adopted into a worktree changes cwd after it starts and the recorded
/// path is the one that was actually written.
pub fn transcript_file(id: uuid::Uuid, cwd: &Path, recorded: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = recorded {
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    let candidate = crate::config::transcript_dir_for(cwd)
        .ok()?
        .join(format!("{id}.jsonl"));
    candidate.exists().then_some(candidate)
}

/// Hunt for a session's transcript anywhere Claude Code keeps them.
///
/// The last resort, and it exists because of `claude --worktree`: that session
/// starts in the main checkout, so Claude Code files its transcript under
/// *main's* slug, and then the daemon adopts the session into the worktree it
/// just cut. From then on both of the cheap answers are wrong — the recorded path
/// names the worktree and so does the cwd — while the file sits under a third
/// name. The id is a uuid, so finding it by name is unambiguous.
///
/// Deliberately not part of [`transcript_file`]: that is asked once per session
/// per snapshot, and a directory scan for every session that legitimately has no
/// transcript would be a scan a second, forever. Callers use this once and record
/// what it found.
pub fn find_transcript(id: uuid::Uuid) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let projects = PathBuf::from(home).join(".claude/projects");
    let name = format!("{id}.jsonl");
    for entry in std::fs::read_dir(projects).ok()?.flatten() {
        let candidate = entry.path().join(&name);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

/// Point a session at the transcript it actually has, when the cheap answers are
/// wrong.
///
/// Wraps [`find_transcript`] with the check that says whether the scan is needed
/// at all, so the three callers cannot disagree about when to pay for it: at
/// startup, at the first `Stop`, and when the process ends. Those are the moments
/// the answer can change, and each of them records what it found.
pub fn pin_transcript(id: uuid::Uuid, cwd: &Path, recorded: &mut Option<PathBuf>) {
    if transcript_file(id, cwd, recorded.as_deref()).is_some() {
        return;
    }
    if let Some(found) = find_transcript(id) {
        *recorded = Some(found);
    }
}

/// A conversation this daemon never started.
///
/// `claude` run from a terminal writes its transcript exactly where a hosted
/// session's goes, `~/.claude/projects/<slug of cwd>`, and nothing else about
/// it reaches the daemon: no `$ORCH_SESSION_ID`, no hooks, no record
/// (`spawn::spawn_session` says why that is the design). So the file is the only
/// evidence there is, and this is what can be read off it.
///
/// The archive lists these beside the daemon's own, because "the conversation I
/// had in this checkout" is one question and which program started it is not part
/// of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalConversation {
    pub id: SessionId,
    /// The workspace whose directory the transcript was filed under. Carried so a
    /// resume lands in the tree the conversation is about, rather than in main.
    pub workspace: WorkspaceId,
    pub transcript: PathBuf,
    pub title: Option<String>,
    /// The transcript's mtime, which is this conversation's last turn, the same
    /// evidence [`last_used`] dates a session by.
    pub last_used: SystemTime,
    /// The branch the tree was on when this conversation last spoke, out of the
    /// transcript's own records. Kept so a resume can say that the tree has been
    /// checked out for something else since, which is the one thing `revive` warns
    /// about that an outside conversation would otherwise never hear.
    pub branch: Option<String>,
    /// Whose conversation this is. A Codex one is resumed through `codex resume`
    /// under the id it carries, which is Codex's own.
    pub agent: crate::agent::Agent,
}

/// How recently a transcript must have been appended to for the daemon to suspect
/// the conversation is still open somewhere.
///
/// Generous on purpose: an agent working through a long tool call writes nothing
/// for minutes, and the cost of being wrong in this direction is one sentence
/// nobody needed.
const STILL_OPEN: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Whether something was writing to this conversation a moment ago.
///
/// The only evidence there is that a shell-started `claude` is still running:
/// it reports nothing to the daemon, holds no pty here and appears in no process
/// list the daemon reads. A clock that went backwards reads as active, which is
/// the side that warns rather than the side that stays quiet.
pub fn recently_active(last_used: SystemTime) -> bool {
    SystemTime::now()
        .duration_since(last_used)
        .map(|d| d < STILL_OPEN)
        .unwrap_or(true)
}

/// How many to carry from each directory. Newest first, so what falls off the end
/// is the oldest.
///
/// A cap rather than a window, because a directory that has been worked in for a
/// year holds hundreds and the archive is already the list `TODO.md` calls
/// unsearchable. Deliberately more than the fold shows at once: the box scrolls.
///
/// **Per workspace, and that is the whole of it.** Capping the merged list ranked
/// the checkout's directories against each other by recency alone, so a week spent
/// in worktrees pushed every conversation you ever had in main off the end,
/// silently, with the count on the caret agreeing. One checkout here has 122
/// workspaces.
const EXTERNAL_MAX: usize = 50;

/// Every conversation in this checkout's directories that the daemon has no
/// record of.
///
/// `known` is the session ids it does have: a hosted session's transcript sits in
/// the same directory, so without that filter every row in the rail would gain a
/// twin. `previous` is the last answer, and it is what keeps this cheap. See
/// [`external_in`].
pub fn external_conversations(
    workspaces: &[(WorkspaceId, PathBuf)],
    known: &std::collections::HashSet<SessionId>,
    previous: &[ExternalConversation],
) -> Vec<ExternalConversation> {
    let mut out = Vec::new();
    for (workspace, path) in workspaces {
        let Ok(dir) = crate::config::transcript_dir_for(path) else {
            continue;
        };
        out.extend(external_in(&dir, workspace, path, known, previous));
    }
    if let Some(sessions) = crate::codex::home().map(|h| h.join("sessions")) {
        out.extend(external_codex(&sessions, workspaces, known, previous));
    }
    // Newest first, and the id breaks the tie: the page decides whether to
    // repaint by comparing snapshot text, so an order that depends on what
    // `read_dir` happened to hand back is a rail rebuilt for no news.
    out.sort_by(|a, b| b.last_used.cmp(&a.last_used).then(a.id.cmp(&b.id)));
    out
}

/// The unknown conversations in one transcript directory.
///
/// Split from [`external_conversations`] so the rule can be tested without a test
/// reaching into `HOME` and changing it under every other test, the same reason
/// `config::transcript_slug` is split out.
///
/// **`previous` is the whole cost story.** A title is the last 128KB of the file
/// and there can be fifty files, so re-reading them every poll would be megabytes
/// a minute for an answer that changes when somebody takes a turn. A transcript is
/// append-only, so an unchanged mtime means an unchanged answer, and the poll then
/// costs one `stat` per file.
fn external_in(
    dir: &Path,
    workspace: &WorkspaceId,
    cwd: &Path,
    known: &std::collections::HashSet<SessionId>,
    previous: &[ExternalConversation],
) -> Vec<ExternalConversation> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        // No directory means nobody has run `claude` in that tree, which is a
        // normal answer and not a failure.
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        // The file is named for the session id, which is a uuid, so anything else
        // in there is not a transcript.
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if known.contains(&id) {
            continue;
        }
        let Some(last_used) = entry.metadata().ok().and_then(|m| m.modified().ok()) else {
            continue;
        };
        if let Some(prev) = previous
            .iter()
            .find(|c| c.id == id && c.transcript == path && c.last_used == last_used)
        {
            out.push(prev.clone());
            continue;
        }
        // The same bar the archive holds its own rows to: a session that never had
        // a turn resumes into "no conversation found" and an instant exit, so
        // listing it offers something that cannot work.
        if !has_conversation(id, cwd, Some(&path)) {
            continue;
        }
        out.push(ExternalConversation {
            id,
            workspace: workspace.clone(),
            title: ai_title(id, cwd, Some(&path)),
            branch: last_git_branch(&path),
            transcript: path,
            last_used,
            agent: crate::agent::Agent::Claude,
        });
    }
    // Newest first, then capped, so what a busy directory drops is its oldest and
    // never another directory's.
    out.sort_by(|a, b| b.last_used.cmp(&a.last_used).then(a.id.cmp(&b.id)));
    out.truncate(EXTERNAL_MAX);
    out
}

/// The Codex conversations whose cwd is one of `workspaces`, and that no session
/// of this daemon holds.
///
/// **Codex files by date, not by directory**: `sessions/YYYY/MM/DD/rollout-…`, with
/// the cwd on the first line. So the walk is every rollout, and what keeps it cheap
/// is the same mtime cache [`external_in`] uses for a listed conversation, and
/// [`conversation_cwd`] for the rest, so an unchanged file is not read again. Capped per
/// workspace like the Claude Code list, newest first.
fn external_codex(
    sessions: &Path,
    workspaces: &[(WorkspaceId, PathBuf)],
    known: &std::collections::HashSet<SessionId>,
    previous: &[ExternalConversation],
) -> Vec<ExternalConversation> {
    let mut files = Vec::new();
    let mut dirs = vec![sessions.to_path_buf()];
    while let Some(d) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(p);
            } else if crate::codex::rollout_id(&p).is_some() {
                files.push((p, e));
            }
        }
    }
    let mut out: Vec<ExternalConversation> = Vec::new();
    for (path, entry) in files {
        let Some(id) = crate::codex::rollout_id(&path).and_then(|i| uuid::Uuid::parse_str(&i).ok())
        else {
            continue;
        };
        if known.contains(&id) {
            continue;
        }
        let Some(last_used) = entry.metadata().ok().and_then(|m| m.modified().ok()) else {
            continue;
        };
        if let Some(prev) = previous
            .iter()
            .find(|c| c.id == id && c.transcript == path && c.last_used == last_used)
        {
            out.push(prev.clone());
            continue;
        }
        let Some(cwd) = conversation_cwd(&path, last_used) else {
            continue;
        };
        let Some((workspace, at)) = workspaces.iter().find(|(_, p)| *p == cwd) else {
            continue;
        };
        out.push(ExternalConversation {
            id,
            workspace: workspace.clone(),
            title: ai_title(id, at, Some(&path)),
            branch: None,
            transcript: path,
            last_used,
            agent: crate::agent::Agent::Codex,
        });
    }
    out.sort_by(|a, b| b.last_used.cmp(&a.last_used).then(a.id.cmp(&b.id)));
    let mut per: std::collections::HashMap<WorkspaceId, usize> = Default::default();
    out.retain(|c| {
        let n = per.entry(c.workspace.clone()).or_default();
        *n += 1;
        *n <= EXTERNAL_MAX
    });
    out
}

/// Where a rollout's conversation ran, or `None` for one with no turn yet;
/// remembered per file and mtime.
///
/// `previous` only keeps the conversations that were *listed*, and most rollouts
/// on a machine belong to other checkouts or have no turn, so without this every
/// scan re-read each of them, ~19KB of first line and up to the first turn, every
/// minute, per daemon.
fn conversation_cwd(path: &Path, at: SystemTime) -> Option<PathBuf> {
    type Seen = std::collections::HashMap<PathBuf, (SystemTime, Option<PathBuf>)>;
    static SEEN: std::sync::LazyLock<std::sync::Mutex<Seen>> =
        std::sync::LazyLock::new(Default::default);
    let hit = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(path)
        .filter(|(when, _)| *when == at)
        .map(|(_, cwd)| cwd.clone());
    if let Some(cwd) = hit {
        return cwd;
    }
    let cwd = rollout_cwd(path).filter(|_| rollout_has_turn(path));
    SEEN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(path.to_path_buf(), (at, cwd.clone()));
    cwd
}

/// The cwd a rollout's `session_meta` records, off its first line.
fn rollout_cwd(path: &Path) -> Option<PathBuf> {
    use std::io::BufRead;
    let f = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    // Bounded: the first record holds the base instructions, which are long but
    // not unbounded, and a file that is something else must not be read whole.
    std::io::BufReader::new(std::io::Read::take(f, 1 << 20))
        .read_line(&mut line)
        .ok()?;
    let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    if v.get("type")?.as_str()? != "session_meta" {
        return None;
    }
    let cwd = PathBuf::from(v.pointer("/payload/cwd")?.as_str()?);
    Some(std::fs::canonicalize(&cwd).unwrap_or(cwd))
}

/// The branch the tree was on when this conversation last spoke.
///
/// Claude Code stamps `gitBranch` on its entries, so the last one in the file is
/// the answer, and the same tail [`ai_title`] reads holds it. Read by searching
/// rather than parsing: that field rides nearly every line, so a JSON parse per
/// line would be the whole tail parsed to learn one string.
///
/// The same bet as [`ai_title`] and it degrades the same way: `None` means the
/// resume says nothing about drift, which is where it stood before this.
fn last_git_branch(path: &Path) -> Option<String> {
    const KEY: &str = r#""gitBranch":""#;
    let tail = read_tail(path, TITLE_TAIL_BYTES).ok()?;
    let text = String::from_utf8_lossy(&tail);
    // A tail read lands mid-record, so the *last* hit can be a torn one with no
    // closing quote — which `find` below answers with `None` rather than a
    // half-branch.
    let at = text.rfind(KEY)? + KEY.len();
    let rest = text.get(at..)?;
    let end = rest.find('"')?;
    let branch = rest.get(..end)?;
    (!branch.is_empty()).then(|| branch.chars().take(TITLE_MAX).collect())
}

/// Re-file a session's transcript under the slug of the directory it now runs in.
///
/// For a relocated session — one killed in one tree and resumed in another under
/// the same id, which is how the swap moves a conversation. `--resume` does not
/// need this: it was measured against `claude` 2.1.240, and it resolves a
/// conversation by **id wherever the file sits**, appending to whatever location it
/// finds. Resuming from a second directory with the file left behind continues the
/// conversation and keeps writing to the *original* slug.
///
/// So this is about filing, not about survival, and that is why its failure is not
/// fatal to a move. What it buys is the invariant every slug-based lookup here
/// assumes — a session's transcript lives under its own cwd's slug. Left unmoved,
/// [`transcript_file`]'s cheap path is wrong for the rest of the session's life and
/// only the recorded path or a [`find_transcript`] scan saves it.
///
/// `Ok(None)` means there was nothing to move, which is the ordinary case for a
/// session that never had a turn.
pub fn move_transcript(id: uuid::Uuid, from: &Path, to: &Path) -> Result<Option<PathBuf>> {
    let Some(src) = transcript_file(id, from, None) else {
        return Ok(None);
    };
    let dir = crate::config::transcript_dir_for(to)?;
    relocate_file(&src, &dir.join(format!("{id}.jsonl"))).map(Some)
}

/// Where Claude Code believes this conversation is isolated, if anywhere.
///
/// The transcript carries a `worktree-state` record and **the last one wins**: a
/// session that leaves a worktree appends one whose `worktreeSession` is `null`,
/// and 128 transcripts on this machine end that way. So the pin is a running
/// value, not a header — read to the end, keep the last answer.
///
/// `None` covers both "never isolated" and "isolated and then let go", which are
/// the same thing to every caller here.
pub fn worktree_pin(transcript: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(transcript).ok()?;
    let mut pin = None;
    for line in text.lines() {
        // Cheap reject first: this runs over a file that is megabytes of turns and
        // holds a handful of these records.
        if !line.contains("\"worktree-state\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("worktree-state") {
            continue;
        }
        pin = v
            .get("worktreeSession")
            .and_then(|w| w.get("worktreePath"))
            .and_then(|p| p.as_str())
            .map(PathBuf::from);
    }
    pin
}

/// Tell a moved conversation it has been moved, in the file it reads it from.
///
/// The claim this replaces was that the daemon *cannot* clear Claude Code's
/// worktree isolation from outside, because `ExitWorktree` is the agent's own
/// tool. Measured against 128 transcripts, that is wrong: the state is two
/// appended records, and both are one line with no timestamp and no uuid —
///
/// ```text
/// {"type":"relocated","sessionId":"…","relocatedCwd":"/new/cwd"}
/// {"type":"worktree-state","worktreeSession":null,"sessionId":"…"}
/// ```
///
/// which is exactly what Claude Code writes for itself when a session relocates.
/// Asking the agent instead was one instruction, delivered once, that an agent is
/// free to ignore — and one conversation took the bare "isolated in the worktree"
/// refusal sixteen times over two days while editing a tree that had since been
/// cut again for somebody else's branch.
///
/// Undocumented format, the same bet as [`ai_title`], and it degrades the same
/// way: an ignored record leaves things exactly as they were, and the arrival
/// notice still says the words. **Only safe while the session is not running** —
/// call it before the pty, never beside a live agent appending to the same file.
pub fn clear_worktree_pin(id: uuid::Uuid, cwd: &Path, transcript: &Path) -> Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(transcript)?;
    // `relocated` first, then the pin, in the order Claude Code writes them.
    writeln!(
        f,
        "{}",
        serde_json::json!({
            "type": "relocated",
            "sessionId": id.to_string(),
            "relocatedCwd": cwd.to_string_lossy(),
        })
    )?;
    writeln!(
        f,
        "{}",
        serde_json::json!({
            "type": "worktree-state",
            "worktreeSession": serde_json::Value::Null,
            "sessionId": id.to_string(),
        })
    )?;
    Ok(())
}

/// Delete a session's transcript file, wherever it sits.
///
/// For a turnless session being dropped rather than archived: the headers-only
/// file has nothing in it worth keeping, and leaving it lets a later
/// [`find_transcript`] scan hand it back. Best effort — a missing file is the goal,
/// not an error — and it reports whether it removed anything, only for the log.
///
/// The recorded path is preferred, then the cwd slug, then the id scan, so it
/// finds the file even when a `--worktree` session filed it under main's slug.
///
/// **It refuses a file that holds a conversation**, whoever asks. Every caller
/// means "the headers-only remnant of a session nobody used", and they decide that
/// from `had_a_turn`, which only hooks set: a session whose hooks never reached the
/// daemon looked turnless, and its whole conversation was deleted on a restart.
/// The file is the evidence, so the file decides.
pub fn delete_transcript(id: uuid::Uuid, cwd: &Path, recorded: Option<&Path>) -> bool {
    let Some(path) = transcript_file(id, cwd, recorded).or_else(|| find_transcript(id)) else {
        return false;
    };
    if holds_a_conversation(&path) {
        tracing::warn!(
            session = %id,
            "not deleting {}: it holds a conversation",
            path.display()
        );
        return false;
    }
    match std::fs::remove_file(&path) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("could not remove transcript {}: {e}", path.display());
            false
        }
    }
}

/// The filesystem half of [`move_transcript`], split out for the same reason
/// `config::transcript_slug` is: both ends of the real call are slugs
/// under `$HOME`, and a test that set `HOME` to reach them would change it under
/// every other test in the process.
fn relocate_file(src: &Path, dest: &Path) -> Result<PathBuf> {
    // Caught before the rename, which would otherwise be a rename onto itself: a
    // session resumed in the tree it was already in moves nowhere.
    if src == dest {
        return Ok(dest.to_path_buf());
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    // Both slugs live under `~/.claude/projects`, so this is normally one inode
    // moving inside a directory. The copy is for the case where it is not — a `HOME`
    // that spans a mount gives `EXDEV`, which no amount of retrying fixes.
    if std::fs::rename(src, dest).is_err() {
        std::fs::copy(src, dest)
            .with_context(|| format!("copying {} to {}", src.display(), dest.display()))?;
        // Only once the copy is real. Removing the source first would put the one
        // failure that loses the conversation into the path that exists to keep it.
        std::fs::remove_file(src)
            .with_context(|| format!("removing {} after copying it", src.display()))?;
    }
    Ok(dest.to_path_buf())
}

/// How much of the transcript's head to read looking for a first turn. The
/// headers ahead of it are ~266 bytes, so this is slack for a longer preamble
/// rather than a window that has to grow with the conversation.
const FIRST_TURN_BYTES: u64 = 8 * 1024;

/// How much of the transcript's tail to read for a background task's end. Asked on
/// every hook while a task is open, so the notice is at most one tool call back,
/// and this leaves room for a large tool result after it.
const TASK_TAIL_BYTES: u64 = 256 * 1024;

/// Which of `open` the transcript says have ended.
///
/// Claude Code writes `<task-notification><task-id>…</task-id>…<status>…` into
/// the transcript the moment a background command ends, as a `queue-operation`
/// record, whatever the agent is doing; it reaches the agent later. Matched as
/// text rather than parsed, because the id inside the tag is the whole question,
/// and every status ends the task. Undocumented, like the title records
/// ([`ai_title`]): a version that stops writing it leaves the arc up until the
/// session exits, which is the watcher's to clear.
pub fn ended_tasks(
    id: uuid::Uuid,
    cwd: &Path,
    recorded: Option<&Path>,
    open: &[String],
) -> Vec<String> {
    let Some(path) = transcript_file(id, cwd, recorded) else {
        return Vec::new();
    };
    let Ok(tail) = read_tail(&path, TASK_TAIL_BYTES) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&tail);
    let notices: Vec<&str> = text
        .split('\n')
        .filter(|l| l.contains("<task-notification>") && l.contains("<status>"))
        .collect();
    open.iter()
        .filter(|t| {
            let tag = format!("<task-id>{t}</task-id>");
            notices.iter().any(|l| l.contains(&tag))
        })
        .cloned()
        .collect()
}

/// How much of the transcript's tail to read looking for a title.
const TITLE_TAIL_BYTES: u64 = 128 * 1024;

/// The longest title worth putting in a rail row.
const TITLE_MAX: usize = 120;

/// The name Claude Code gave this conversation.
///
/// Claude Code writes `{"type":"ai-title","aiTitle":"…"}` into the transcript and
/// re-writes it on every append, so the last one in the file is the current
/// answer and the tail is enough to find it. That beats anything the daemon
/// could invent: it is the same sentence `claude --resume` lists the
/// conversation under.
///
/// A `/rename` writes `{"type":"custom-title","customTitle":"…"}` instead, with
/// an `agent-name` of the same text beside it, and that one wins wherever it
/// sits in the tail: it is the name you typed, and Claude Code re-writes it on
/// every append just like the ai-title.
///
/// **A live session's name comes from Claude Code's session registry first**
/// ([`registered_name`]), because that is the name `ListAgents` lists and
/// `SendMessage` addresses, and the rail has to show the same words or a name
/// copied off it reaches nobody. The transcript is the answer for a session
/// that is not running, which has no registry entry.
///
/// None is a normal answer, not a failure — the entry only appears after the
/// first exchange, and the format is Claude Code's own and undocumented. The
/// caller falls back to the workspace name, which is what the rail showed before
/// this existed.
pub fn ai_title(id: uuid::Uuid, cwd: &Path, recorded: Option<&Path>) -> Option<String> {
    // A Codex rollout carries no title; Codex keeps names in an index of its own.
    if let Some(theirs) = recorded.and_then(crate::codex::rollout_id) {
        return crate::codex::thread_name(&theirs)
            .map(|t| t.chars().take(TITLE_MAX).collect::<String>());
    }
    if let Some(name) = registered_name(id) {
        return Some(name);
    }
    let path = transcript_file(id, cwd, recorded)?;
    let tail = read_tail(&path, TITLE_TAIL_BYTES).ok()?;
    let text = String::from_utf8_lossy(&tail);
    // Skip the first line: a tail read almost always lands mid-record.
    let mut lines = text.split('\n');
    lines.next();
    let mut ai = None;
    let mut custom = None;
    for line in lines {
        // Most of a tail is tool results, tens of KB each; parsing those to learn
        // they are not the title was the cost of every `Stop`.
        if !line.contains("-title\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let (slot, field) = match v.get("type").and_then(|t| t.as_str()) {
            Some("ai-title") => (&mut ai, "aiTitle"),
            Some("custom-title") => (&mut custom, "customTitle"),
            _ => continue,
        };
        if let Some(t) = v.get(field).and_then(|t| t.as_str()) {
            let t = t.trim();
            if !t.is_empty() {
                *slot = Some(t.chars().take(TITLE_MAX).collect::<String>());
            }
        }
    }
    custom.or(ai)
}

/// The name Claude Code's session registry gives a running session.
///
/// Claude Code keeps one `~/.claude/sessions/<pid>.json` per live process, with
/// its `sessionId` and the `name` other sessions message it by: the ai-title
/// until a `/rename`, the typed name after. None for a session that is not
/// running, or a Claude Code too old to keep the registry.
fn registered_name(id: uuid::Uuid) -> Option<String> {
    let home = std::env::var_os("HOME")?;
    registered_name_in(&PathBuf::from(home).join(".claude/sessions"), id)
}

/// [`registered_name`] against a given directory, so a test need not touch `HOME`.
///
/// A process that died without cleaning up leaves its entry behind, and a
/// resume of the same conversation then writes a second one with the same
/// `sessionId`, so the newest `updatedAt` wins.
fn registered_name_in(dir: &Path, id: uuid::Uuid) -> Option<String> {
    let id = id.to_string();
    let mut best: Option<(u64, String)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if !text.contains(&id) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if v.get("sessionId").and_then(|s| s.as_str()) != Some(id.as_str()) {
            continue;
        }
        let Some(name) = v.get("name").and_then(|n| n.as_str()).map(str::trim) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let updated = v.get("updatedAt").and_then(|u| u.as_u64()).unwrap_or(0);
        if best.as_ref().is_none_or(|(at, _)| updated > *at) {
            best = Some((updated, name.chars().take(TITLE_MAX).collect()));
        }
    }
    best.map(|(_, name)| name)
}

/// The longest record a search will look inside.
///
/// A turn somebody typed is a few hundred bytes; a record past this is a tool
/// result, and those are what make a transcript search useless — `rebase` matches
/// 215 of the 286 transcripts on this machine when the output counts, because an
/// agent printed the word somewhere. Skipping them by size is the cheap half of
/// the filter; [`spoken_text`] is the exact half.
const SEARCH_RECORD_MAX: usize = 256 * 1024;

/// How much of one matching turn to hand back for a rail row.
const SNIPPET_MAX: usize = 160;

/// ASCII-case-insensitive `contains`, without lowercasing the haystack.
///
/// A transcript is megabytes of lines and only a handful can match, so allocating
/// a lowercase copy of each one is the whole cost of the scan. Needle comes in
/// already lowercased by the caller, once.
fn contains_ci(hay: &str, needle_lower: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle_lower.as_bytes());
    n.len() <= h.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// What a person or the agent actually said in one transcript record.
///
/// **Tool results are deliberately not in here.** A `user` record carries either a
/// typed turn or the output of the tool the agent just ran, and the second kind is
/// most of the file. Only `text` blocks count, so a hit means "this was discussed"
/// rather than "this scrolled past once".
/// Who said a record [`spoken_text`] read: the person, or the agent. A Claude
/// record says it in `type`, a Codex one in its payload's `role`.
fn speaker(v: &serde_json::Value) -> &'static str {
    let role = v
        .pointer("/payload/role")
        .or_else(|| v.get("type"))
        .and_then(|t| t.as_str());
    if role == Some("user") {
        "you"
    } else {
        "agent"
    }
}

/// Whether a Codex user message is the context Codex puts ahead of yours.
pub(crate) fn codex_context(text: &str) -> bool {
    text.starts_with("<environment_context>") || text.starts_with("# AGENTS.md instructions")
}

fn spoken_text(v: &serde_json::Value) -> Vec<&str> {
    let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or_default();
    // A Codex rollout says it as a `response_item` message, whose user turns
    // include the context Codex injects ahead of yours. That is not something
    // anybody said, and it names the cwd, so every search for a path would match.
    if kind == "response_item" {
        let Some(p) = v.get("payload") else {
            return Vec::new();
        };
        let role = p.get("role").and_then(|r| r.as_str()).unwrap_or_default();
        if p.get("type").and_then(|t| t.as_str()) != Some("message")
            || !matches!(role, "user" | "assistant")
        {
            return Vec::new();
        }
        return p
            .get("content")
            .and_then(|c| c.as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|b| {
                        matches!(
                            b.get("type").and_then(|t| t.as_str()),
                            Some("input_text" | "output_text")
                        )
                    })
                    .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                    .filter(|t| !codex_context(t))
                    .collect()
            })
            .unwrap_or_default();
    }
    if kind != "user" && kind != "assistant" {
        return Vec::new();
    }
    let Some(content) = v.pointer("/message/content") else {
        return Vec::new();
    };
    if let Some(s) = content.as_str() {
        return vec![s];
    }
    content
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect()
        })
        .unwrap_or_default()
}

/// The first thing said in this transcript that contains `needle_lower`.
///
/// `None` is the ordinary answer — most conversations are about something else —
/// and so is a transcript that is not there: a session whose file has been removed
/// still has a row, and a search is not where that should be reported.
///
/// Streamed rather than read whole, and one hit ends the file: the archive row
/// wants a line to show, not every line that matched.
pub fn first_spoken_match(path: &Path, needle_lower: &str) -> Option<String> {
    first_spoken_hit(path, needle_lower).map(|(_, line)| line)
}

/// [`first_spoken_match`], with who said it: `"you"` or `"agent"`.
pub fn first_spoken_hit(path: &Path, needle_lower: &str) -> Option<(&'static str, String)> {
    use std::io::{BufRead, BufReader};
    let mut r = BufReader::new(std::fs::File::open(path).ok()?);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match r.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => return None,
            Ok(_) => {}
        }
        if raw.len() > SEARCH_RECORD_MAX {
            continue;
        }
        let line = String::from_utf8_lossy(&raw);
        // The cheap test first, on the raw record: a JSON parse per line is what
        // `ai_title` found to be the cost of reading these files at all.
        if !contains_ci(&line, needle_lower) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        for said in spoken_text(&v) {
            if contains_ci(said, needle_lower) {
                return Some((speaker(&v), snippet(said, needle_lower)));
            }
        }
    }
}

/// One line of what was said, centred on the match.
///
/// Whitespace is collapsed because a rail row is one line and a pasted stack trace
/// is not: the row shows what was said, and the transcript is where the rest is.
fn snippet(said: &str, needle_lower: &str) -> String {
    let flat = said.split_whitespace().collect::<Vec<_>>().join(" ");
    let at = flat
        .char_indices()
        .find(|(i, _)| contains_ci(flat.get(*i..).unwrap_or_default(), needle_lower))
        .map(|(i, _)| i)
        .unwrap_or(0);
    // A little context ahead of the word, on a char boundary: `flat[at..]` alone
    // starts mid-sentence and reads as clipped for no gain.
    let start = flat[..at]
        .char_indices()
        .rev()
        .nth(24)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let mut out = String::new();
    if start > 0 {
        out.push('\u{2026}');
    }
    out.extend(flat[start..].chars().take(SNIPPET_MAX));
    out
}

/// The first `n` bytes of a file, or the whole thing if it is shorter.
fn read_head(path: &Path, n: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(path)?.take(n).read_to_end(&mut buf)?;
    Ok(buf)
}

/// How much of the transcript's end [`not_resumed`] reads: Claude Code's "didn't
/// resume" lines land right after a restart, in the last turn or two.
const NOT_RESUMED_TAIL_BYTES: u64 = 256 * 1024;

/// What Claude Code said did not come back when this session resumed, since the
/// agent last spoke: `Artifact comment monitor for <url>`, from its own line
/// "… didn't resume: it couldn't restart in this session". Each once, in order.
///
/// **The agent's own words, which the `Stop` hook cannot give.** A monitor an
/// Artifact page arms is not a background task, so it is in no `Stop` payload,
/// and a restart ends it all the same; Claude Code says so in the transcript as
/// it starts again. Continue names what is listed here (`api::continue_text`).
pub fn not_resumed(id: uuid::Uuid, cwd: &Path, recorded: Option<&Path>) -> Vec<String> {
    let Some(path) = transcript_file(id, cwd, recorded) else {
        return Vec::new();
    };
    let Ok(tail) = read_tail(&path, NOT_RESUMED_TAIL_BYTES) else {
        return Vec::new();
    };
    not_resumed_in(&String::from_utf8_lossy(&tail))
}

/// The half of [`not_resumed`] that reads text.
fn not_resumed_in(text: &str) -> Vec<String> {
    const MARK: &str = " didn't resume";
    let mut out: Vec<String> = Vec::new();
    // Skip the first line: a tail read almost always lands mid-record.
    for line in text.split('\n').skip(1) {
        // The agent has spoken since, so what it was told is its to act on.
        if line.contains("\"type\":\"assistant\"") {
            out.clear();
            continue;
        }
        if !line.contains("\"subtype\":\"informational\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(said) = v.get("content").and_then(|c| c.as_str()) else {
            continue;
        };
        if let Some(at) = said.find(MARK) {
            let what = said[..at].trim().to_string();
            if !what.is_empty() && !out.contains(&what) {
                out.push(what);
            }
        }
    }
    out
}

/// The last `n` bytes of a file, or the whole thing if it is shorter.
fn read_tail(path: &Path, n: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len > n {
        f.seek(SeekFrom::Start(len - n))?;
    }
    let mut buf = Vec::with_capacity(n.min(len) as usize);
    f.read_to_end(&mut buf)?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    /// A background task has ended when the transcript holds its notice, in the
    /// record shape Claude Code writes; a task with no notice is still running.
    #[test]
    fn a_background_task_ends_at_its_notice_in_the_transcript() {
        let dir = std::env::temp_dir().join(format!("orchd-tasks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.jsonl");
        std::fs::write(
            &file,
            concat!(
                "{\"type\":\"user\",\"message\":{\"content\":\"run it\"}}\n",
                "{\"type\":\"queue-operation\",\"operation\":\"enqueue\",\"content\":",
                "\"<task-notification> <task-id>ba0oqdl4n</task-id> <status>completed</status>\"}\n",
            ),
        )
        .unwrap();
        let open = ["ba0oqdl4n".to_string(), "b2yq0fk64".to_string()];
        let ended = super::ended_tasks(uuid::Uuid::new_v4(), &dir, Some(&file), &open);
        assert_eq!(ended, vec!["ba0oqdl4n".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The delete guard: a remnant with only headers goes, a file with anything
    /// said in it stays, whatever the caller believed.
    #[test]
    fn delete_transcript_refuses_a_file_that_holds_a_conversation() {
        let dir = std::env::temp_dir().join(format!("orchd-delete-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let talked = dir.join("talked.jsonl");
        let empty = dir.join("empty.jsonl");
        std::fs::write(
            &talked,
            "{\"type\":\"mode\"}\n{\"type\":\"user\",\"message\":{}}\n",
        )
        .unwrap();
        std::fs::write(
            &empty,
            "{\"type\":\"mode\"}\n{\"type\":\"permission-mode\"}\n",
        )
        .unwrap();

        assert!(!delete_transcript(
            uuid::Uuid::new_v4(),
            &dir,
            Some(&talked)
        ));
        assert!(talked.exists(), "a conversation is never deleted");
        assert!(delete_transcript(uuid::Uuid::new_v4(), &dir, Some(&empty)));
        assert!(!empty.exists(), "a headers-only remnant still goes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What Claude Code said did not resume is read off its own lines, once each,
    /// and only since the agent last spoke.
    #[test]
    fn what_did_not_resume_is_read_since_the_agent_last_spoke() {
        let info = |what: &str| {
            format!(
                r#"{{"type":"system","subtype":"informational","content":"{what} didn't resume: it couldn't restart in this session."}}"#
            )
        };
        let text = [
            "a torn first line".to_string(),
            info("Old monitor"),
            r#"{"type":"assistant","message":{}}"#.to_string(),
            info("Artifact comment monitor for https://claude.ai/artifact/X"),
            info("Artifact comment monitor for https://claude.ai/artifact/X"),
            r#"{"type":"user","message":{"content":"continue"}}"#.to_string(),
        ]
        .join("\n");
        assert_eq!(
            super::not_resumed_in(&text),
            ["Artifact comment monitor for https://claude.ai/artifact/X"]
        );
    }

    /// The next start `SIGTERM`s what a record's pid names, so a pid may only
    /// reach that start from a record that was live — and a restore must not carry
    /// one forward, or every later persist writes it back until the number is
    /// somebody else's. A live `sleep` stands in for the unrelated process that
    /// inherited the number.
    #[test]
    fn only_a_live_record_s_pid_is_reaped_and_a_restore_drops_it() {
        use super::*;

        let mut bystander = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawning sleep");
        let mut r = SessionRecord::of(&Session::new(
            uuid::Uuid::new_v4(),
            MAIN.to_string(),
            PathBuf::from("/tmp"),
            None,
        ));
        r.pid = Some(bystander.id());
        r.was_live = false;

        assert!(
            r.clone().restore().pid.is_none(),
            "a restored session must not keep a dead daemon's pid"
        );
        assert_eq!(reap_orphans(std::slice::from_ref(&r)), 0);
        assert!(
            bystander.try_wait().expect("polling sleep").is_none(),
            "a record that was not live must not reach the process its pid now names"
        );

        r.was_live = true;
        assert_eq!(reap_orphans(std::slice::from_ref(&r)), 1);
        let _ = bystander.kill();
        let _ = bystander.wait();
    }

    /// An `automation.json` written while `Exhausted` existed still loads: the
    /// running record survives, and the ones nothing reads any more are dropped
    /// rather than failing the file — which would move it aside, live run and all.
    #[test]
    fn an_old_automation_file_with_exhausted_records_still_loads() {
        let session = uuid::Uuid::new_v4();
        let raw = format!(
            r#"{{"by_pr":{{
                "7":{{"state":"running","session":"{session}",
                      "started":{{"secs_since_epoch":1,"nanos_since_epoch":0}}}},
                "8":{{"state":"exhausted","at_head":"abc",
                      "at":{{"secs_since_epoch":1,"nanos_since_epoch":0}}}},
                "9":{{"state":"exhausted","at_head":null,
                      "at":{{"secs_since_epoch":1,"nanos_since_epoch":0}}}}
            }}}}"#
        );
        let store = automation_from(serde_json::from_str(&raw).expect("the file parses"));
        assert!(matches!(
            store.get(7),
            Some(crate::model::PrAutomation::Running { session: s, .. }) if *s == session
        ));
        assert!(store.get(8).is_none() && store.get(9).is_none());
    }

    /// **A corrupt store must not be overwritten by the default it degrades to.**
    /// `load_json` warned and handed back `T::default()`, and the next `save_*`
    /// wrote that over the only copy — for `sessions.json`, every record of every
    /// conversation, moments after the one line that said anything was wrong.
    #[test]
    fn an_unparseable_store_is_moved_aside_rather_than_lost() {
        let dir = std::env::temp_dir().join(format!(
            "orchd-corrupt-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sessions.json");
        std::fs::write(&file, "{ this is not json").unwrap();

        // Reads as the default, so the daemon still boots...
        let out: Vec<u32> = load_json(Ok(file.clone()));
        assert!(out.is_empty(), "a corrupt store degrades to the default");

        // ...and the bytes are still there under a name that says what they are.
        let aside = dir.join("sessions.json.corrupt");
        assert!(aside.exists(), "the unparseable file was not kept");
        assert_eq!(
            std::fs::read_to_string(&aside).unwrap(),
            "{ this is not json",
            "kept verbatim, so it can be repaired by hand"
        );
        assert!(!file.exists(), "it was moved, not copied");

        // And a write now cannot clobber it: the name it lands on is the original.
        save_json(&file, &vec![1u32, 2]).unwrap();
        assert!(aside.exists(), "the rescued copy survived the next write");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two writers of one store used to share `<name>.json.tmp`: both wrote it, the
    /// first rename took it away, and the second failed `ENOENT` — reported as a
    /// failed persist for a write with nothing wrong with it.
    #[test]
    fn concurrent_writes_do_not_share_a_scratch_file() {
        let dir = std::env::temp_dir().join(format!(
            "orchd-tmpname-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sessions.json");

        std::thread::scope(|scope| {
            for n in 0..8u32 {
                let file = file.clone();
                scope.spawn(move || {
                    for _ in 0..20 {
                        save_json(&file, &vec![n; 4]).expect("a write must not lose a race");
                    }
                });
            }
        });

        // Whoever wrote last, the file parses — never a torn or missing one.
        let raw = std::fs::read_to_string(&file).unwrap();
        let parsed: Vec<u32> = serde_json::from_str(&raw).expect("the store is intact");
        assert_eq!(parsed.len(), 4);
        // No scratch left behind.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "scratch files left behind: {leftovers:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
    use super::*;
    use std::path::Path;

    /// This one deletes durable records, so the line between "nothing to return
    /// to" and "a resume offer" has to be exact in both directions.
    #[test]
    fn pruning_drops_only_the_records_with_nothing_behind_them() {
        let dir = std::env::temp_dir().join(format!(
            "orchd-prune-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let record = |name: &str, transcript: Option<PathBuf>, archived: Option<PathBuf>| {
            SessionRecord {
                id: uuid::Uuid::new_v4(),
                workspace: name.to_string(),
                // A cwd with no transcript directory of its own, so only the paths
                // set explicitly below can make a record worth keeping.
                cwd: dir.clone(),
                kind: OnDiskKind::Interactive,
                title: None,
                name: None,
                transcript_path: transcript,
                archived_transcript: archived,
                transcript_archived: false,
                recovery: None,
                created_at: SystemTime::now(),
                pid: None,
                was_live: false,
                asleep: false,
                killed: None,
                forked_from: None,
                pr: None,
                branches: Vec::new(),
                prs: Vec::new(),
                prs_unlinked: Vec::new(),
                interrupted: false,
                left_kinds: Vec::new(),
                shell_lost: false,
                had_a_turn: false,
                branch: None,
                arrival_notice: None,
                spawned_by: None,
                rename_grants: Vec::new(),
                spawn_cut_worktree: false,
                launch: Default::default(),
                agent: crate::agent::Agent::Claude,
                agent_session_id: None,
                told_overlaps: Default::default(),
                told_upstream: Vec::new(),
                sent: Vec::new(),
            }
        };

        // A real conversation: the file holds a user turn, so `prune_ghosts` repairs
        // `had_a_turn` from disk and keeps it even though the record predates the bit.
        let real = dir.join("real.jsonl");
        std::fs::write(&real, "{\"type\":\"user\",\"message\":\"hi\"}\n").unwrap();
        // A headers-only file: a session opened and never typed into. This is the
        // ghost the `had_a_turn` sweep exists to drop — the old file-exists check
        // kept it, and it resumed into an instant exit.
        let headers = dir.join("headers.jsonl");
        std::fs::write(&headers, "{\"type\":\"summary\"}\n").unwrap();
        let archived_copy = dir.join("archived.jsonl");
        std::fs::write(&archived_copy, "{}\n").unwrap();

        let records = vec![
            record("real-conversation", Some(real.clone()), None),
            // The bit already set, no file needed: a record written since the field
            // existed carries its own answer.
            SessionRecord {
                had_a_turn: true,
                ..record("had-a-turn", None, None)
            },
            // A live session that had a turn survives — `was_live` alone is not why,
            // its conversation is.
            SessionRecord {
                was_live: true,
                had_a_turn: true,
                ..record("was-live-real", None, None)
            },
            // The archive is the *other* place a conversation can be: teardown
            // copies it out and the original may be pruned by Claude Code.
            record("has-archived-copy", None, Some(archived_copy.clone())),
            // A file, but no turn in it — dropped now, kept before.
            record("headers-only", Some(headers.clone()), None),
            // Recorded paths that no longer resolve are the same as none.
            record(
                "dangling-paths",
                Some(dir.join("gone.jsonl")),
                Some(dir.join("gone2.jsonl")),
            ),
            record("ghost", None, None),
            // Live at the crash but never a turn: `auto_resume` refuses it (a resume
            // would exit instantly), so keeping it only makes an `Archived,
            // has_transcript=false` row that `isConversation` hides — an invisible
            // ghost. Dropped, precisely because `was_live` no longer outranks the
            // turn check.
            SessionRecord {
                was_live: true,
                ..record("was-live-turnless", None, None)
            },
        ];

        let (kept, dropped) = prune_ghosts(records);
        let names: Vec<&str> = kept.iter().map(|r| r.workspace.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "real-conversation",
                "had-a-turn",
                "was-live-real",
                "has-archived-copy"
            ]
        );
        assert_eq!(
            dropped, 4,
            "headers-only, dangling, the pure ghost, and the turnless was_live ghost"
        );
        // The repair is written back, so the survivor stops being re-derived from
        // the file on every start.
        assert!(
            kept.iter()
                .find(|r| r.workspace == "real-conversation")
                .unwrap()
                .had_a_turn
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rename_beats_the_ai_title_wherever_it_sits() {
        // The shape a `/rename` leaves: the custom title early and re-written, an
        // ai-title after it that Claude Code generated on its own.
        let dir = std::env::temp_dir().join(format!("orchd-rename-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.jsonl");
        std::fs::write(
            &file,
            concat!(
                r#"{"type":"user","message":"hi"}"#,
                "\n",
                r#"{"type":"custom-title","customTitle":"first name"}"#,
                "\n",
                r#"{"type":"custom-title","customTitle":"the name I typed"}"#,
                "\n",
                r#"{"type":"ai-title","aiTitle":"What the model thought"}"#,
                "\n",
            ),
        )
        .unwrap();

        let got = ai_title(uuid::Uuid::new_v4(), Path::new("/nonexistent"), Some(&file));
        assert_eq!(got.as_deref(), Some("the name I typed"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rename_with_its_agent_name_beats_the_ai_title() {
        // The shape a `/rename` leaves since Claude Code addresses sessions by
        // name: the custom title and an agent-name of the same text, after the
        // ai-title it generated on its own.
        let dir = std::env::temp_dir().join(format!("orchd-agentname-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.jsonl");
        std::fs::write(
            &file,
            concat!(
                r#"{"type":"user","message":"hi"}"#,
                "\n",
                r#"{"type":"ai-title","aiTitle":"Session IDs and ListAgents"}"#,
                "\n",
                r#"{"type":"custom-title","customTitle":"claude-identifiers"}"#,
                "\n",
                r#"{"type":"agent-name","agentName":"claude-identifiers"}"#,
                "\n",
            ),
        )
        .unwrap();
        let got = ai_title(uuid::Uuid::new_v4(), Path::new("/nonexistent"), Some(&file));
        assert_eq!(got.as_deref(), Some("claude-identifiers"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_registry_names_the_session_and_the_newest_entry_wins() {
        let dir = std::env::temp_dir().join(format!("orchd-registry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let id = uuid::Uuid::new_v4();
        // A dead process's entry for the same conversation, left behind.
        std::fs::write(
            dir.join("100.json"),
            format!(r#"{{"pid":100,"sessionId":"{id}","name":"old name","updatedAt":1}}"#),
        )
        .unwrap();
        std::fs::write(
            dir.join("200.json"),
            format!(r#"{{"pid":200,"sessionId":"{id}","name":"claude-identifiers","nameSource":"user","updatedAt":2}}"#),
        )
        .unwrap();
        // Another session, and the key file beside each entry.
        std::fs::write(
            dir.join("300.json"),
            format!(
                r#"{{"pid":300,"sessionId":"{}","name":"someone else","updatedAt":3}}"#,
                uuid::Uuid::new_v4()
            ),
        )
        .unwrap();
        std::fs::write(dir.join("200.abc.key"), id.to_string()).unwrap();

        assert_eq!(
            registered_name_in(&dir, id).as_deref(),
            Some("claude-identifiers")
        );
        assert_eq!(registered_name_in(&dir, uuid::Uuid::new_v4()), None);
        assert_eq!(registered_name_in(&dir.join("missing"), id), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_last_ai_title_in_the_transcript_wins() {
        // Claude Code re-writes the entry on every append, so the file holds the
        // whole history of what it has called this conversation. The newest one
        // is the one that describes what is in the pane now.
        let dir = std::env::temp_dir().join(format!("orchd-title-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.jsonl");
        std::fs::write(
            &file,
            concat!(
                r#"{"type":"user","message":"hi"}"#,
                "\n",
                r#"{"type":"ai-title","aiTitle":"First guess"}"#,
                "\n",
                r#"{"type":"assistant","message":"ok"}"#,
                "\n",
                r#"{"type":"ai-title","aiTitle":"Fix Ctrl+P not showing all filled pages"}"#,
                "\n",
            ),
        )
        .unwrap();

        let got = ai_title(uuid::Uuid::new_v4(), Path::new("/nonexistent"), Some(&file));
        assert_eq!(
            got.as_deref(),
            Some("Fix Ctrl+P not showing all filled pages")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Codex rollout: what you typed and what it answered are found, the context
    /// Codex injects ahead of your first turn and a command's output are not, and
    /// the file counts as a conversation from its first turn.
    #[test]
    fn a_codex_rollout_is_searched_for_what_was_said() {
        let dir = std::env::temp_dir().join(format!("orchd-cxsearch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let id = uuid::Uuid::new_v4();
        let rollout = dir.join(format!("rollout-2026-10-12T15-06-29-{id}.jsonl"));
        std::fs::write(
            &rollout,
            concat!(
                r#"{"type":"session_meta","payload":{"cwd":"/repo/swap"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"task_started"}}"#,
                "\n",
                r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n<cwd>/repo/swap</cwd>"}]}}"#,
                "\n",
                r#"{"type":"response_item","payload":{"type":"function_call_output","output":"git rebase failed"}}"#,
                "\n",
                r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"please Rebase onto develop"}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        assert_eq!(super::first_spoken_match(&rollout, "swap"), None);
        assert!(super::first_spoken_match(&rollout, "rebase")
            .unwrap()
            .contains("Rebase onto develop"));
        assert!(super::has_conversation(id, &dir, Some(&rollout)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An Antigravity transcript with a prompt in it is a conversation. Read as Claude
    /// Code's it was empty, and an empty session is forgotten when it ends, with its
    /// transcript.
    #[test]
    fn an_agy_transcript_is_a_conversation_once_something_was_asked() {
        let dir = std::env::temp_dir().join(format!("orchd-agy-{}", std::process::id()));
        let id = uuid::Uuid::new_v4();
        let logs = dir.join(format!("brain/{id}/.system_generated/logs"));
        std::fs::create_dir_all(&logs).unwrap();
        let path = logs.join("transcript_full.jsonl");
        std::fs::write(&path, "").unwrap();
        assert!(!super::has_conversation(id, &dir, Some(&path)));
        std::fs::write(
            &path,
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"hi"}"#,
        )
        .unwrap();
        assert!(super::has_conversation(id, &dir, Some(&path)));
        assert!(super::holds_a_conversation(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A real `session_meta` is longer than the window a first turn is looked
    /// for in** (~19KB of base instructions), so the turn has to be looked for
    /// after it. Read from the top, every Codex conversation read as empty, and a
    /// restart replaced it with a fresh one.
    #[test]
    fn a_codex_turn_behind_a_long_session_meta_is_a_conversation() {
        let dir = std::env::temp_dir().join(format!("orchd-cxmeta-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let id = uuid::Uuid::new_v4();
        let rollout = dir.join(format!("rollout-2026-10-13T10-10-02-{id}.jsonl"));
        let meta = serde_json::json!({
            "type": "session_meta",
            "payload": { "cwd": "/repo", "base_instructions": "x".repeat(20 * 1024) },
        });
        std::fs::write(
            &rollout,
            format!(
                "{meta}\n{}\n",
                r#"{"type":"event_msg","payload":{"type":"task_started"}}"#
            ),
        )
        .unwrap();
        assert!(super::has_conversation(id, &dir, Some(&rollout)));

        // And behind the ~2.2KB event each settings change writes before a turn,
        // which pushed it out of any window counted from the top.
        let setting = serde_json::json!({
            "type": "event_msg",
            "payload": { "type": "thread_settings_applied", "settings": "y".repeat(2200) },
        });
        std::fs::write(
            &rollout,
            format!(
                "{meta}\n{}{}\n",
                format!("{setting}\n").repeat(6),
                r#"{"type":"event_msg","payload":{"type":"task_started"}}"#
            ),
        )
        .unwrap();
        assert!(super::has_conversation(id, &dir, Some(&rollout)));

        std::fs::write(&rollout, format!("{meta}\n")).unwrap();
        assert!(
            !super::has_conversation(id, &dir, Some(&rollout)),
            "no turn yet is still no conversation"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **The whole reason the archive search is not a grep.** Measured on the
    /// machine this was written on: `rebase` appears in 215 of 286 transcripts
    /// when tool output counts, and in a handful when only the turns do.
    #[test]
    fn a_transcript_search_reads_what_was_said_and_not_what_a_tool_printed() {
        let dir = std::env::temp_dir().join(format!("orchd-arcsearch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let printed = dir.join("printed.jsonl");
        std::fs::write(
            &printed,
            concat!(
                r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"error: cannot rebase onto develop"}]}}"#,
                "\n",
                r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","name":"Bash","input":{"command":"git rebase"}}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        assert_eq!(super::first_spoken_match(&printed, "rebase"), None);

        let said = dir.join("said.jsonl");
        std::fs::write(
            &said,
            concat!(
                r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"rebase rebase rebase"}]}}"#,
                "\n",
                r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"can you Rebase this onto develop first"}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        let hit = super::first_spoken_match(&said, "rebase").unwrap();
        // Case-insensitive, and it hands back the turn rather than the word.
        assert!(hit.contains("Rebase this onto develop"), "{hit}");
        assert_eq!(
            super::first_spoken_hit(&said, "rebase").map(|(who, _)| who),
            Some("you"),
            "a user turn is yours"
        );
        let answered = dir.join("answered.jsonl");
        std::fs::write(
            &answered,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"I will rebase it now"}]}}"#,
        )
        .unwrap();
        assert_eq!(
            super::first_spoken_hit(&answered, "rebase").map(|(who, _)| who),
            Some("agent"),
            "and an assistant turn is the agent's"
        );

        // A plain-string `content` is the other shape Claude Code writes.
        let plain = dir.join("plain.jsonl");
        std::fs::write(
            &plain,
            concat!(
                r#"{"type":"user","message":{"role":"user","content":"the swap took the branch with it"}}"#,
                "\n",
            ),
        )
        .unwrap();
        assert!(super::first_spoken_match(&plain, "swap")
            .unwrap()
            .contains("the swap took the branch"));

        // A conversation about something else is the ordinary answer, and so is a
        // transcript that is not there at all.
        assert_eq!(super::first_spoken_match(&plain, "rebase"), None);
        assert_eq!(
            super::first_spoken_match(&dir.join("gone.jsonl"), "rebase"),
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A record past [`SEARCH_RECORD_MAX`] is a tool result, whatever it claims to
    /// be, and reading it is what the size skip exists to avoid.
    #[test]
    fn a_record_too_big_to_be_a_turn_is_skipped() {
        let dir = std::env::temp_dir().join(format!("orchd-arcbig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("big.jsonl");
        let padding = "x".repeat(super::SEARCH_RECORD_MAX);
        std::fs::write(
            &file,
            format!(
                r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"text","text":"rebase {padding}"}}]}}}}"#
            ) + "\n",
        )
        .unwrap();
        assert_eq!(super::first_spoken_match(&file, "rebase"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The line the swap's carry closes a live session on, so it has to hold in
    /// both directions.
    #[test]
    fn a_transcript_of_headers_is_not_yet_a_conversation() {
        let dir = std::env::temp_dir().join(format!("orchd-conv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let id = uuid::Uuid::new_v4();
        let nowhere = Path::new("/nonexistent");

        // A session that spawned and was never typed into: the file exists, and
        // `--resume` on it still answers "no conversation found".
        let headers = dir.join("headers.jsonl");
        std::fs::write(
            &headers,
            concat!(
                r#"{"type":"mode","mode":"default"}"#,
                "\n",
                r#"{"type":"permission-mode","permissionMode":"default"}"#,
                "\n",
                r#"{"type":"ai-title","aiTitle":"worktree-x"}"#,
                "\n",
            ),
        )
        .unwrap();
        assert!(
            transcript_exists(id, nowhere, Some(&headers)),
            "the file is there"
        );
        assert!(
            !has_conversation(id, nowhere, Some(&headers)),
            "but nothing has been said in it"
        );

        // One turn is enough, and stays enough however much tool output buries it.
        // This is the case a tail read gets wrong: 128KB of the end of this file
        // holds no `user` line, so tailing would refuse a real conversation.
        let buried = dir.join("buried.jsonl");
        let mut text = String::from("{\"type\":\"user\",\"message\":\"hi\"}\n");
        while text.len() < 300 * 1024 {
            text.push_str(r#"{"type":"assistant","message":"tool output"}"#);
            text.push('\n');
        }
        std::fs::write(&buried, &text).unwrap();
        assert!(has_conversation(id, nowhere, Some(&buried)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The `--worktree` case: the record names a directory Claude Code never
    /// wrote to, and the file is under the checkout the session started in.
    #[test]
    fn a_transcript_is_found_by_id_when_both_recorded_paths_are_wrong() {
        let home = std::env::temp_dir().join(format!("orchd-find-{}", std::process::id()));
        let real = home.join(".claude/projects/-home-dev-repo");
        std::fs::create_dir_all(&real).unwrap();
        let id = uuid::Uuid::new_v4();
        std::fs::write(real.join(format!("{id}.jsonl")), "{}\n").unwrap();
        std::env::set_var("HOME", &home);

        // Neither cheap answer can see it: the recorded path names a worktree that
        // was never written to, and so does the cwd.
        let wrong = home.join(".claude/projects/-home-dev-repo--claude-worktrees-x");
        assert!(transcript_file(
            id,
            Path::new("/home/dev/repo/.claude/worktrees/x"),
            Some(&wrong.join(format!("{id}.jsonl")))
        )
        .is_none());

        let found = find_transcript(id).expect("found by id");
        assert!(
            found.ends_with(format!("-home-dev-repo/{id}.jsonl")),
            "{found:?}"
        );

        // And that is what `pin_transcript` records, so the session stops
        // reporting no transcript and stays in the archive. Asserted here rather
        // than in a test of its own: `find_transcript` reads `$HOME`, which is
        // process-wide, and a second test setting it races this one.
        let cwd = Path::new("/home/dev/repo/.claude/worktrees/x");
        let mut recorded = Some(wrong.join(format!("{id}.jsonl")));
        pin_transcript(id, cwd, &mut recorded);
        assert!(transcript_exists(id, cwd, recorded.as_deref()));

        // A path that is already right is left alone, so the scan is not paid for
        // on every call.
        let pinned = recorded.clone();
        pin_transcript(id, cwd, &mut recorded);
        assert_eq!(recorded, pinned);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_transcript_without_a_title_is_not_an_error() {
        // The entry only appears after the first exchange, and the format is
        // Claude Code's own. No title means the rail keeps the workspace name.
        let dir = std::env::temp_dir().join(format!("orchd-notitle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.jsonl");
        std::fs::write(&file, "{\"type\":\"user\",\"message\":\"hi\"}\n").unwrap();

        assert!(ai_title(uuid::Uuid::new_v4(), Path::new("/nonexistent"), Some(&file)).is_none());
        assert!(ai_title(uuid::Uuid::new_v4(), Path::new("/nonexistent"), None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A relocated session's transcript is re-filed under the tree it now runs in.
    ///
    /// A move rather than a copy, deliberately: two files under one id is the state
    /// where `find_transcript` can answer with the stale one, and the swap would
    /// leave a conversation appearing to live in both trees at once.
    /// The shapes are copied from real transcripts, because the whole value of
    /// this reader is that it agrees with what Claude Code actually writes.
    #[test]
    fn the_last_worktree_state_record_is_the_pin() {
        let dir = std::env::temp_dir().join(format!("orchd-pin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("pin.jsonl");
        let id = uuid::Uuid::new_v4();

        // Nothing to say: not every conversation was ever in a worktree.
        std::fs::write(&f, "{\"type\":\"user\"}\n").unwrap();
        assert_eq!(worktree_pin(&f), None);

        // Isolated, re-appended every turn — the many-records case.
        let pinned = format!(
            "{{\"type\":\"worktree-state\",\"worktreeSession\":{{\"originalCwd\":\"/repo\",\
             \"preEnterOriginalCwd\":\"/repo\",\"worktreePath\":\"/repo/.claude/worktrees/wt\",\
             \"worktreeName\":\"wt\",\"sessionId\":\"{id}\",\"hookBased\":true}},\
             \"sessionId\":\"{id}\"}}\n"
        );
        std::fs::write(&f, format!("{{\"type\":\"user\"}}\n{pinned}{pinned}")).unwrap();
        assert_eq!(
            worktree_pin(&f).as_deref(),
            Some(std::path::Path::new("/repo/.claude/worktrees/wt"))
        );

        // And let go again. The last record wins, which is the point: an earlier
        // pin followed by a cleared one means "not isolated", and reading only the
        // first would have this exactly backwards.
        clear_worktree_pin(id, std::path::Path::new("/repo"), &f).unwrap();
        assert_eq!(worktree_pin(&f), None, "a cleared pin must read as no pin");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What we append has to be what Claude Code reads, so the record is checked
    /// field by field rather than by "it round-trips through our own reader".
    #[test]
    fn clearing_writes_the_two_records_claude_code_writes() {
        let dir = std::env::temp_dir().join(format!("orchd-clear-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("clear.jsonl");
        let id = uuid::Uuid::new_v4();
        std::fs::write(&f, "").unwrap();

        clear_worktree_pin(id, std::path::Path::new("/repo"), &f).unwrap();

        let text = std::fs::read_to_string(&f).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "two records, one line each");

        let a: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(a["type"], "relocated");
        assert_eq!(a["relocatedCwd"], "/repo");
        assert_eq!(a["sessionId"], id.to_string());

        let b: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(b["type"], "worktree-state");
        assert!(b["worktreeSession"].is_null(), "null is what releases it");
        assert_eq!(b["sessionId"], id.to_string());

        // Appended, never rewritten: the file is a conversation's own history and
        // the daemon has no business editing what is already in it.
        let before = text.clone();
        clear_worktree_pin(id, std::path::Path::new("/repo"), &f).unwrap();
        assert!(
            std::fs::read_to_string(&f).unwrap().starts_with(&before),
            "clearing twice must append, not rewrite"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_relocated_transcript_moves_rather_than_being_copied() {
        let root = std::env::temp_dir().join(format!("orchd-move-{}", std::process::id()));
        let (from, to) = (root.join("slug-worktree"), root.join("slug-main"));
        std::fs::create_dir_all(&from).unwrap();
        let id = uuid::Uuid::new_v4();
        let src = from.join(format!("{id}.jsonl"));
        std::fs::write(&src, "{\"type\":\"user\",\"message\":\"hi\"}\n").unwrap();

        // The destination slug does not exist yet: main's own directory is only
        // created when something is filed under it.
        let dest = to.join(format!("{id}.jsonl"));
        assert_eq!(relocate_file(&src, &dest).unwrap(), dest);
        assert!(dest.exists(), "the transcript arrived");
        assert!(!src.exists(), "and did not stay behind");
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            "{\"type\":\"user\",\"message\":\"hi\"}\n"
        );

        // Idempotent, because a session resumed in the tree it was already in asks
        // for a move to where it already is.
        assert_eq!(relocate_file(&dest, &dest).unwrap(), dest);
        assert!(dest.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A session that never had a turn has no file, and that is not a failure —
    /// it is the ordinary case for a pane opened and swapped away from.
    #[test]
    fn moving_a_transcript_that_does_not_exist_is_not_an_error() {
        let id = uuid::Uuid::new_v4();
        let moved = move_transcript(id, Path::new("/nonexistent/a"), Path::new("/nonexistent/b"));
        assert!(matches!(moved, Ok(None)), "{moved:?}");
    }

    /// A rename is durable or it is decoration: the field goes through
    /// `sessions.json` on every `notify`, and a `restore` that forgot it would put
    /// Claude Code's own ai-title back on the row at the next launch with nothing
    /// failing. Asserted here because the round-trip test beside it checks fields
    /// one by one, so a new one is only covered once it is named.
    #[test]
    fn a_name_you_gave_a_session_survives_the_record() {
        let mut s = crate::model::Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            std::path::Path::new("/tmp").to_path_buf(),
            None,
        );
        s.title = Some("Generated conversation name".into());
        s.name = Some("the swap bug".into());

        let back = SessionRecord::of(&s).restore();
        assert_eq!(back.name.as_deref(), Some("the swap bug"));
        // Both are kept: the ai-title is what the row goes back to when the name
        // is cleared, so overwriting it with the name would be a one-way door.
        assert_eq!(back.title.as_deref(), Some("Generated conversation name"));
        assert_eq!(back.label(), Some("the swap bug"));

        // A record written before the field existed loads unnamed, and the row
        // reads as whatever Claude Code called it.
        let old: SessionRecord = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::new_v4(),
            "workspace": "wt",
            "cwd": "/tmp",
            "kind": { "kind": "interactive" },
            "title": "Generated conversation name",
            "transcript_path": null,
            "archived_transcript": null,
            "recovery": null,
            "created_at": { "secs_since_epoch": 0, "nanos_since_epoch": 0 },
            "pid": null,
        }))
        .expect("a record from before the rename still loads");
        let back = old.restore();
        assert_eq!(back.name, None);
        assert_eq!(back.label(), Some("Generated conversation name"));
    }

    /// The PR survives the record, or the archive loses it at the next launch:
    /// the poll only answers for open PRs, so nothing would write it back.
    #[test]
    fn the_pr_a_conversation_was_about_survives_the_record() {
        let mut s = crate::model::Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            std::path::Path::new("/tmp").to_path_buf(),
            None,
        );
        s.pr = Some(41);
        assert_eq!(SessionRecord::of(&s).restore().pr, Some(41));

        // A record written before the field existed loads with no PR.
        let old: SessionRecord = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::new_v4(),
            "workspace": "wt",
            "cwd": "/tmp",
            "kind": { "kind": "interactive" },
            "title": null,
            "transcript_path": null,
            "archived_transcript": null,
            "recovery": null,
            "created_at": { "secs_since_epoch": 0, "nanos_since_epoch": 0 },
            "pid": null,
        }))
        .expect("a record from before the field still loads");
        assert_eq!(old.restore().pr, None);
    }

    /// What a session was told survives the record, through JSON as it is
    /// written, so a restart neither tells it again nor shows a card that says it
    /// still will be.
    #[test]
    fn what_a_session_was_told_survives_the_record() {
        let mut s = crate::model::Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            std::path::Path::new("/tmp").to_path_buf(),
            None,
        );
        s.told_overlaps
            .insert(("src/a.rs".into(), "other".into(), true));
        s.told_upstream = vec!["src/b.rs".into()];
        let json = serde_json::to_value(SessionRecord::of(&s)).expect("serialises");
        let back = serde_json::from_value::<SessionRecord>(json)
            .expect("loads")
            .restore();
        assert_eq!(back.told_overlaps, s.told_overlaps);
        assert_eq!(back.told_upstream, s.told_upstream);
    }

    /// A restart brings a session back in its recorded *directory*, so the branch
    /// has to come back beside it or nothing can tell that the directory now holds
    /// somebody else's work. The notice rides along for the same reason: a
    /// conversation moved while it was not running is told when auto-resume starts
    /// it again, which may be days later.
    #[test]
    fn the_branch_and_an_undelivered_notice_survive_the_record() {
        let mut s = crate::model::Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            std::path::Path::new("/tmp").to_path_buf(),
            None,
        );
        s.branch = Some("feature/a".into());
        s.arrival_notice = Some("you were moved".into());

        let back = SessionRecord::of(&s).restore();
        assert_eq!(back.branch.as_deref(), Some("feature/a"));
        assert_eq!(back.arrival_notice.as_deref(), Some("you were moved"));

        // A record written before either field existed loads as "nothing known",
        // and an unknown branch travels nowhere.
        let old: SessionRecord = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::new_v4(),
            "workspace": "wt",
            "cwd": "/tmp",
            "kind": { "kind": "interactive" },
            "title": null,
            "transcript_path": null,
            "archived_transcript": null,
            "recovery": null,
            "created_at": { "secs_since_epoch": 0, "nanos_since_epoch": 0 },
            "pid": null,
        }))
        .unwrap();
        assert_eq!(old.branch, None);
        assert_eq!(old.arrival_notice, None);
    }

    /// Without this the flag dies with the daemon, and every session comes back
    /// looking equally unfinished — which is the bug it exists to fix.
    #[test]
    fn an_interrupted_turn_survives_the_record() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            Path::new("/tmp").to_path_buf(),
            None,
        );
        s.set_state(State::Working);
        assert!(SessionRecord::of(&s).restore().interrupted);
        // What the work cut off was survives with it, for Continue to name.
        s.left_kinds = vec!["workflow".into()];
        assert_eq!(SessionRecord::of(&s).restore().left_kinds, ["workflow"]);

        s.set_state(State::YourTurn {
            since: std::time::SystemTime::now(),
            reason: TurnReason::TurnComplete,
        });
        assert!(!SessionRecord::of(&s).restore().interrupted);
    }

    /// A finished turn that was waiting on a background shell is owed a Continue
    /// after the restart that killed it, until the next turn. A session that was
    /// already closed had nothing running to lose.
    #[test]
    fn a_shell_the_restart_killed_survives_the_record() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            Path::new("/tmp").to_path_buf(),
            None,
        );
        s.set_state(State::Working);
        s.set_state(State::YourTurn {
            since: std::time::SystemTime::now(),
            reason: TurnReason::TurnComplete,
        });
        assert!(!SessionRecord::of(&s).restore().owes_a_continue());

        s.background_shell = true;
        let mut back = SessionRecord::of(&s).restore();
        assert!(back.shell_lost && !back.interrupted);
        assert!(back.owes_a_continue());
        assert!(
            SessionRecord::of(&back).restore().shell_lost,
            "a second restart before the resume keeps it"
        );
        back.set_state(State::Working);
        assert!(!back.shell_lost, "the next turn settles it");

        s.set_state(State::Exited);
        assert!(!SessionRecord::of(&s).restore().shell_lost);
    }

    /// The bit that separates an empty pane from a conversation: set on the first
    /// `Working`, never cleared, and carried across a restart so the archive does
    /// not have to re-read every transcript to tell them apart.
    #[test]
    fn had_a_turn_latches_on_the_first_working_and_survives_the_record() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            Path::new("/tmp").to_path_buf(),
            None,
        );
        assert!(!s.had_a_turn, "a fresh session has had none");

        s.set_state(State::Working);
        assert!(s.had_a_turn, "a turn started");
        assert!(
            SessionRecord::of(&s).restore().had_a_turn,
            "and survives the record"
        );

        // Finishing the turn does not un-set it: the question is whether one ever
        // happened, not whether one is happening now.
        s.set_state(State::YourTurn {
            since: std::time::SystemTime::now(),
            reason: TurnReason::TurnComplete,
        });
        assert!(s.had_a_turn);
    }

    #[test]
    fn a_restored_session_is_archived_never_live() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            Path::new("/tmp").to_path_buf(),
            None,
        );
        s.had_a_turn = true;
        let restored = SessionRecord::of(&s).restore();
        assert!(matches!(
            restored.state,
            State::Archived { resumable: true }
        ));
        assert!(!restored.state.is_live());
    }

    /// The archive used to promise a resume for every session it touched, so a pane
    /// opened and never typed into came back offering to continue a conversation
    /// that does not exist — `--resume` finds a headers-only transcript and exits.
    #[test]
    fn a_turnless_session_restores_as_unresumable() {
        let s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            Path::new("/tmp").to_path_buf(),
            None,
        );
        assert!(!s.had_a_turn);
        let restored = SessionRecord::of(&s).restore();
        assert!(matches!(
            restored.state,
            State::Archived { resumable: false }
        ));
    }

    /// A Codex conversation is resumed by the id Codex chose, so one whose id was
    /// never learned has nothing to resume — a fork nobody typed into is the shape
    /// that reached disk — and a restart must not start a blank one in its place.
    #[test]
    fn a_codex_session_without_its_own_id_is_not_a_conversation() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            Path::new("/nowhere-for-this-test").to_path_buf(),
            None,
        );
        s.agent = crate::agent::Agent::Codex;
        s.had_a_turn = true;
        assert!(!s.has_conversation() && !s.resumable());
        assert!(matches!(
            SessionRecord::of(&s).restore().state,
            State::Archived { resumable: false }
        ));
        let (kept, dropped) = prune_ghosts(vec![SessionRecord::of(&s)]);
        assert!(kept.is_empty() && dropped == 1, "nothing to come back to");

        s.agent_session_id = Some("019a0000-0000-7000-8000-000000000000".into());
        assert!(s.has_conversation() && s.resumable());
        let (kept, _) = prune_ghosts(vec![SessionRecord::of(&s)]);
        assert_eq!(kept.len(), 1, "an id it can resume by keeps it");
    }

    #[test]
    fn a_transcript_only_session_restores_as_unresumable() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "wt".into(),
            Path::new("/tmp").to_path_buf(),
            None,
        );
        s.had_a_turn = true;
        s.recovery = Some(ArchiveState::TranscriptOnly);
        let restored = SessionRecord::of(&s).restore();
        assert!(matches!(
            restored.state,
            State::Archived { resumable: false }
        ));
    }

    #[test]
    fn a_record_survives_a_round_trip() {
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "invoice".into(),
            Path::new("/repo/.claude/worktrees/invoice").to_path_buf(),
            Some(crate::model::Pass {
                pr: 4812,
                command: "fix-pr".into(),
            }),
        );
        s.transcript_archived = true;
        s.recovery = Some(ArchiveState::Recoverable {
            name: "invoice".into(),
            branch: "worktree-invoice".into(),
            head_sha: "abc123".into(),
        });
        let json = serde_json::to_string(&[SessionRecord::of(&s)]).unwrap();
        let back: Vec<SessionRecord> = serde_json::from_str(&json).unwrap();
        assert_eq!(back.len(), 1);
        let r = back.into_iter().next().unwrap();
        assert_eq!(r.id, s.id);
        assert!(r.transcript_archived);
        assert_eq!(
            r.kind.pass(),
            Some(crate::model::Pass {
                pr: 4812,
                command: "fix-pr".into()
            })
        );
        assert!(matches!(r.recovery, Some(ArchiveState::Recoverable { .. })));
    }

    /// A spawn you want to be rid of is exactly the kind that outlives the daemon
    /// that made it, so both halves of `orch kill`'s authorisation are persisted —
    /// and a record that never had them reads as "nobody spawned this", which
    /// refuses rather than allowing a restart to widen what the token reaches.
    #[test]
    fn who_spawned_a_session_and_whether_it_cut_the_tree_survive_a_restart() {
        let parent = uuid::Uuid::new_v4();
        let mut s = Session::new(
            uuid::Uuid::new_v4(),
            "fixer-a".into(),
            Path::new("/repo/.claude/worktrees/fixer-a").to_path_buf(),
            None,
        );
        s.spawned_by = Some(parent);
        s.rename_grants = vec![parent];
        s.spawn_cut_worktree = true;
        s.launch = crate::agent::Launch {
            model: Some("haiku".into()),
            effort: Some("low".into()),
        };
        let back = SessionRecord::of(&s).restore();
        assert_eq!(back.spawned_by, Some(parent));
        assert_eq!(back.rename_grants, [parent]);
        assert!(back.spawn_cut_worktree);
        assert_eq!(back.launch, s.launch, "and the model and effort it runs on");

        let old: SessionRecord = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::new_v4(),
            "workspace": "main",
            "cwd": "/repo",
            "kind": { "kind": "interactive" },
            "title": null,
            "transcript_path": null,
            "archived_transcript": null,
            "recovery": null,
            "created_at": { "secs_since_epoch": 0, "nanos_since_epoch": 0 },
            "pid": null,
        }))
        .expect("a record written before these fields still loads");
        assert_eq!(
            old.spawned_by, None,
            "nobody spawned it, so nobody may kill it"
        );
        assert!(!old.spawn_cut_worktree, "and no tree of ours to remove");
    }

    #[test]
    fn a_record_written_before_the_rename_still_loads() {
        // `Automation.skill` became `command` when the prompts were vendored
        // into `commands/`. Sessions already on disk say `skill`, and a daemon
        // that cannot read its own state file loses every archived session.
        let old = r#"{"kind":"automation","pr":4812,"skill":"fix-pr"}"#;
        let k: OnDiskKind = serde_json::from_str(old).unwrap();
        assert_eq!(
            k.pass(),
            Some(crate::model::Pass {
                pr: 4812,
                command: "fix-pr".into()
            })
        );
    }

    /// A pass this build no longer runs loads as a plain conversation, and says
    /// it is retired so auto-resume leaves it alone. The live ones do not.
    ///
    /// `review` was the overlay's retired pass and is a live one again, for a
    /// different run. A record of the old one was rewritten as a conversation by
    /// the first save of any build that retired it, so only a jump straight from a
    /// build that still had the overlay can meet one.
    #[test]
    fn a_retired_pass_loads_as_a_conversation() {
        for command in ["story", "triage", "resolve-run", "green"] {
            let k = OnDiskKind::Automation {
                pr: 7,
                command: command.into(),
            };
            assert!(k.is_retired(), "{command}");
            assert_eq!(k.pass(), None, "{command} must not come back as a pass");
        }
        for command in [
            crate::model::Pass::FIX_PR,
            crate::model::Pass::HANDLE_REVIEW,
            crate::model::Pass::REVIEW,
        ] {
            let k = OnDiskKind::Automation {
                pr: 7,
                command: command.into(),
            };
            assert!(!k.is_retired(), "{command}");
            assert_eq!(k.pass().map(|p| p.command).as_deref(), Some(command));
        }
    }

    /// What the archive may list from a directory the daemon does not own.
    ///
    /// Four files, one of which is a conversation. The other three are each a way
    /// this can go wrong: a session the daemon already has a row for would appear
    /// twice; a transcript with no turn in it resumes into "no conversation found"
    /// and an instant exit; and a file that is not named for a uuid is not a
    /// transcript at all.
    ///
    /// Against `external_in` rather than `external_conversations`, because the
    /// latter resolves `$HOME`, which is process-wide, so a test that sets it
    /// races every other test in this file.
    #[test]
    fn only_an_unknown_conversation_with_a_turn_in_it_is_listed() {
        // Keyed on a fresh uuid rather than on the pid: the cleanup below only runs
        // on the way out, so one failure used to leave four files behind that made
        // the next run with the same pid fail on the count.
        let dir = std::env::temp_dir().join(format!("orchd-external-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let turn = "{\"type\":\"user\",\"message\":\"hi\"}\n";

        let found = uuid::Uuid::new_v4();
        std::fs::write(
            dir.join(format!("{found}.jsonl")),
            format!(
                "{turn}{}\n{}\n",
                r#"{"type":"assistant","gitBranch":"feature/ring"}"#,
                r#"{"type":"ai-title","aiTitle":"Rename the pty ring buffer"}"#
            ),
        )
        .unwrap();

        let known = uuid::Uuid::new_v4();
        std::fs::write(dir.join(format!("{known}.jsonl")), turn).unwrap();

        let empty = uuid::Uuid::new_v4();
        std::fs::write(
            dir.join(format!("{empty}.jsonl")),
            format!(
                "{}\n",
                r#"{"type":"permission-mode","permissionMode":"default"}"#
            ),
        )
        .unwrap();

        std::fs::write(dir.join("notes.jsonl"), turn).unwrap();

        let ws = "main".to_string();
        let nowhere = Path::new("/nonexistent");
        let seen = std::collections::HashSet::from([known]);
        let got = external_in(&dir, &ws, nowhere, &seen, &[]);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].id, found);
        assert_eq!(got[0].workspace, ws);
        assert_eq!(got[0].title.as_deref(), Some("Rename the pty ring buffer"));
        // The branch the tree was on when it last spoke, which is what a resume
        // compares against to say the tree has been checked out for something else
        // since.
        assert_eq!(got[0].branch.as_deref(), Some("feature/ring"));

        /* The mtime cache, which is what keeps the poll off the disk: an entry whose
        file has not been written since is reused whole, without the 128KB tail read
        that produced its title. Proved by handing back a previous answer whose title
        is one the file does not contain: if it were re-read, the real title would
        win. */
        let stale = ExternalConversation {
            title: Some("what the last poll found".into()),
            ..got[0].clone()
        };
        let again = external_in(&dir, &ws, nowhere, &seen, &[stale]);
        assert_eq!(
            again[0].title.as_deref(),
            Some("what the last poll found"),
            "an unchanged mtime must not be read again"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
