use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

use crate::locate::{locate_pr, Located, PrPlace};
use crate::model::*;
use crate::osc::Status;
use crate::pty::{PtyHandle, DEFAULT_SIZE};
use crate::state::AppState;

/// Placeholder workspace for a worktree whose name Claude Code has not reported
/// yet. Replaced at `SessionStart`.
pub const PENDING_WORKTREE: &str = "\u{2026}creating";

/// How a spawn relates to a conversation that already exists.
#[derive(Debug, Clone, Copy)]
pub enum Source {
    /// A new conversation, on the agent named.
    New(crate::agent::Agent),
    /// Carry on under the same id: one conversation, more turns. The rail row
    /// comes back to life rather than gaining a sibling.
    Resume(Uuid),
    /// Branch off it. Same context, new id, and the original is left exactly
    /// where it is — the "same context, new direction" case (§2).
    Fork(Uuid),
}

/// Spawn a session and return only once the process has *stayed* up.
///
/// [`spawn_session`] answering `Ok` is a weaker claim than it looks: the pty
/// started, and `claude` can still exit a moment later — which is exactly what a
/// `--resume` that finds no conversation does. Any caller that commits something
/// on the strength of the new session (closing the one it forked from, keeping a
/// worktree it just cut) has to ask this instead, or a spawn that died leaves it
/// having paid for a session that is already gone.
///
/// Waits on the exit channel rather than polling it, and only *reads* it:
/// deciding what a death means stays `watch_session_exit`'s job, so there is
/// still one observer of the exit itself. Timing out is the good answer.
async fn spawn_session_confirmed(
    app: &Arc<AppState>,
    workspace: &str,
    pass: Option<Pass>,
    source: Source,
    grace: std::time::Duration,
) -> Result<SessionId> {
    let id = spawn_session(app, workspace, pass, source).await?;
    let handle = {
        let inner = app.inner.read().await;
        inner.sessions.get(&id).and_then(|s| s.pty.clone())
    };
    let Some(handle) = handle else {
        bail!(
            "session {} was gone before it could be confirmed",
            crate::model::short_id(&id)
        );
    };
    if let Ok(code) = tokio::time::timeout(grace, handle.wait()).await {
        return Err(anyhow::Error::new(ExitedAtOnce)).with_context(|| {
            format!(
                "session {} exited immediately, code {code}",
                crate::model::short_id(&id)
            )
        });
    }
    Ok(id)
}

/// The agent started and exited inside the grace window: the one failure a fork
/// can answer, because a resume that finds no conversation does exactly this.
#[derive(Debug)]
struct ExitedAtOnce;

impl std::fmt::Display for ExitedAtOnce {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the agent exited inside the grace window")
    }
}

impl std::error::Error for ExitedAtOnce {}

/// Where a relocated conversation ended up.
#[derive(Debug, Clone, Copy)]
pub struct Relocated {
    pub id: SessionId,
    /// True when the resume would not stay up and this is a *fork* instead, so the
    /// conversation survived under a new id rather than the one it had. Worth
    /// reporting: the caller promised a move and delivered a copy.
    pub degraded: bool,
}

/// Move a conversation to another workspace, keeping its id.
///
/// A session cannot be carried across: its cwd is fixed when the pty is spawned
/// (`PtyHandle::spawn`), so nothing can chdir a live one. A move is therefore a
/// kill and a `--resume` at the far end — which is exactly what the id invariant
/// buys, since Claude's session id *is* the daemon's and `--resume` resolves a
/// conversation by id from any working directory.
///
/// # Why the transcript move is not the load-bearing part
///
/// Measured against `claude` 2.1.240: `--resume` finds a conversation by id
/// wherever its file sits, and appends to it there. So the resume works whether or
/// not the file moves, and [`crate::store::move_transcript`] is about keeping the
/// filing straight (see its own note) — its failure is logged, never fatal.
///
/// # The fork fallback
///
/// A resume that finds nothing exits instantly, so this waits out a grace window
/// before believing it. If it does die, forking is tried rather than leaving the
/// conversation with no live session at all: a new id is worse than the one you
/// had, and much better than nothing. Both failing leaves the source killed with
/// its transcript intact — resumable from the rail, nothing lost.
pub async fn relocate_session(
    app: &Arc<AppState>,
    id: SessionId,
    dest_workspace: &str,
    grace: std::time::Duration,
) -> Result<Relocated> {
    relocate(app, id, dest_workspace, grace, None).await
}

/// Move a conversation back where it came from, as it stood before it left.
///
/// The undo of a move that failed part way. [`relocate_session`] stamps the state
/// to come back in from the session as it is *now*, and a session killed on its way
/// out is `Exited` by then, so it would come back at an empty prompt rather than
/// at the finished turn it was sitting on. `was` is the state it had before the
/// first move.
pub async fn relocate_back(
    app: &Arc<AppState>,
    id: SessionId,
    dest_workspace: &str,
    grace: std::time::Duration,
    was: &State,
) -> Result<Relocated> {
    relocate(app, id, dest_workspace, grace, Some(at_rest(was))).await
}

async fn relocate(
    app: &Arc<AppState>,
    id: SessionId,
    dest_workspace: &str,
    grace: std::time::Duration,
    comes_back_as: Option<Option<State>>,
) -> Result<Relocated> {
    let dest_path = app
        .workspace_path(dest_workspace)
        .await
        .with_context(|| format!("unknown workspace {dest_workspace}"))?;
    // Read before anything moves: `spawn_session` rebuilds the record under this
    // same id, so what the conversation *was* has to be captured now or it is
    // overwritten by defaults. The state too, and it is written rather than read:
    // the kill below makes it `Exited` before `Carried::from` ever looks.
    let (src_cwd, src_workspace, handle, title, name, created_at, pass, recorded, agent) = {
        let mut inner = app.inner.write().await;
        // Before the kill below: a restart or a swap of a session whose agent has
        // gone from the PATH would otherwise close it and then fail to start it.
        // And one whose agent would go on working where it was.
        if let Some(s) = inner.sessions.get(&id) {
            inner.installed(s.agent)?;
            s.may_continue_in(&dest_path)?;
        }
        let s = inner
            .sessions
            .get_mut(&id)
            .with_context(|| format!("unknown session {}", crate::model::short_id(&id)))?;
        s.comes_back_as = comes_back_as.unwrap_or_else(|| at_rest(&s.state));
        (
            s.cwd.clone(),
            s.workspace.clone(),
            s.pty.clone(),
            s.title.clone(),
            s.name.clone(),
            s.created_at,
            s.pass.clone(),
            s.transcript_path.clone(),
            s.agent,
        )
    };
    // Nothing to resume: a session that never had a turn has no conversation, and
    // `--resume` on it exits at once, as does the fork after it. So it is started
    // fresh at the far end instead. The swap moves every live session out of main,
    // empty ones too, or the one left behind holds main and refuses the arrival.
    let spoke = {
        let (id, cwd) = (id, src_cwd.clone());
        crate::proc::run_blocking("checking for a conversation to move", move || {
            crate::store::has_conversation(id, &cwd, recorded.as_deref())
        })
        .await
        .unwrap_or(false)
    };

    // The pty holds the transcript open, and it is the process that decides when
    // the last turn is flushed. Waiting for it to actually be gone is what makes
    // the move below a move of a file nobody is writing to.
    if let Some(h) = handle {
        // Bounded, and it escalates. This was `kill(); wait().await`, which against
        // an agent that traps `SIGHUP` — Node does — never returned: the swap held
        // its own HTTP request open forever.
        h.kill_gracefully().await;
    }

    // Leaving main means giving up the claim, and this is the only thing that can
    // do it: `watch_session_exit` would, but the guard there deliberately stops a
    // relocated session's old watcher from touching state it no longer owns — so
    // relying on the exit would hold main forever under a session that has moved
    // away. Found by driving a two-way swap: the incoming resume was refused with
    // "main is occupied" by the very session on its way out.
    if src_workspace == MAIN && dest_workspace != MAIN {
        app.release_main(id).await;
    }

    if !spoke {
        let fresh =
            spawn_session_confirmed(app, dest_workspace, pass, Source::New(agent), grace).await?;
        restore_after_relocate(app, fresh, title, name, created_at).await;
        return Ok(Relocated {
            id: fresh,
            degraded: false,
        });
    }

    // Best effort by construction — the resume does not depend on it.
    match crate::store::move_transcript(id, &src_cwd, &dest_path) {
        Ok(_) => {}
        Err(e) => tracing::warn!(
            session = %id,
            "could not re-file the transcript under {}; resuming anyway: {e:#}",
            dest_path.display()
        ),
    }

    // Its recorded pass, not `None`: relocating must not quietly turn a run into a
    // session the guard table counts differently.
    let resumed =
        spawn_session_confirmed(app, dest_workspace, pass.clone(), Source::Resume(id), grace).await;

    match resumed {
        Ok(id) => {
            restore_after_relocate(app, id, title, name, created_at).await;
            Ok(Relocated {
                id,
                degraded: false,
            })
        }
        /* **A resume that never started is not one a fork can save** (#72). A
        spawn refused before the agent ran — no file descriptors left, no room, no
        agent on the PATH — refuses a fork for the same reason, or worse, starts
        one, and the conversation comes back under an id you did not ask for. */
        Err(e) if e.downcast_ref::<ExitedAtOnce>().is_none() => Err(e.context(format!(
            "the resume of {} into {dest_workspace} could not start; \
             it is closed but its conversation is intact and resumable",
            crate::model::short_id(&id)
        ))),
        Err(e) => {
            tracing::warn!(session = %id, "the resume in {dest_workspace} did not stay up, forking instead: {e:#}");
            let forked =
                spawn_session_confirmed(app, dest_workspace, pass, Source::Fork(id), grace)
                    .await
                    .with_context(|| {
                        format!(
                            "neither resuming nor forking {} into {dest_workspace} stayed up; \
                     it is closed but its conversation is intact and resumable",
                            crate::model::short_id(&id)
                        )
                    })?;
            restore_after_relocate(app, forked, title, name, created_at).await;
            Ok(Relocated {
                id: forked,
                degraded: true,
            })
        }
    }
}

/// Put back what `spawn_session` reset, and re-find the transcript.
///
/// A resume rebuilds the record from [`Session::new`] defaults, so a relocated
/// session would otherwise lose its title until the next tail read and jump to the
/// top of the rail with a fresh `created_at` — which also changes which session a
/// later swap reads as the newest.
async fn restore_after_relocate(
    app: &Arc<AppState>,
    id: SessionId,
    title: Option<String>,
    name: Option<String>,
    created_at: std::time::SystemTime,
) {
    let mut inner = app.inner.write().await;
    if let Some(s) = inner.sessions.get_mut(&id) {
        // A fork has its own title to earn, but it opens on the same conversation,
        // so showing the old one beats showing the workspace name.
        if s.title.is_none() {
            s.title = title;
        }
        // A name you typed is not the resume's to re-earn: unconditional, unlike
        // the title, because the only thing that clears one is you clearing it.
        if s.name.is_none() {
            s.name = name;
        }
        s.created_at = created_at;
        // Wherever the file ended up — the move may have been skipped, and Claude
        // may have re-filed it. This is the same self-heal the exit path does.
        crate::store::pin_transcript(s.id, &s.cwd, &mut s.transcript_path);
    }
}

/// Put the record in, start the pty, and hang the handle on the record.
///
/// **The insert happens before the process starts, and that ordering is the whole
/// point of this function.** Claude Code fires `SessionStart` while it boots, and a
/// hook naming a session the daemon has not recorded yet is dropped in silence:
/// the handler looks the id up, finds nothing, and answers `ok`. What that leaves
/// behind depends on the session — an interactive one sits at `starting` until
/// something else happens to move it, and one carrying a `pending_prompt` never
/// gets the prompt typed at all, because that hook is what types it.
///
/// The window is between the spawn and the insert, so it is lost by being *fast*.
/// Reported from a Mac, and invisible to every test here, whose fake agent takes
/// longer to speak than a real one.
///
/// A spawn that fails takes the record straight back out, so a refusal still costs
/// nothing. The record is briefly in the map with no pty, which is a state it
/// already has to survive: every session restored from disk starts that way.
///
/// **The headroom check lives here because this is the only thing every spawned
/// agent goes through.** It was written at two of the four callers and worded
/// differently at each, so the rail's new-worktree button, the fork path and the
/// story filer started an agent on a box with no room while a run and an
/// interactive session were refused. Managed processes and drawer shells go
/// straight to [`PtyHandle::spawn`] and are deliberately not covered: a shell is
/// not what exhausts a machine.
pub(crate) async fn insert_and_spawn(
    app: &Arc<AppState>,
    id: SessionId,
    session: Session,
    cmd: &[String],
    cwd: &std::path::Path,
    env: &[(String, String)],
    unset: &[&str],
) -> Result<crate::pty::Spawned> {
    crate::headroom::check().map_err(|why| anyhow::Error::new(crate::headroom::NoRoom(why)))?;
    /* **Behind `orch exec-disclaimed` the agent is the word after `--`** (macOS,
    [`disclaimed`]). Resolved here, before anything is inserted, so a missing agent
    is refused in the words it always was rather than by `orch` inside the pane,
    and so `agent_exe` names the agent: it is what the upgrade check compares, and
    `orch` never changes when the agent does. */
    let agent_exe = match cmd {
        [_, verb, dash, agent, ..] if verb == "exec-disclaimed" && dash == "--" => {
            Some(crate::pty::which(agent, cwd, env, unset)?)
        }
        _ => None,
    };
    let previous = {
        let mut inner = app.inner.write().await;
        /* The bar reports the *last* attempt, the way `pr_error` reports the last
        poll, so a new one clears it here rather than at each of the ten sites that
        set `had_a_turn` — nine of which would have been the site somebody forgot.
        A press that fails again puts it straight back, ~50ms later. */
        inner.agent_error = None;
        /* **A tree with a session in it is no longer a spare**, whoever put the
        session there. `spare::claim` takes its pick out of the pool, but a named
        create, `orch new` into a workspace, or a resume can each land in a pooled
        tree without asking the pool — which then went on offering it to the next
        unnamed create while an agent was working in it. Here, beside the insert,
        because this is the one door every agent comes through. */
        let ws = session.workspace.clone();
        inner.with_spare("a session started in it", |s| {
            let before = s.ids.len();
            s.ids.retain(|x| *x != ws);
            s.ids.len() != before
        });
        inner.sessions.insert(id, session)
    };
    let spawned = match PtyHandle::spawn(cmd, cwd, env, unset, DEFAULT_SIZE) {
        Ok(spawned) => spawned,
        Err(e) => {
            // A resume reuses the id, so the insert replaced the record it continues.
            // Put that one back rather than leave nothing: a move whose far end would
            // not start is undone from this record, and without it the conversation
            // was a transcript file with no row.
            let mut inner = app.inner.write().await;
            match previous {
                Some(prev) => inner.sessions.insert(id, prev),
                None => inner.sessions.remove(&id),
            };
            return Err(e);
        }
    };
    {
        let mut inner = app.inner.write().await;
        if let Some(s) = inner.sessions.get_mut(&id) {
            s.pty = Some(spawned.handle.clone());
            s.pid = spawned.pid;
            // What this process *is*, for the day the agent is upgraded under it.
            s.agent_exe = Some(agent_exe.unwrap_or_else(|| spawned.program.clone()));
        }
        // Live now, so its own state speaks for it from here — whoever started it.
        // Taken out here rather than by auto-resume alone because auto-resume is
        // not the only way back: a resume it failed and you then pressed would
        // otherwise be written `was_live: true` for the life of the process, and a
        // session you had since stopped came back on the next start.
        app.resume_settled(id);
    }
    Ok(spawned)
}

/// The idle state a respawn can honestly come back in.
///
/// A finished or interrupted turn, or a prompt nobody has typed into yet. Not a
/// question or a permission prompt: those belonged to the process that asked, and
/// the respawn is a different one.
fn at_rest(state: &State) -> Option<State> {
    match state {
        State::YourTurn { reason, .. } if !reason.awaits_an_answer() => Some(state.clone()),
        _ => None,
    }
}

/// What a resume or a fork carries over from the record it continues.
#[derive(Default)]
struct Carried {
    /// A resume comes back at an empty prompt, so whether the turn behind it was
    /// interrupted is the one thing it cannot re-derive. A fork starts a fresh
    /// direction, so it is never interrupted.
    interrupted: bool,
    /// What the last turn left out, so Continue can name it
    /// (`Session::left_kinds`). Resume only, with `interrupted`.
    left_kinds: Vec<String>,
    /// That a restart killed its background shell (`Session::shell_lost`). Resume
    /// only: a fork never had it running.
    shell_lost: bool,
    /// Where the respawn stood (`Session::comes_back_as`), stamped by
    /// `relocate_session` before its kill. Resume only. Nothing else stamps it, so a
    /// resume of an archived session, and auto-resume at boot, open at `Ready`.
    turn: Option<State>,
    /// Carries across both: a resumed conversation already had its turns, and a
    /// fork replays the parent's — so both open on a real conversation, not an
    /// empty pane, and reading it fresh would say otherwise until the next
    /// `Working`.
    had_a_turn: bool,
    /// Carried first, read second. A resume or a fork continues a conversation
    /// that already knows what it is about, and the tree it comes back to may have
    /// been swapped since, so asking git would quietly rewrite the conversation's
    /// own history to match whatever is checked out now, which is the mismatch the
    /// field exists to catch. Only a genuinely new session asks the tree.
    branch: Option<String>,
    /// The undelivered arrival notice rides along for the same reason: a session
    /// moved while it was not running is told when auto-resume brings it back, and
    /// that resume is exactly this path.
    notice: Option<String>,
    /// A name you typed survives a resume. The record is rebuilt under the same
    /// id, so unless it is carried it reverts to the workspace default — which is
    /// exactly what auto-resume on a restart did, since it resumes through this
    /// path and never through `restore_after_relocate`. The title needs no carry:
    /// it is re-read from the transcript. Resume only, not fork: a fork is a new
    /// conversation and earns its own name (the degraded-relocate fork is the one
    /// exception, and it gets the name back through `restore_after_relocate`).
    name: Option<String>,
    /// Who spawned this session, and whether that spawn cut the worktree.
    ///
    /// **The one fact on the record with no other home.** Everything else a resume
    /// rebuilds either persists and is restored, or heals itself from disk — a
    /// title from the transcript, a branch from the tree. This pair is a *link*
    /// between two conversations, and nothing outside the record knows it.
    ///
    /// `api::discard_spawned` is the reader: it refuses to let a session discard
    /// one it did not spawn. Lost, an agent that restarts can no longer undo the
    /// child it created, and the refusal says the opposite of what happened.
    /// `SessionRecord` persists both and `restore` puts them back at boot;
    /// auto-resume discarded them a moment later, exactly as it did
    /// [`Self::created_at`]. Carried on a fork too: a fork of a spawned session is
    /// still that parent's to undo.
    spawned_by: Option<SessionId>,
    /// Resume only: the yes was about that session, and a fork is another one.
    rename_grants: Vec<SessionId>,
    spawn_cut_worktree: bool,
    /// The model and effort, on both: the agent keeps neither across a resume, and
    /// a fork continues the same work.
    launch: crate::agent::Launch,
    /// That this conversation began as a fork of another.
    ///
    /// The rail draws a badge from it and `store` persists it, so a restart kept
    /// it and the respawn right after threw it away — a forked row quietly stopped
    /// reading as forked. Set directly for a *new* fork; carried here for a resume
    /// of one that already was.
    forked_from: Option<SessionId>,
    /// The PR this conversation was about, so a resume does not drop it before the
    /// next poll writes it back — and an archived one is never polled again.
    /// Carried on a fork too, with `prs` and `prs_unlinked`: the fork keeps the
    /// branch, and the PRs on it come with it (see `Carried::from`).
    pr: Option<u64>,
    /// Resume only: the branches the parent held before are its history, and a
    /// fork cuts its own branches from here.
    branches: Vec<String>,
    prs: Vec<crate::model::SessionPr>,
    /// The PRs taken off it by hand, so neither a resume nor a fork links them
    /// again.
    prs_unlinked: Vec<u64>,
    /// What the conversation was told about overlaps and upstream, on both: a
    /// resume continues it and a fork replays it, so either already knows.
    told_overlaps: std::collections::HashSet<(String, String, bool)>,
    told_upstream: Vec<String>,
    /// When this conversation actually began, which a resume otherwise loses.
    ///
    /// `Session::new` stamps it with *now*, and a resume rebuilds the record under
    /// the same id — so an hours-old conversation came back claiming to have
    /// started this second. That is not bookkeeping: `claim_stale_warning` refuses
    /// to warn about a file rewritten *before* the session started, on the grounds
    /// that a session which never saw the old contents cannot be working from
    /// them, and after a restart every session says it started just now. So the
    /// one session that needs the warning is the one that stops getting it.
    /// `SessionRecord` persists this and `restore` puts it back at boot; auto-resume
    /// discarded it a moment later. `None` for a fresh session, which really did
    /// start now.
    created_at: Option<std::time::SystemTime>,
    /// Both: a fork is continued by the agent that holds the conversation.
    agent: crate::agent::Agent,
    /// Both, and a fork is why. A Codex fork is `codex fork <their id>`, and the
    /// id is the parent's, so it travels until [`agent_argv`] has read it and
    /// cleared it: a fork's own id is the one Codex picks. A Claude Code one after
    /// `/clear` travels the same way.
    agent_session_id: Option<String>,
    /// A Codex rollout, on a resume. Codex sends no hook until the next prompt,
    /// so until then nothing else can name the file, and a move in that window
    /// read the conversation as empty and started a new one. A Claude Code
    /// transcript is found from the id, so it needs no carry.
    transcript: Option<PathBuf>,
    /// Messages queued for a session that was asleep when they came: the message
    /// is what woke it, and dropping it here would wake it for nothing. Resume only;
    /// a fork is a new conversation the sender never wrote to.
    inbox: Vec<crate::sender::Waiting>,
    /// Both: a fork begins with the whole conversation.
    sent: Vec<crate::sender::Sent>,
    /// Resume only, as `inbox` is.
    draft: crate::sender::Draft,
}

impl Carried {
    fn from(prev: Option<&Session>, fork: bool) -> Self {
        let Some(prev) = prev else {
            return Self::default();
        };
        /* Every field named, so a new one does not compile until somebody says
        whether a resume carries it. */
        let Session {
            name,
            transcript_path,
            created_at,
            branch,
            interrupted,
            left_kinds,
            shell_lost,
            comes_back_as,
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
            inbox,
            sent,
            draft,
            agent,
            agent_session_id,
            // Not carried: the old process's, or set afresh by the spawn.
            id: _,
            workspace: _,
            state: _,
            pass: _,
            pty: _,
            pid: _,
            cwd: _,
            title: _,
            archived_transcript: _,
            transcript_archived: _,
            recovery: _,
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
            told: _,
            pending_prompt: _,
            restart_queued: _,
            asleep: _,
            killed: _,
            background_shell: _,
            subagents: _,
            stop_held: _,
            agent_exe: _,
            agent_stale: _,
        } = prev;
        Carried {
            interrupted: !fork && *interrupted,
            left_kinds: if fork { Vec::new() } else { left_kinds.clone() },
            shell_lost: !fork && *shell_lost,
            turn: if fork { None } else { comes_back_as.clone() },
            had_a_turn: *had_a_turn,
            branch: branch.clone(),
            notice: arrival_notice.clone(),
            name: if fork { None } else { name.clone() },
            spawned_by: *spawned_by,
            rename_grants: if fork {
                Vec::new()
            } else {
                rename_grants.clone()
            },
            spawn_cut_worktree: *spawn_cut_worktree,
            launch: launch.clone(),
            // A *new* fork is not itself forked from anything the parent records —
            // `spawn_session` sets that from the `Source`. This carries the fact
            // for a resume of a session that was already a fork.
            forked_from: if fork { None } else { *forked_from },
            /* **The PRs go wherever the branch goes, a fork included.** A fork
            carries `branch` (above), so the poll credits it every PR on that
            branch: a fork that started with none got the parent's back, unlinks
            and all, and the PR row named the fork as the newest. The relocate
            fallback is a fork that is meant to be the same conversation, which is
            where that showed. `branches` stays the parent's history alone. */
            pr: *pr,
            branches: if fork { Vec::new() } else { branches.clone() },
            prs: prs.clone(),
            prs_unlinked: prs_unlinked.clone(),
            told_overlaps: told_overlaps.clone(),
            told_upstream: told_upstream.clone(),
            // Resume only. A fork is a new conversation and started when it was
            // forked, so the files you rewrote before it existed are news to it.
            created_at: (!fork).then_some(*created_at),
            agent: *agent,
            agent_session_id: agent_session_id.clone(),
            transcript: (agent.names_its_own_session() && !fork)
                .then(|| transcript_path.clone())
                .flatten(),
            inbox: if fork { Vec::new() } else { inbox.clone() },
            sent: sent.clone(),
            draft: if fork {
                Default::default()
            } else {
                draft.clone()
            },
        }
    }

    /// Put what travelled onto the record that continues the conversation.
    ///
    /// **The other half of [`Carried::from`], and the reason it is a method.** A
    /// field named there and not here is carried and then thrown away a moment
    /// later, and the only sign is a behaviour that quietly stops working after a
    /// restart — `created_at`, `spawned_by`, `spawn_cut_worktree` and `forked_from`
    /// were each lost exactly that way, one at a time, over four separate fixes.
    /// The read and the write were a destructuring of nine names and ten
    /// assignments thirty lines apart; now adding a field to one side fails to
    /// compile until it is on the other.
    ///
    /// The branch is **returned rather than set**, because it is the one carried
    /// value with a fallback: only a genuinely new session asks git, and that
    /// question is a `spawn_blocking` the caller owns. Returned rather than left on
    /// the struct so it cannot be the field somebody forgets.
    fn apply(self, session: &mut Session) -> Option<String> {
        session.interrupted = self.interrupted;
        session.left_kinds = self.left_kinds;
        session.shell_lost = self.shell_lost;
        session.comes_back_as = self.turn;
        session.had_a_turn = self.had_a_turn;
        session.arrival_notice = self.notice;
        session.name = self.name;
        if let Some(began) = self.created_at {
            session.created_at = began;
        }
        session.spawned_by = self.spawned_by;
        session.rename_grants = self.rename_grants;
        session.spawn_cut_worktree = self.spawn_cut_worktree;
        session.launch = self.launch;
        session.forked_from = self.forked_from;
        session.pr = self.pr;
        session.branches = self.branches;
        session.prs = self.prs;
        session.prs_unlinked = self.prs_unlinked;
        session.told_overlaps = self.told_overlaps;
        session.told_upstream = self.told_upstream;
        session.agent = self.agent;
        session.agent_session_id = self.agent_session_id;
        session.inbox = self.inbox;
        session.sent = self.sent;
        session.draft = self.draft;
        if self.transcript.is_some() {
            session.transcript_path = self.transcript;
        }
        self.branch
    }
}

/// Spawn an interactive Claude session in an existing workspace.
///
/// The daemon spawns every session and never adopts a shell-started one. That
/// is what makes `$ORCH_SESSION_ID` injection and exact hook correlation
/// possible (§2).
pub async fn spawn_session(
    app: &Arc<AppState>,
    workspace: &str,
    pass: Option<Pass>,
    source: Source,
) -> Result<SessionId> {
    spawn_session_with(app, workspace, pass, source, Default::default(), None).await
}

/// [`spawn_session`] on a chosen model and effort. Read for a new session only:
/// a resume or a fork takes the one its conversation already had.
pub async fn spawn_session_with(
    app: &Arc<AppState>,
    workspace: &str,
    pass: Option<Pass>,
    source: Source,
    launch: crate::agent::Launch,
    prompt: Option<crate::sender::Waiting>,
) -> Result<SessionId> {
    let id = match source {
        Source::Resume(prev) => prev,
        // A fork is a second conversation, so it needs an id of its own.
        Source::Fork(_) | Source::New(_) => Uuid::new_v4(),
    };
    /* **A resumed fix run is the same run, so it takes its record back** — before
    the process exists, on `fix_pr::start`'s rule that a `claude` dying at once
    must find a record to settle. Boot used to demote every running record and
    auto-resume then brought the run back with none: `evaluate` would start a
    second run beside it, the review gate could not see it, and its exit settled
    nothing. Refused when another run holds the PR, which is the one-run rule. */
    let fix_run = match (&source, &pass) {
        (Source::Resume(_), Some(p)) if p.command == Pass::FIX_PR => Some(p.pr),
        _ => None,
    };
    if let Some(pr) = fix_run {
        let held = app
            .inner
            .write()
            .await
            .take_back_fix_run(pr, id, "a fix run resumed");
        if let Err(other) = held {
            bail!(
                "#{pr} already has a fix-pr session running ({}); stop it before resuming this one",
                crate::model::short_id(&other)
            );
        }
    }
    let out = spawn_session_claimed(app, workspace, pass, source, id, launch, prompt).await;
    if out.is_err() {
        if let Some(pr) = fix_run {
            // Nothing is running, so nothing may claim to be.
            app.inner
                .write()
                .await
                .with_automation("a fix run's resume failed", |a| a.let_go(pr, id));
        }
    }
    out
}

/// [`spawn_session`], with a resumed fix run's record already taken back.
async fn spawn_session_claimed(
    app: &Arc<AppState>,
    workspace: &str,
    pass: Option<Pass>,
    source: Source,
    id: SessionId,
    launch: crate::agent::Launch,
    prompt: Option<crate::sender::Waiting>,
) -> Result<SessionId> {
    // Main is exclusive, and the claim is taken before anything is created so a
    // refusal costs no worktree and no pty. The claim is *given back* here rather
    // than in the body, because everything below this line is fallible — the env
    // source, the transcript read, `claude` itself — and a claim left behind by a
    // spawn that never happened names a session that does not exist; it is closed
    // at the one place that knows the spawn failed. The guard the claim hands back
    // marks the session as starting in main (`state::StartingInMain`) until the
    // spawn returns: by then it is live in the list, or it failed and the claim is
    // given back below.
    let _starting = if workspace == MAIN {
        Some(app.claim_main(id).await?)
    } else {
        None
    };
    let out = spawn_session_with_id(app, workspace, pass, source, id, launch, prompt).await;
    if out.is_err() && _starting.is_some() {
        app.release_main(id).await;
    }
    out
}

/// [`spawn_session`], with main's claim already taken and given back for it.
async fn spawn_session_with_id(
    app: &Arc<AppState>,
    workspace: &str,
    pass: Option<Pass>,
    source: Source,
    id: SessionId,
    launch: crate::agent::Launch,
    prompt: Option<crate::sender::Waiting>,
) -> Result<SessionId> {
    // The centre pane is empty until this returns, so this is the number people
    // mean by "the terminal takes ages to appear". Three of the phases below are
    // somebody else's program: the env source, the transcript on disk, and
    // `claude` itself.
    let mut phases = crate::timing::Phases::start();

    let path = app
        .workspace_path(workspace)
        .await
        .with_context(|| format!("unknown workspace {workspace}"))?;

    phases.mark("claim");

    // What the previous record hands the session that continues it, read before
    // the insert below replaces it: a resume keeps the id, so the record of what
    // the conversation was doing is about to be overwritten. One read for the lot;
    // these used to be four separate lock acquisitions on the same record.
    let (mut carried, adopting) = match source {
        Source::Resume(prev) | Source::Fork(prev) => {
            let fork = matches!(source, Source::Fork(_));
            let inner = app.inner.read().await;
            let prev = inner.sessions.get(&prev);
            // Every resume and fork passes here, whatever asked for it.
            if let Some(s) = prev {
                if fork {
                    s.may_fork()?;
                } else {
                    s.may_continue_in(&path)?;
                }
            }
            // A resume of an id this daemon has no record of: an outside
            // conversation being adopted (`api::resume_external`).
            (Carried::from(prev, fork), !fork && prev.is_none())
        }
        Source::New(agent) => (
            Carried {
                agent,
                ..Carried::default()
            },
            false,
        ),
    };
    /* **The disk is the only thing that knows this one has turns in it**, and the
    answer has to be on the record before the pty is watched. `watch_session_exit`
    forgets a session that ends with `had_a_turn` false and *deletes its
    transcript* — and an adopted conversation's transcript is Claude Code's own,
    which `api::delete_session` is explicit about never touching. Setting the flag
    after the spawn returned lost that race whenever the agent died on the way up:
    a resume that cannot start took the file with it. */
    if adopting {
        // Whose it is comes from the scan that listed it. A Codex conversation is
        // listed under Codex's own id, so that id is what `codex resume` is given,
        // and its rollout is the transcript.
        let outside = app
            .inner
            .read()
            .await
            .external
            .iter()
            .find(|c| c.id == id)
            .cloned();
        let rollout = outside
            .as_ref()
            .filter(|c| c.agent.names_its_own_session())
            .map(|c| (c.agent, c.transcript.clone()));
        if let Some((agent, transcript)) = &rollout {
            carried.agent = *agent;
            carried.agent_session_id = Some(id.to_string());
            carried.transcript = Some(transcript.clone());
        }
        let rollout = rollout.map(|(_, t)| t);
        let at = path.clone();
        carried.had_a_turn =
            crate::proc::run_blocking("reading an adopted conversation", move || match rollout {
                Some(r) => crate::store::has_conversation(id, &at, Some(&r)),
                None => {
                    crate::store::has_conversation(id, &at, None)
                        || crate::store::find_transcript(id)
                            .is_some_and(|p| crate::store::has_conversation(id, &at, Some(&p)))
                }
            })
            .await
            .unwrap_or(false);
    }

    // Whose conversation it is is settled now, adoption included, and nothing has
    // been touched yet. See `Inner::installed` for why every spawn asks.
    app.inner.read().await.installed(carried.agent)?;

    // A conversation the daemon has moved still believes it is isolated in the tree
    // it started in: Claude Code pins that in the transcript and re-appends it every
    // turn, so it outlives the swap, the restart and the resume. Telling the agent
    // was the whole mitigation and it is not enough — the notice is one instruction
    // an agent may not act on, and one conversation went two days editing a worktree
    // that had been cut again for a different branch, its own branch sitting in main.
    //
    // So the correction is written rather than requested. Here because this is the
    // one moment it is safe: the previous process is gone and the next has not
    // started, so nothing else is appending to that file.
    //
    // **Any pin, not only one that disagrees.** It used to be left alone when it
    // matched the cwd, on the reading that such a session is correctly isolated.
    // That reading is gone with the delegated arm (`spawn_worktree_session`): the
    // daemon does not want Claude Code's isolation at all now, because it refuses
    // writes as well as git — an agreeing pin is what made a scratch dir shared
    // into the tree unwritable from either side of its symlink — and the isolation
    // the daemon does want is [`crate::guard::isolation`], on the agent's Bash.
    // Sessions cut by the old arm carry a pin that agrees, so this is the only
    // thing that ever releases them.
    // Off the runtime, all of it: finding the transcript walks
    // `~/.claude/projects`, and reading the pin reads the whole file — which the
    // note below says is megabytes of turns. One hop for the lot, since the pin is
    // the only reason the file is opened.
    if !matches!(source, Source::New(_)) && carried.agent == crate::agent::Agent::Claude {
        let (at, id_) = (path.clone(), id);
        let cleared = crate::proc::run_blocking("clearing the worktree pin", move || {
            // The id scan as a fallback, because the case that breaks the cheap slug
            // lookup is this one: a relocation whose `move_transcript` failed leaves
            // the file under the old tree's slug, and that is a conversation that is
            // *more* likely to be carrying a stale pin, not less.
            let t = crate::store::transcript_file(id_, &at, None)
                .or_else(|| crate::store::find_transcript(id_))?;
            let pin = crate::store::worktree_pin(&t)?;
            Some((pin.clone(), crate::store::clear_worktree_pin(id_, &at, &t)))
        })
        .await
        .unwrap_or(None);
        match cleared {
            Some((pin, Ok(()))) => tracing::info!(
                session = %id,
                "cleared the worktree pin on {}; the session runs in {}",
                pin.display(),
                path.display()
            ),
            // Not fatal: the arrival notice still says it in words, and a
            // session that comes back isolated is what happened before this.
            Some((_, Err(e))) => {
                tracing::warn!(session = %id, "could not clear the worktree pin: {e:#}")
            }
            None => {}
        }
    }

    // The whole transcript is read to find the last `worktree-state` record, and
    // a transcript is megabytes of turns.
    phases.mark("transcript");

    let mut session = Session::new(id, workspace.to_string(), path.clone(), pass);
    let carried_branch = carried.apply(&mut session);
    if matches!(source, Source::New(_)) {
        session.launch = launch;
    }
    // Before the pty, on `RunSpec::session`'s rule: set after it, a Codex could not
    // have it in its argv and had it typed at whatever menu it had opened on.
    session.pending_prompt = prompt;
    // Off the runtime like every other git call on this path; only a new session
    // asks (see `Carried::branch`).
    session.branch = match carried_branch {
        Some(b) => Some(b),
        None => {
            let at = path.clone();
            crate::proc::run_blocking("reading the session's branch", move || {
                crate::git::current_branch(&at).ok()
            })
            .await
            .unwrap_or(None)
        }
    };
    if let Source::Fork(prev) = source {
        session.forked_from = Some(prev);
    }

    // Off the runtime. `session_env` asks the checkout's own env source, which is a
    // bounded child process (`mise env`, `direnv export`) that `run_bounded` polls
    // with `thread::sleep` for up to five seconds — on *every* spawn. Parked on a
    // tokio worker that is the whole board freezing while a session starts.
    let (env, unset) = {
        let (app, at, tok) = (app.clone(), path.clone(), session.ask_token.clone());
        crate::proc::run_blocking("reading the session environment", move || {
            run_env(&app.cfg, &at, id, Some(&tok), &[])
        })
        .await?
    };
    // Read per spawn on purpose (`env_source`), and it is a bounded run of mise
    // or direnv in a fresh worktree, so it is a cold one.
    phases.mark("env");
    let cmd = agent_argv(
        &mut session,
        source,
        &app.cfg.main_checkout,
        &path,
        &env,
        &unset,
    )
    .await?;
    let spawned = insert_and_spawn(app, id, session, &cmd, &path, &env, &unset).await?;
    phases.mark("pty");
    // The claim belongs to the record, so it is settled once the record is in.
    // Until this insert the map still described whatever stood here under this id,
    // and a relocation reuses the id — `reclaim_main` has what that let the
    // outgoing session's watcher do to the incoming session's claim. After it the
    // pty guard in `watch_session_exit` turns that watcher away, so this is the
    // last moment the window is open.
    if workspace == MAIN {
        app.reclaim_main(id).await;
    }

    started(app, id, spawned.handle).await;
    phases.log(&format!(
        "session {} start in {workspace}",
        crate::model::short_id(&id)
    ));
    Ok(id)
}

/// Carry a forked-from tree's uncommitted work into the fork, and say what did not.
///
/// Returns the sentence the fork is told at its first prompt, or `None` when the
/// parent was clean and there is nothing to say.
///
/// **Never fatal.** A fork whose files did not travel is still a usable fork on the
/// right commit, and the banked work is still in the parent tree where it always
/// was — `copy_wip` does not reset the source. Failing the spawn would trade a
/// partial success for none.
///
/// Untracked files do not travel: `stash create` has no `--include-untracked`. They
/// are named rather than silently left, the same rule the swap follows, because
/// half your work not arriving is exactly the thing you find out about too late.
fn carry_into(parent: &std::path::Path, fork: &std::path::Path, exclude: &str) -> Option<String> {
    let mut said = Vec::new();
    match crate::git::copy_wip(parent, fork) {
        Ok(Some(_)) => said.push("its uncommitted changes were carried in with it".to_string()),
        Ok(None) => {}
        Err(e) => {
            tracing::warn!("fork could not carry the uncommitted work: {e:#}");
            said.push(format!(
                "its uncommitted changes could NOT be carried in ({e})"
            ));
        }
    }
    // Excluding the worktrees dir, because a fork of a session in main would
    // otherwise walk every worktree in the checkout — the case `Untracked::Collapsed`
    // exists for, and which `reconcile` already guards against.
    match crate::git::untracked_in(parent, Some(exclude)) {
        Ok(f) if !f.is_empty() => {
            let shown: Vec<&str> = f.iter().take(4).map(String::as_str).collect();
            let more = f.len().saturating_sub(shown.len());
            said.push(format!(
                "{} untracked file{} stayed in the original tree and {} NOT here: {}{}",
                f.len(),
                if f.len() == 1 { "" } else { "s" },
                if f.len() == 1 { "is" } else { "are" },
                shown.join(", "),
                if more > 0 {
                    format!(", and {more} more")
                } else {
                    String::new()
                },
            ));
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("fork could not list the parent's untracked files: {e:#}"),
    }
    (!said.is_empty()).then(|| said.join(". "))
}

/// Create a worktree and start a session in it.
///
/// **The daemon cuts the tree, wherever this repo keeps them, and starts a plain
/// session in it.** `create_worktree` runs the repo's own `WorktreeCreate` first
/// and adopts the tree it prints, so nothing the repo does at creation is
/// reimplemented or skipped — it bases on a freshly fetched upstream and
/// configures triangular push exactly as it did before. The hook is invoked with
/// **cwd = main** (`hook_cut_worktree`), which is what its no-nesting rule wants,
/// and the daemon cuts its own tree only when the repo has no such hook or its
/// tree cannot be put on the branch this needs.
///
/// **`claude --worktree` used to do the cutting at Claude Code's own layout, and
/// that is what changed.** It pins worktree isolation into the transcript, and the
/// pin refuses *writes* as well as git: the monorepo shares a `.plan` scratch dir
/// into every tree as a relative symlink, and a pinned session could write neither
/// the link (a "raw dot segment" it will not resolve) nor the shared checkout
/// behind it (isolated). Measured across 119 worktree transcripts: 49 carried the
/// pin and every one of them came from that arm, while the 70 the daemon cut
/// carried none. The isolation the daemon actually needs is narrower and is its
/// own — main's branch and occupant are what `claim_main`, `park_main`,
/// `switch_main_to_pr` and `branch_busy` read — so `guard::isolation`
/// enforces that on the agent's Bash and says nothing about writes.
///
/// One thing it gives up, and it is not the naming: [`crate::names`] generates in
/// the same shape Claude Code did, from word lists mined out of the names it had
/// already made here. What is gone is that Claude Code locked and removed its own
/// tree;
/// `worktree::teardown` owns both anyway, and `git::worktree_remove` keeps its
/// stale-lock retry for a repo that locks its own.
///
/// `fork` carries a conversation into the new worktree, **and its files with it**.
/// A fork therefore always takes the second path, whatever this repo's layout: it
/// is cut from the parent's HEAD rather than from upstream, and the parent's
/// uncommitted work is copied in before the session starts, so the tree looks like
/// the one the replayed conversation remembers. `claude --worktree` cannot do
/// either half — it takes a name and nothing else, and does not report the path
/// until `SessionStart`. The repo's `WorktreeCreate` still runs: `create_worktree`
/// invokes it and adopts the tree it makes, then puts that tree on the parent's
/// commit.
///
/// `--resume` finds a session by id wherever it was recorded, so a fork still does
/// not *need* the original's working directory to exist. Without it there is simply
/// nothing to cut from and nothing to carry, and the fork comes back on the base
/// branch exactly as it always did.
pub async fn spawn_worktree_session(
    app: &Arc<AppState>,
    name: Option<&str>,
    agent: crate::agent::Agent,
    fork: Option<SessionId>,
) -> Result<SessionId> {
    spawn_worktree_session_with(app, name, agent, fork, Default::default(), None).await
}

/// [`spawn_worktree_session`] on a chosen model and effort. A fork takes its
/// parent's instead, the way [`spawn_session_with`] does.
pub async fn spawn_worktree_session_with(
    app: &Arc<AppState>,
    name: Option<&str>,
    agent: crate::agent::Agent,
    fork: Option<SessionId>,
    launch: crate::agent::Launch,
    prompt: Option<crate::sender::Waiting>,
) -> Result<SessionId> {
    // Before a tree is cut for it.
    if let Some(parent) = fork {
        if let Some(s) = app.inner.read().await.sessions.get(&parent) {
            s.may_fork()?;
        }
    }
    if let Some(name) = name {
        validate_worktree_name(name)?;

        /* Two refusals, and both are about the present: a name a live workspace
        already holds, and a directory already sitting on disk.

        §2's "worktree names must be unique over time" is deliberately **not**
        enforced. Its reason was that the projects directory is keyed by path, so
        reusing an archived name would interleave two conversations' transcripts,
        and that reason is false: a transcript is keyed by session uuid, so
        sharing a directory slug gets you two files rather than one interleaved
        one. This is the third place that same belief had been written down, and
        `ensure_pr_worktree` had already outvoted it in practice — it reuses
        `pr-<n>` for every run on a PR, which is how one of them came to hold
        five conversations.

        The real hazard of reusing a name is a resume landing in a tree that was
        cut again for something else. `worktree::branch_drift` says so on the
        resume, where the answer is known, instead of refusing a creation that is
        usually fine. */
        let inner = app.inner.read().await;
        if inner.workspaces.contains_key(name) {
            bail!("a workspace named {name} already exists");
        }
        drop(inner);
        if app.cfg.worktree_path(name).exists() {
            bail!(
                "{} already exists on disk",
                app.cfg.worktree_path(name).display()
            );
        }
    }

    let id = Uuid::new_v4();
    // Minted here rather than taken off the record, because the record cannot exist
    // yet: without a name the workspace is only known once `SessionStart` reports
    // the cwd, so `Session::new` happens after the pty. The token has to be in the
    // environment the pty is *given*, so it is generated first and written onto the
    // session below.
    let ask_token = crate::secret::random_token();

    // Where the daemon looks for worktrees decides who creates this one — **unless
    // this is a fork**, which the daemon always cuts itself. `claude --worktree`
    // takes a name and nothing else: it cannot be told to branch from the parent,
    // and it does not report the path until `SessionStart`, so neither half of
    // carrying the parent's files is possible through it. `create_worktree` still
    // runs the repo's `WorktreeCreate`, so the only thing a fork gives up is Claude
    // Code choosing the name.
    // The tree a fork is cut from and carries the work of. `None` when there is no
    // parent tree left — a fork is deliberately cheaper than a resume, so a
    // conversation whose worktree is long gone can still be forked; it just comes
    // back on the base branch with nothing carried, exactly as it did before.
    //
    // The parent's own id for the conversation too, which `codex fork` is given, and
    // `claude --resume` once `/clear` has moved the parent off the daemon's id.
    // `agent` is the parent's on a fork: `api::fork_session` passes it.
    let (parent_tree, parent_agent_id, launch) = match fork {
        Some(prev) => {
            let inner = app.inner.read().await;
            let parent = inner.sessions.get(&prev);
            (
                parent.map(|s| s.cwd.clone()).filter(|p| p.exists()),
                parent.and_then(|s| s.agent_session_id.clone()),
                parent.map(|s| s.launch.clone()).unwrap_or_default(),
            )
        }
        None => (None, None, launch),
    };
    // What travelled, in words, for the arrival notice below.
    let mut carried: Option<String> = None;

    /* A name is always required now: the daemon cuts the tree, so it has to know
    the path up front. An unnamed request gets one in Claude Code's own shape
    (`crate::names`), which is what that arm was pleasant for — `wt-ca12db78`
    is a row you find by position, `federated-seeking-quasar` is one you can say.
    Checked against the two things the *named* path refuses above, because a
    generated name never reaches those checks: a live workspace holding the id,
    and a directory a torn-down one left behind. `wt-<8 hex>` stays as the
    fallback for the case that cannot happen, since a spawn that fails to invent
    a name is worse than an ugly one. */
    /* **The one number the spare pool is sold on.** Nothing in the daemon timed
    this before: `slow git` only prints a git exec that crosses 300ms on its own,
    and the dearest half of a cut is the repo's `WorktreeCreate` hook, which is a
    `sh -c` and therefore invisible to it. So "is the pool actually helping" had no
    answer in production, on a feature whose entire justification is latency.
    Logged with `claimed` or `cut` beside it, because the two arms are the
    comparison.

    **Started above the claim, not below it.** It bracketed only the cut at first,
    which made the claimed arm report `took_ms=0` — true, and worthless, because
    the claim's own four probes are the thing the warm arm actually pays. Measured
    on the monorepo they are 200-520ms, not the 47-81ms a hand-timed `git status`
    on a warm tree suggested. */
    let tree_began = std::time::Instant::now();

    /* **A pre-cut worktree, when there is one and this request can take it.**
    Only the plain case: a caller-supplied name has to be that name, and a fork is
    cut from its parent's HEAD rather than from the base every spare sits on. The
    spare keeps its own generated name, which is what makes the claim free — see
    `crate::spare` for why that is sound and what it measures first. */
    let claimed = match (name, fork) {
        (None, None) => crate::spare::claim(app).await,
        _ => None,
    };

    let owned_name = match (name, &claimed) {
        (Some(_), _) => None,
        (None, Some((spare, _))) => Some(spare.clone()),
        (None, None) => {
            let held = {
                let inner = app.inner.read().await;
                inner
                    .workspaces
                    .keys()
                    .cloned()
                    .collect::<std::collections::HashSet<_>>()
            };
            Some(
                crate::names::candidates()
                    .find(|c| !held.contains(c) && !app.cfg.worktree_path(c).exists())
                    .unwrap_or_else(|| format!("wt-{}", &id.simple().to_string()[..8])),
            )
        }
    };
    let name = name.or(owned_name.as_deref());

    let (spawn_cwd, made_at) = {
        let name = name.context("a worktree name is required")?;
        let path = app.cfg.worktree_path(name);
        // A fork branches from the parent's HEAD, not from upstream: the point is a
        // tree that looks like the one the conversation remembers, and the parent's
        // *committed* work is most of that. Resolved to a sha so the base cannot
        // move between here and the `worktree add`.
        let base = match parent_tree.clone() {
            // On a blocking thread like every other git call here: `head_sha` is a
            // subprocess, and the fork path is already the slowest spawn there is.
            Some(p) => tokio::task::spawn_blocking(move || crate::git::head_sha(&p).ok())
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| app.cfg.upstream_ref.clone()),
            None => app.cfg.upstream_ref.clone(),
        };
        let branch = format!("worktree-{name}");
        /* A claimed spare is already all of this: cut by `create_worktree`,
        registered, and measured clean at the base moments ago by `spare::claim`.
        So the cut does not run again — that would re-pay the 4.4 seconds the pool
        exists to remove. */
        let path = match &claimed {
            Some((_, at)) => at.clone(),
            None => {
                // The repo's own `WorktreeCreate` if it has one, ours if not. The
                // path can come back different: the hook chooses where it puts
                // things.
                let path = crate::worktree::create_worktree(
                    app,
                    name,
                    &path,
                    crate::worktree::Want::New {
                        branch: &branch,
                        base: &base,
                    },
                    Board::Loud,
                )
                .await?;
                path
            }
        };
        // Now the parent's uncommitted work, on top of the parent's HEAD the tree
        // was just cut from. Before the session starts, so the agent never sees the
        // tree change under it.
        if let Some(parent) = parent_tree.clone() {
            // Four git subprocesses including a `stash apply`, so not on the executor.
            let exclude = app.cfg.worktrees_subdir_str();
            let to = path.clone();
            carried = tokio::task::spawn_blocking(move || carry_into(&parent, &to, &exclude))
                .await
                .unwrap_or(None);
        }
        // The session runs *in* the worktree, so it needs no `--worktree`. The path
        // travels with it: `create_worktree` may have adopted a tree the repo's hook
        // put somewhere else, and registering the path we *asked* for would leave the
        // daemon reconciling a directory that does not exist.
        (path.clone(), Some(path))
    };
    tracing::info!(
        took_ms = tree_began.elapsed().as_millis(),
        how = if claimed.is_some() { "claimed" } else { "cut" },
        "worktree ready"
    );

    // After the tree exists, because the environment is read in the directory the
    // session will run in — a fresh worktree is a fresh path, and `mise` answers
    // per directory.
    // Off the runtime — see the note in `spawn_session`; this is a child process
    // on the spawn path too.
    // Through `run_env`, the seam every other spawner uses, rather than
    // `session_env` directly: the difference between the two is one variable an
    // agent reports missing hours later.
    let (env, unset) = {
        let (app, at, tok) = (app.clone(), spawn_cwd.clone(), ask_token.clone());
        crate::proc::run_blocking("reading the session environment", move || {
            run_env(&app.cfg, &at, id, Some(&tok), &[])
        })
        .await?
    };

    /* The path is always known here now, because the daemon cut the tree. The
    `None` arm is kept rather than made unreachable-by-construction: nothing in
    this spawner reaches it any more, and `hooks::session_start`'s adoption of a
    `PENDING_WORKTREE` row with it — that pair existed for `claude --worktree`,
    which reported its path only at `SessionStart`. */
    let (workspace, cwd) = match name {
        Some(name) => {
            // Where the tree actually is, which is the repo hook's answer when it
            // has one and `worktree_path` when it does not.
            let at = made_at.unwrap_or_else(|| app.cfg.worktree_path(name));
            app.register_worktree(name, at.clone(), Some(format!("worktree-{name}")))
                .await;
            (name.to_string(), at)
        }
        None => (PENDING_WORKTREE.to_string(), app.cfg.main_checkout.clone()),
    };

    /* **The branch the conversation is about, recorded now rather than at the next
    sweep.** `spawn_session` reads this for every other kind of session; this
    spawner did not, so a worktree session's record said `branch: None` until a
    reconcile of its workspace happened to run.

    That is not cosmetic. `api::to_carry` matches on it to decide which
    conversation travels with a branch, so a swap pressed before that sweep
    silently left the conversation behind — the tree's branch moved into main
    and the agent that had been working on it stayed put, with no error anywhere.
    Caught by the swap e2e flows failing about one run in three; invisible to
    every unit test, and easy to read as a slow resume.

    Read from the tree rather than assumed to be `worktree-<name>`, because
    `create_worktree` may have adopted a tree the repo's own `WorktreeCreate`
    hook put somewhere else, on a branch of its choosing. */
    let branch = {
        let at = cwd.clone();
        crate::proc::run_blocking("reading the worktree's branch", move || {
            crate::git::current_branch(&at).ok()
        })
        .await
        .unwrap_or(None)
    };

    // `cwd` is cloned because the arrival notice below names it.
    let mut session = Session::new(id, workspace, cwd.clone(), None);
    session.branch = branch;
    // The one the pty already holds. `Session::new` always mints a fresh token, so
    // leaving this out is not a missing credential but a *mismatched* one, and the
    // agent's asks would be refused rather than failing to be attempted.
    session.ask_token = ask_token;
    session.forked_from = fork;
    // A fork opens on the parent's replayed conversation, so it has had a turn from
    // birth — the same as the fork path in `spawn_session`. Without this its own row
    // would offer no Fork and no nudge until it was first typed into, the very
    // false negative `had_a_turn` exists to remove.
    //
    // **Not for an agent that names its own conversation.** `codex fork` picks the
    // fork's id itself and says it only in the first hook, which Codex sends with
    // the first prompt. Until then there is nothing to hand `codex resume`, so a
    // restart of a fork nobody typed into started a blank conversation in its
    // place, under the fork's row. The first prompt latches the bit and teaches
    // the id together, which is the moment this one has a conversation of its own.
    session.had_a_turn = fork.is_some() && !agent.names_its_own_session();
    // And it is *told* where it woke up. The conversation it replays was written in
    // another checkout, so without this the fork reasons about the parent's tree
    // from memory and the first remembered path it uses is wrong — the same failure
    // a relocation's notice exists to prevent, in the one place that never sent one.
    if fork.is_some() {
        let what = carried
            .as_deref()
            .unwrap_or("The original tree had no uncommitted work to carry");
        session.arrival_notice = Some(format!(
            "You are a fork, in a new worktree at {} cut from the commit the \
             conversation you are replaying was on. It is not the tree that \
             conversation was written in, so re-read before trusting a remembered \
             path. {what}.",
            cwd.display()
        ));
    }
    session.agent = agent;
    session.agent_session_id = parent_agent_id;
    session.launch = launch;
    // Before the pty, as in `spawn_session_with_id`.
    session.pending_prompt = prompt;
    let begin = fork.map_or(Source::New(agent), Source::Fork);
    let cmd = agent_argv(
        &mut session,
        begin,
        &app.cfg.main_checkout,
        &spawn_cwd,
        &env,
        &unset,
    )
    .await?;
    let spawned = insert_and_spawn(app, id, session, &cmd, &spawn_cwd, &env, &unset).await?;

    started(app, id, spawned.handle).await;
    // Top the pool back up, after the pty rather than before it: a cut competing
    // with the agent's own boot for the disk is the one moment it must not. Spawned,
    // so this request does not wait for it — and a no-op when the pool is already
    // full or turned off.
    crate::spare::refill_soon(app);
    Ok(id)
}

/// One run over a PR, in the shape every such spawn shares.
///
/// Four spawns — fix-pr, `/resolve`, the resolve run and the two posting runs —
/// each built the `claude --session-id --settings` argv, rendered a prompt to the
/// config dir and set `pending_prompt` for the `SessionStart` hook to type. They
/// drifted apart in the one place it mattered: two of them set the prompt *after*
/// `spawn_session` under a fresh lock, which is the window `insert_and_spawn`
/// documents — a hook landing in it took the prompt and dropped it. [`spawn_run`]
/// consumes this and sets everything on the record before the process exists.
pub struct RunSpec {
    /// The `Pass` command the session carries.
    pub command: String,
    /// The skill the run is, typed as its first line with `args`
    /// ([`crate::agent::Agent::skill_line`]).
    pub skill: String,
    pub args: String,
    /// The agent it runs on.
    pub agent: crate::agent::Agent,
    /// What the automation rule asks for; empty for a press.
    pub launch: crate::agent::Launch,
    /// Variables the run needs beyond the checkout's own and the daemon's.
    pub extra_env: Vec<(String, String)>,
    /// A first turn the repo chose in place of the skill line, typed as written.
    /// A review's `review_prompt`; `None` for every pass that only has ours.
    pub prompt: Option<String>,
}

impl RunSpec {
    /// The session record for this run, as it goes into the map. Pure, so the one
    /// property the whole struct exists for — the prompt is on the record before
    /// the spawn — is testable without a `claude` to spawn.
    fn session(&self, id: SessionId, workspace: &str, path: PathBuf, pr: u64) -> Session {
        let mut session = Session::new(
            id,
            workspace.to_string(),
            path,
            Some(Pass {
                pr,
                command: self.command.clone(),
            }),
        );
        session.pending_prompt = Some(
            self.prompt
                .clone()
                .unwrap_or_else(|| self.agent.skill_line(&self.skill, &self.args))
                .into(),
        );
        session.agent = self.agent;
        session.launch = self.launch.clone();
        session
    }
}

/// The environment a run is handed, and nothing more.
///
/// Extracted because this is the seam that decides *which* credential a run holds,
/// and it used to be `app.token`: the whole API, handed to the pass whose input is
/// other people's review comments. `ask` is `None` for a run with nobody to ask.
/// It goes in the environment rather than the prompt, because prompt text lands in
/// a transcript and a pty buffer.
pub(crate) fn run_env(
    cfg: &crate::config::Config,
    cwd: &Path,
    id: SessionId,
    ask: Option<&str>,
    extra: &[(String, String)],
) -> (Vec<(String, String)>, Vec<&'static str>) {
    #[expect(
        clippy::disallowed_methods,
        reason = "this is the one call the lint funnels every spawner into"
    )]
    let (mut env, unset) = crate::launch::session_env(cfg, cwd, id, ask);
    env.extend(extra.iter().cloned());
    (env, unset)
}

/// The argv for `session`'s agent, once its record and environment exist.
///
/// **After both on purpose.** Codex's flags are asked of the `codex` that this
/// session's `PATH` finds, and its first prompt is its argv rather than typed, so
/// a site that built its argv first (every one did) would hand it the
/// daemon's `PATH` and an empty first turn.
///
/// The ids are translated here. Claude Code's are the daemon's until `/clear` or
/// an in-pane `/resume` moves it to another, which `SessionStart` reports. Codex's
/// is the one it chose, learned from a hook, and a session that never had a turn
/// has none: it starts afresh, which is also what it has to continue. A fork gets
/// an id of its own from either, so the parent's is spent here and the fork's is
/// the daemon's (Claude Code) or learned later (Codex).
async fn agent_argv(
    session: &mut Session,
    begin: Source,
    main: &Path,
    cwd: &Path,
    env: &[(String, String)],
    unset: &[&'static str],
) -> Result<Vec<String>> {
    use crate::agent::Start;
    let agent = session.agent;
    let theirs = match begin {
        Source::New(_) => None,
        Source::Resume(p) | Source::Fork(p) => session
            .agent_session_id
            .clone()
            .or_else(|| (!agent.names_its_own_session()).then(|| p.to_string())),
    };
    if matches!(begin, Source::Fork(_)) {
        session.agent_session_id = None;
    }
    let start = match (begin, theirs.as_deref()) {
        (Source::Resume(_), Some(t)) => Start::Resume(t),
        (Source::Fork(_), Some(t)) => Start::Fork(t),
        _ => Start::New,
    };
    let prompt = if agent.hooks_wait_for_a_prompt() {
        session.first_prompt()
    } else {
        None
    };
    let flags = {
        let (main, at) = (main.to_path_buf(), cwd.to_path_buf());
        let (env, unset) = (env.to_vec(), unset.to_vec());
        crate::proc::run_blocking("reading the agent's flags", move || {
            crate::launch::session_flags(agent, &main, &at, &env, &unset)
        })
        .await??
    };
    let mut flags = flags;
    flags.extend(agent.launch_flags(&session.launch));
    Ok(disclaimed(agent.argv(
        session.id,
        start,
        flags,
        prompt.as_deref(),
    )))
}

/// On macOS, the agent's argv behind `orch exec-disclaimed --`, so the agent is
/// its own responsible process and a permission prompt names it, not the app.
/// `orch`'s `disclaim` module says why and how; elsewhere, and without an `orch`
/// beside the daemon, the argv as it was.
fn disclaimed(argv: Vec<String>) -> Vec<String> {
    if !cfg!(target_os = "macos") {
        return argv;
    }
    let Some(orch) = crate::update::orch_binary() else {
        return argv;
    };
    let mut out = vec![
        orch.to_string_lossy().into_owned(),
        "exec-disclaimed".to_string(),
        "--".to_string(),
    ];
    out.extend(argv);
    out
}

/// Start a run over a PR in `workspace`: an ordinary session, typed one line.
///
/// Headed, not `-p`: a run you can watch, answer and take over mid-flight. The
/// guard tables decide whether a run may start; none of them depended on the run
/// being invisible. The line the `SessionStart` hook types is a skill invocation
/// (`/orchd:<command> <pr>`), so nothing is written into the checkout being
/// driven.
///
/// **`id` is the caller's to mint, and that is the whole reason it is a parameter
/// rather than a `Uuid::new_v4()` here.** Every run has a record of the daemon's
/// own beside the session — `automation.by_pr` — and each caller used to write
/// it *after* this returned. A `claude` that dies at
/// once, on a bad `--settings` or the version gate, is reaped before that write
/// lands, and [`watch_session_exit`] then goes looking for a run to settle and
/// finds nothing, and `fix_pr::start` carried a compensating re-check for exactly
/// this. So the caller mints the id, writes its record under
/// it, and takes the record back out if this returns `Err` — the same ordering
/// [`insert_and_spawn`] documents for the session record itself.
pub(crate) async fn spawn_run(
    app: &Arc<AppState>,
    workspace: &str,
    pr: u64,
    id: SessionId,
    spec: RunSpec,
) -> Result<SessionId> {
    let path = app
        .workspace_path(workspace)
        .await
        .context("worktree vanished")?;

    let mut session = spec.session(id, workspace, path.clone(), pr);
    // Minted with the session so the same value goes into the environment and onto
    // the record: the agent reads `ORCH_ASK_TOKEN`, and `/ask`/`/wait` check it
    // against `session.ask_token`.
    //
    // **Every run gets one**, the way every other session does. A fix run went
    // without, as the narrower surface, and that cut it off from `orch` entirely:
    // a manager could `orch tell` it, and it had no way to answer, ask or reach
    // anything back.
    let tok = session.ask_token.clone();
    // A narrow credential, no broad one: an ask is authenticated against this
    // session and opens nothing else, which is what keeps "the daemon owns
    // outward writes" an API rule rather than a sentence in a prompt this run's own
    // input could argue with.
    // Off the runtime — see the note in `spawn_session`.
    let (env, unset) = {
        let (app, at, extra) = (app.clone(), path.clone(), spec.extra_env.clone());
        crate::proc::run_blocking("reading the session environment", move || {
            run_env(&app.cfg, &at, id, Some(&tok), &extra)
        })
        .await?
    };

    // Through `agent_argv` like every other spawn: it carries the hooks and the
    // vendored skills, and those are per *invocation*, so a run that built its own
    // argv would be the one session on the board without them.
    let fresh = Source::New(session.agent);
    let cmd = agent_argv(
        &mut session,
        fresh,
        &app.cfg.main_checkout,
        &path,
        &env,
        &unset,
    )
    .await?;
    let spawned = insert_and_spawn(app, id, session, &cmd, &path, &env, &unset).await?;

    started(app, id, spawned.handle).await;
    Ok(id)
}

/// Start a headless `fix-pr` run pinned to the PR's head branch.
///
/// §8 writes this as a headless `--worktree` run, but `--worktree`
/// always cuts a fresh branch from `upstream/develop` while the same section
/// requires a worktree "pinned to that PR's head branch". The branch wins: the
/// worktree is created here and the run happens inside it.
pub async fn spawn_fix_pr_session(
    app: &Arc<AppState>,
    pr: u64,
    head_ref: &str,
    id: SessionId,
    located: &Located,
    by: Option<&crate::trigger::Action>,
) -> Result<SessionId> {
    // One agent per worktree. `ensure_pr_worktree` hands back the worktree a
    // review session is already sitting in, so spawning here unconditionally puts
    // two agents on one index, and fix-pr's first move is a rebase. Refusing is
    // the honest answer of the three: reusing that session silently would leave
    // it running someone else's instructions, and retargeting it mid-flight is
    // not the daemon's call. Finish the review and press fix again, or tell that
    // session to fix the build yourself.
    if let Some(ws) = branch_busy(app, located).await {
        bail!("{ws} already has a live session for #{pr}; finish or close it first");
    }

    let workspace = ensure_pr_worktree_at(app, pr, head_ref, located).await?;

    /* **The instructions are a skill, and what the prompt substituted the
    environment carries.** `/orchd:fix-pr` is one typed line, so the six values
    `commands/fix-pr.md` had rendered into it need another way in — and for this
    run that way is not a context route. The daemon is already building this
    run's environment, so a route would be a second way to read four values it
    holds at that moment. (A fix run went without an ask token at the time this
    was decided; it has one now, like every session, and the reason stands
    without it.) `triage` went the other way: its context is a fetch the daemon
    would otherwise repeat.

    Being a skill is also what makes it work when *you* type `/orchd:fix-pr 42`
    in a checkout the daemon never started: the file names a fallback for each
    variable, which a prompt file rendered per run could not have. */
    let (login, base_ref, may_push) = {
        let inner = app.inner.read().await;
        let viewer = inner.viewer.clone().unwrap_or_default();
        (
            inner.viewer.clone(),
            inner.pr(pr).map(|p| p.base_ref.clone()),
            inner
                .pr(pr)
                .is_some_and(|p| p.push_refusal(&viewer).is_none()),
        )
    };
    let mut extra_env = vec![
        // Parallel runs collide on ports and docker resource names, so each gets
        // its own compose project and port base (§8).
        ("COMPOSE_PROJECT_NAME".to_string(), format!("orchd-pr-{pr}")),
        (
            "ORCHD_PORT_BASE".to_string(),
            (20000 + (pr % 1000) * 20).to_string(),
        ),
        (crate::skills::VAR_PR.to_string(), pr.to_string()),
        // Not `upstream_ref` as configured: the run rebases onto the PR's *own*
        // base when the poller knows it, which is what `rebase_target` decides.
        (
            crate::skills::VAR_UPSTREAM.to_string(),
            rebase_target(
                &app.cfg.upstream_ref,
                &app.cfg.upstream_remote,
                base_ref.as_deref(),
            ),
        ),
        (
            crate::skills::VAR_UPSTREAM_REMOTE.to_string(),
            app.cfg.upstream_remote.clone(),
        ),
        // The guard table already asked this, so it is `yes` on every run that got
        // here; set from the poll rather than assumed, so a second caller of this
        // function cannot hand a run a `yes` nobody checked.
        (
            crate::skills::VAR_MAY_PUSH.to_string(),
            if may_push { "yes" } else { "no" }.to_string(),
        ),
    ];
    /* Omitted rather than empty when the poller has not run yet, and that turns a
    refusal into a degradation: rendering the prompt *failed* the spawn here
    ("no GitHub login yet"), where the skill asks `gh api user` for it. */
    if let Some(login) = login {
        extra_env.push((crate::skills::VAR_LOGIN.to_string(), login));
    }

    // Headed, not `-p`: a run you can watch, answer and take over mid-flight, the
    // same shape as /resolve. The guard table is what decides whether the run may
    // start (§8); it never depended on the run being invisible.
    let spec = RunSpec {
        command: Pass::FIX_PR.to_string(),
        skill: Pass::FIX_PR.to_string(),
        args: pr.to_string(),
        agent: run_agent(app, by).await?,
        launch: by.map(|a| a.launch()).unwrap_or_default(),
        extra_env,
        prompt: by.map(|a| a.line(a.agent, Some(pr), None)),
    };
    spawn_run(app, &workspace, pr, id, spec).await
}

/// The agent of a run: the one its rule names, else the checkout's default. A rule's
/// choice is not remembered as your last pick.
pub(crate) async fn run_agent(
    app: &Arc<AppState>,
    by: Option<&crate::trigger::Action>,
) -> Result<crate::agent::Agent> {
    match by {
        Some(a) => {
            app.inner.read().await.installed(a.agent)?;
            Ok(a.agent)
        }
        None => Ok(app.agent_for(None).await?),
    }
}

/// The ref a per-PR run rebases onto: the PR's *own* base branch on the upstream
/// remote, not the daemon's global `upstream_ref`.
///
/// A PR opened against a release branch, an LTS branch, or stacked on another
/// branch has a base that is not the configured default. Rebasing it onto
/// `upstream_ref` regardless then force-pushes history rebased onto the wrong
/// ancestor — silently, since the rebase usually succeeds mechanically. Falls back
/// to the configured base when the PR is not in the poll or GitHub named no base,
/// which for a normal PR is identical to it (`upstream_remote`/`base_ref` ==
/// `upstream_ref`), so nothing changes for the ordinary case.
pub(crate) fn rebase_target(
    upstream_ref: &str,
    upstream_remote: &str,
    base_ref: Option<&str>,
) -> String {
    match base_ref {
        Some(b) if !b.is_empty() => format!("{upstream_remote}/{b}"),
        _ => upstream_ref.to_string(),
    }
}

/// The worktree that makes this PR's branch busy, if one does.
///
/// The single definition of "busy", because the guard and the spawn had two. The
/// guard asked `is_busy()` (mid-turn) while the spawn enforces `is_live()` (any
/// open session), so an idle session on the branch passed a guard whose own
/// refusal says "live session" and was then refused at the spawn — after the run
/// had been announced. `is_live` is the operative rule: fix-pr rebases, and a
/// session sitting at its prompt is one you are still working in.
///
/// A tree on a *different* branch of the same name is nobody working on this PR,
/// so a PR whose head is not the local namesake (`PrPlace::Foreign`) answers
/// `None` here and is refused by name where its tree would be cut.
pub async fn branch_busy(app: &Arc<AppState>, located: &Located) -> Option<String> {
    let PrPlace::Worktree { ws, .. } = &located.place else {
        return None;
    };
    (!app.live_sessions_in(ws).await.is_empty()).then(|| ws.clone())
}
/// The worktree for a PR's head branch, created if absent.
pub async fn ensure_pr_worktree(app: &Arc<AppState>, pr: u64, head_ref: &str) -> Result<String> {
    let located = locate_pr(app, pr, head_ref).await?;
    ensure_pr_worktree_at(app, pr, head_ref, &located).await
}

/// [`ensure_pr_worktree`] for a press that has already located the PR: one read
/// per press, so the gate and the cut cannot each see a different place.
pub async fn ensure_pr_worktree_at(
    app: &Arc<AppState>,
    pr: u64,
    head_ref: &str,
    located: &Located,
) -> Result<String> {
    /* **The name is not enough to find the PR's branch here.** Every lookup below —
    the tree holding the branch, main being on it, the local branch to check out —
    asks by name, and a PR from a repository that is not one of this checkout's
    remotes, or one whose local namesake tracks another remote, would be attached
    to that other branch: its review written against your code, its fix pushed
    from your work. Refused by name before any of them runs. */
    let (recorded, on_main) = match &located.place {
        PrPlace::Foreign(why) => bail!("{}", cannot_open_pr(pr, why)),
        PrPlace::Worktree { ws, path } if path.is_dir() => return Ok(ws.clone()),
        PrPlace::Worktree { ws, path } => (Some((ws.clone(), path.clone())), false),
        PrPlace::Main => (None, true),
        PrPlace::Nowhere => (None, false),
    };

    // A record whose tree is gone keeps its name and its path, and the arms below
    // cut it again there, on this PR's head ref. That is the same repair
    // `worktree::revive` does for a resumed session, reached from the other side.
    let (name, mut path) = recorded.unwrap_or_else(|| {
        let name = format!("pr-{pr}");
        let path = app.cfg.worktree_path(&name);
        (name, path)
    });
    validate_worktree_name(&name)?;
    if !path.exists() {
        // Main holding this very branch is the one case where cutting the tree and
        // freeing main are the same act; `carry::free_pr_branch` has why, and the
        // lock it takes.
        if on_main {
            if let Some(ws) = crate::carry::free_pr_branch(app, pr, head_ref, &name, &path).await? {
                return Ok(ws);
            }
        }
        // The repo's own `WorktreeCreate` if it has one, ours if not. It cuts from a
        // base of its own, so the tree is then put on the PR's head ref.
        path = crate::worktree::create_worktree(
            app,
            &name,
            &path,
            crate::worktree::Want::Existing {
                branch: head_ref,
                from: located.from.as_deref(),
            },
            Board::Loud,
        )
        .await?;
    }
    app.register_worktree(&name, path, Some(head_ref.to_string()))
        .await;
    Ok(name)
}

pub use crate::worktree::validate_worktree_name;

/// Drop terminal escapes, so what is left is what a person would have read.
///
/// The destination is a bar, not a terminal: a raw CSI in the middle of a sentence
/// is line noise, and an OSC title sequence would swallow the sentence after it.
/// Handles the two shapes anything prints on its way out — `ESC [ … <@-~>` and
/// `ESC ] … <BEL|ESC \>` — and drops a lone `ESC` with whatever followed it.
fn strip_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                for c in chars.by_ref() {
                    if c == '\u{7}' || c == '\u{1b}' {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The ring buffer, once the reader has had its chance at it.
///
/// **`wait()` resolves on the child being reaped, not on its output arriving.** The
/// pty reader is its own blocking thread, so a program that prints a line and exits
/// at once is a race: about one run in six, the snapshot is still empty when the
/// exit watcher reads it, and the bar then says the agent "exited at once (1) and
/// said nothing" about an agent that said exactly what was wrong. Reproduced by
/// running `an_agent_that_dies_at_once_reports_what_it_said` six times; `pty.rs`'s
/// own test already polls for this and the daemon did not.
///
/// Bounded and early-exiting, so the ordinary case — output already there — waits
/// for nothing at all, and the case that waits the full budget is an agent that
/// really did print nothing, where a fifth of a second before a message nobody is
/// blocking on is invisible.
async fn drained(handle: &Arc<PtyHandle>) -> Vec<u8> {
    const PATIENCE: std::time::Duration = std::time::Duration::from_millis(200);
    let deadline = std::time::Instant::now() + PATIENCE;
    loop {
        let seen = handle.snapshot();
        if !seen.is_empty() || std::time::Instant::now() >= deadline {
            return seen;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// The one line of a dead agent's output worth putting in front of a person.
///
/// **The first line with anything in it, not the last.** A program that cannot
/// start says why in its first sentence and then spends four more telling you how
/// to fix it — the shadowing npm shim that prompted this opens with `Error: claude
/// native binary not installed.` and ends on `Or reinstall without
/// --ignore-scripts` — so the tail is the least useful part of the buffer.
///
/// Bounded, because the bar is one line tall and the ring holds ~3600 of them.
fn agent_complaint(buf: &[u8]) -> Option<String> {
    const MAX: usize = 200;
    let text = String::from_utf8_lossy(buf);
    let clean = strip_escapes(&text);
    let line = clean.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(if line.chars().count() > MAX {
        line.chars().take(MAX).collect::<String>() + "\u{2026}"
    } else {
        line.to_string()
    })
}

/// The tail every spawn shares: arm the one exit observer, re-check the agent
/// version, and tell the page.
///
/// **One call because it was four copies and one of them was short.** The story
/// filer armed the watcher and notified but never asked `update::refresh_detached`,
/// so a spawn that was in every other way a run of its own quietly skipped the
/// version check. A tail that is spelled out at each site is a tail that drifts at
/// one of them, and the one it drifts at is whichever was written last.
///
/// Not folded into [`insert_and_spawn`], which would make it unforgettable, for
/// one reason: `spawn_session` does `reclaim_main` between the insert and this,
/// and that ordering is load-bearing — see the comment there.
pub(crate) async fn started(app: &Arc<AppState>, id: SessionId, handle: Arc<PtyHandle>) {
    let agent = app.inner.read().await.sessions.get(&id).map(|s| s.agent);
    if agent.is_some_and(|a| a.hooks_wait_for_a_prompt()) {
        watch_ready(app.clone(), id, handle.clone());
    }
    if agent.is_some_and(|a| a.waits_in_its_title()) {
        watch_waits(app.clone(), id, handle.clone());
    }
    watch_status(app.clone(), id, handle.clone());
    watch_session_exit(app.clone(), id, handle);
    crate::update::refresh_detached(app);
    app.notify().await;
}

/// How long a Codex pane must stay still before its prompt box is taken as up.
const READY_QUIET: std::time::Duration = std::time::Duration::from_millis(800);
/// And the longest it is waited for, so a pane that never settles still opens.
const READY_AT_MOST: std::time::Duration = std::time::Duration::from_secs(10);

/// A Codex session's `SessionStart`, which Codex does not send until a prompt is.
///
/// Measured on 0.162.1: nothing fires while the TUI sits at an empty prompt, so a
/// Codex session would read `starting` until you typed, and a line the daemon has
/// to type for it (`orch new --prompt`, a run handed to a live pane) had no moment
/// to go in at. A prompt known at spawn goes in the argv instead
/// ([`crate::agent::Agent::hooks_wait_for_a_prompt`]); this is for the rest.
///
/// The signal is the pty: drawn, then still. **Typed too early, a line is lost**,
/// which a probe that wrote after a fixed second showed: nothing fired at all. So
/// it waits for the first output and then for [`READY_QUIET`] of none, bounded by
/// [`READY_AT_MOST`] for a pane that keeps redrawing.
fn watch_ready(app: Arc<AppState>, id: SessionId, handle: Arc<PtyHandle>) {
    tokio::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        let mut out = handle.subscribe();
        // Subscribed only once `started` runs, after the spawn, so a Codex that drew
        // its prompt first has already said everything it will: that output is in
        // the ring, and waiting for more read as `starting` for the whole 30s.
        if handle.snapshot().is_empty() {
            let drew = tokio::time::timeout(std::time::Duration::from_secs(30), out.recv()).await;
            if matches!(drew, Ok(Err(RecvError::Closed))) {
                return;
            }
        }
        let began = std::time::Instant::now();
        loop {
            match tokio::time::timeout(READY_QUIET, out.recv()).await {
                Err(_) => break,
                Ok(Err(RecvError::Closed)) => return,
                Ok(_) if began.elapsed() > READY_AT_MOST => break,
                Ok(_) => {}
            }
        }
        if !handle.is_alive() {
            return;
        }
        let typed = {
            let mut inner = app.inner.write().await;
            let Some(s) = inner.sessions.get_mut(&id) else {
                return;
            };
            // A relocation reuses the id; only the watcher of the pty the record
            // still holds may speak for it, the rule `watch_session_exit` keeps.
            if !s.pty.as_ref().is_some_and(|p| Arc::ptr_eq(p, &handle)) {
                return;
            }
            s.opened();
            s.first_prompt()
        };
        if let Some(line) = typed {
            crate::state::send_line(&handle, &line);
        }
        app.notify().await;
    });
}

/// How long a prompt has to stand before it is a wait.
///
/// **A command another hook approves is reported blocked too**, for 30 ms, measured on
/// Claude Code 2.1.355 with a hook that answers at once. A row that turned amber for it
/// would call you to a prompt that is gone.
const BLOCKED_SETTLE: std::time::Duration = std::time::Duration::from_millis(300);

/// Follow what the agent reports about itself ([`crate::osc`]).
///
/// Armed for every agent, and silent for one that never reports: the hooks and
/// [`watch_waits`] then have the state alone.
fn watch_status(app: Arc<AppState>, id: SessionId, handle: Arc<PtyHandle>) {
    tokio::spawn(async move {
        let mut said = handle.status();
        loop {
            let status = said.borrow_and_update().clone();
            if matches!(status, Some(Status::Blocked { .. })) {
                match tokio::time::timeout(BLOCKED_SETTLE, said.changed()).await {
                    Err(_) => {}
                    Ok(Ok(())) => continue,
                    Ok(Err(_)) => return,
                }
            }
            if let Some(status) = status {
                let heard = {
                    let mut inner = app.inner.write().await;
                    let Some(s) = inner.sessions.get_mut(&id) else {
                        return;
                    };
                    // The rule `watch_ready` keeps: only its own pty's watcher speaks.
                    if !s.pty.as_ref().is_some_and(|p| Arc::ptr_eq(p, &handle)) {
                        return;
                    }
                    s.agent_says(&status)
                };
                match heard {
                    Heard::Nothing => {}
                    Heard::Moved => app.notify().await,
                    Heard::CutShort => note_interrupt(&app, id).await,
                }
            }
            if said.changed().await.is_err() {
                return;
            }
        }
    });
}

/// Move a session off `Working` because you just cut its turn short.
///
/// **No hook says it.** Claude Code's `Stop` hook does not fire on a user
/// interrupt, and the `idle_prompt` notification did not arrive either — so without
/// this the session sits in `Working` until it happens to finish a *later* turn, and
/// a conversation you abandoned mid-thought sits there for good. The pane is where
/// the escape is typed, so the pane says it at once; the agent's own report
/// ([`watch_status`]) says it too, for an escape that did not come through a pane.
///
/// **And out of a question or a permission prompt.** An escape there rejects the
/// tool and interrupts the turn, and then no hook fires: `PostToolUse` skips a
/// rejected tool and `Stop` skips an interrupt. The session sat on "needs
/// permission" until your next prompt. An escape at the plain prompt dismisses
/// something and is not a turn ending, so `Ready` and a finished turn stay.
pub async fn note_interrupt(app: &Arc<AppState>, id: SessionId) {
    {
        let mut inner = app.inner.write().await;
        match inner.sessions.get_mut(&id) {
            Some(s)
                if match s.state {
                    State::Working => true,
                    State::YourTurn { reason, .. } => reason.awaits_an_answer(),
                    _ => false,
                } =>
            {
                // The wait was on the tool the escape just rejected.
                s.waits_on_tool = None;
                s.set_state(State::YourTurn {
                    since: std::time::SystemTime::now(),
                    reason: TurnReason::Interrupted,
                })
            }
            _ => return,
        }
    }
    app.notify().await;
    // An escaped turn sends no `Stop`, so this is the only moment it is known to
    // be over, and a message that waited for it goes in now.
    app.deliver_inbox(id).await;
    app.tell_unread_soon(id);
}

/// Follow the pane's title for an agent that says there, and nowhere else, that it
/// waits on you ([`crate::agy::WaitTitle`]).
///
/// It ends with the process, since the handle held here keeps the channel open, or as
/// soon as the record holds another pty, the rule `watch_ready` keeps.
fn watch_waits(app: Arc<AppState>, id: SessionId, handle: Arc<PtyHandle>) {
    tokio::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        let mut out = handle.subscribe();
        let mut title = crate::agy::WaitTitle::default();
        // What was drawn before this subscribed is in the ring.
        let mut said = title.read(&handle.snapshot());
        loop {
            // One that reports its state says more there, and says it exactly.
            if handle.status().borrow().is_some() {
                return;
            }
            if let Some(waiting) = said {
                let mut inner = app.inner.write().await;
                let Some(s) = inner.sessions.get_mut(&id) else {
                    return;
                };
                if !s.pty.as_ref().is_some_and(|p| Arc::ptr_eq(p, &handle)) {
                    return;
                }
                let moved = s.title_says_waiting(waiting);
                drop(inner);
                if moved {
                    app.notify().await;
                    if !waiting {
                        tokio::spawn(settle_a_refusal(app.clone(), id));
                    }
                }
            }
            said = tokio::select! {
                _ = handle.wait() => return,
                got = out.recv() => match got {
                    Ok(bytes) => title.read(&bytes),
                    // Fell behind, so the title may have gone by: the ring has it.
                    Err(RecvError::Lagged(_)) => {
                        title = Default::default();
                        title.read(&handle.snapshot())
                    }
                    Err(RecvError::Closed) => return,
                },
            };
        }
    });
}

/// How long after an Antigravity wait ended its transcript is asked whether it was a no.
const REFUSAL_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// End the turn when the answer to an Antigravity permission prompt was no.
///
/// The title reads the same for a yes and a no, and a no fires no hook, so the row
/// would read `Working` until the next prompt. The transcript has it
/// ([`crate::agy::is_refusal`]). Read for a moment only: any other answer is followed
/// by hooks.
async fn settle_a_refusal(app: Arc<AppState>, id: SessionId) {
    let began = std::time::Instant::now();
    while began.elapsed() < REFUSAL_WITHIN {
        let path = {
            let inner = app.inner.read().await;
            match inner.sessions.get(&id) {
                Some(s) if matches!(s.state, State::Working) => s.transcript_path.clone(),
                _ => return,
            }
        };
        let Some(path) = path else { return };
        let no =
            crate::proc::run_blocking("reading the answer to a permission prompt", move || {
                crate::store::agy_was_refused(&path)
            })
            .await
            .unwrap_or(false);
        if no {
            app.with_session(id, |s| {
                if matches!(s.state, State::Working) {
                    s.wait_for(TurnReason::Interrupted);
                }
            })
            .await;
            app.notify().await;
            // No `Stop` will hand these over, as after an escape.
            app.deliver_inbox(id).await;
            app.tell_unread_soon(id);
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// The one observer of a session's pty exit: it settles the record and dispatches
/// whatever that session's pass owes on its way out. Every spawner arms it: a
/// spawner that armed a watcher of its own once left a run whose end nothing
/// settled.
pub(crate) fn watch_session_exit(app: Arc<AppState>, id: SessionId, handle: Arc<PtyHandle>) {
    tokio::spawn(async move {
        let code = handle.wait().await;
        /* What this session *was*, read while the lock is already held and acted on
        below. A run's end is owed to the module that started it — a fix run's
        verdict to `fix_pr` — and this is the
        only place that learns a pty is over, which is why the news is *published*
        here rather than dispatched by name. `state::RunObserver` says why that
        inversion is the shape and a hook on `RunSpec` is not. */
        let mut ended: Option<crate::state::RunExit> = None;
        // The run's own account is the daemon's record rather than a feature's, so
        // it is closed here: nothing else would ever notice that the thing working
        // through it had stopped, and threads left `pending` then read as imminent
        // for as long as the daemon runs.
        // A turnless interactive session leaves nothing to come back to, so rather
        // than archive an empty row it is forgotten outright — and its headers-only
        // transcript is deleted here, outside the lock. `(cwd, recorded)` is what
        // finds the file.
        let mut forget: Option<(PathBuf, Option<PathBuf>)> = None;
        /* **The file, not the flag, says whether there was a conversation.**
        `had_a_turn` is set by hooks, and a session whose hooks never reached the
        daemon reads as turnless however long you worked in it — so this used to
        forget the row and delete the transcript of a real conversation. Asked of
        the disk before the lock, off the runtime; a read that fails counts as a
        conversation, because the cost of being wrong here is somebody's work. */
        let on_disk = {
            let looks_empty = app
                .inner
                .read()
                .await
                .sessions
                .get(&id)
                .filter(|s| s.pass.is_none() && !s.had_a_turn)
                .map(|s| (s.cwd.clone(), s.transcript_path.clone()));
            match looks_empty {
                Some((cwd, recorded)) => {
                    crate::proc::run_blocking("reading a closed session's transcript", move || {
                        crate::store::has_conversation(id, &cwd, recorded.as_deref())
                    })
                    .await
                    .unwrap_or(true)
                }
                None => false,
            }
        };
        // Quit for a fold, or killed from outside: either way the conversation is
        // coming back to this workspace. See `crate::sleep` and `Session::killed`.
        let mut coming_back = false;
        let workspace = {
            let mut inner = app.inner.write().await;
            // A relocation resumes under the *same id*, so by the time this wakes the
            // record may already describe a live session at another path — one that
            // installed its own pty and its own watcher. Settling it here would flip
            // it to `Exited` and, because `release_main` keys on the id, hand main's
            // claim back out from under it. The pty is the identity that distinguishes
            // them: only the watcher whose handle is still the session's own may
            // decide the session is over.
            if let Some(cur) = inner.sessions.get(&id).and_then(|s| s.pty.as_ref()) {
                if !Arc::ptr_eq(cur, &handle) {
                    return;
                }
            }
            match inner.sessions.get_mut(&id) {
                Some(s) => {
                    // It died before its prompt, with a line it was woken for unread.
                    let unread = matches!(s.state, State::Starting) && !s.inbox.is_empty();
                    if s.state.is_live() {
                        s.set_state(State::Exited);
                    }
                    // The process is reaped, so the number is free for the kernel
                    // to hand out again — and the next start kills whatever a
                    // record's pid names. See `store::SessionRecord::pid`.
                    s.pid = None;
                    // Claude Code ends its background commands with itself, and no
                    // notice for them reaches a transcript nobody is writing.
                    s.background.clear();
                    /* **A signal orchd did not send.** Every stop orchd makes goes
                    through `kill_gracefully`, which marks the handle first, and a
                    shutdown is its own kill; anything else that ends the agent with
                    a signal came from outside, and the usual sender is memory
                    pressure. */
                    if handle.killed_by_signal()
                        && !handle.stopped_deliberately()
                        && !s.asleep
                        && !app.shutting_down.load(std::sync::atomic::Ordering::SeqCst)
                    {
                        s.killed = Some(crate::model::Killed::Outside);
                        tracing::warn!(session = %id, "killed by a signal orchd did not send; resume it from its pane");
                    }
                    coming_back = s.asleep || s.killed.is_some();
                    // Ended by itself. A deliberate stop is a restart, a move, a sleep
                    // or the app closing as often as a close, and `api::kill_session`
                    // ends the grants for the close.
                    let over = !coming_back
                        && !handle.stopped_deliberately()
                        && !app.shutting_down.load(std::sync::atomic::Ordering::SeqCst);
                    // An exit is an answer too: whatever auto-resume meant for
                    // this session, it has run and stopped since.
                    app.resume_settled(id);
                    if let Some(pass) = &s.pass {
                        ended = Some(crate::state::RunExit {
                            session: id,
                            pass: pass.clone(),
                        });
                    }
                    // Last chance to find the conversation. A session closed
                    // between two `Stop`s can be carrying a transcript path
                    // Claude Code reported and never wrote to, and once it is
                    // archived nothing else goes looking.
                    crate::store::pin_transcript(s.id, &s.cwd, &mut s.transcript_path);
                    let ws = s.workspace.clone();
                    // A session that never had a turn is an empty pane, not a
                    // conversation: keeping its row and header file would only
                    // offer a resume that exits instantly and a fork that dies in a
                    // fresh worktree. A session started as a pass is exempt — a run
                    // that never got going keeps its row and its pane, so what it
                    // printed on the way down can still be read.
                    if on_disk && !s.had_a_turn {
                        s.had_a_turn = true;
                        tracing::warn!(
                            session = %id,
                            "no hook ever reported a turn, but the transcript has one; kept"
                        );
                    }
                    if s.pass.is_none() && !s.had_a_turn {
                        forget = Some((s.cwd.clone(), s.transcript_path.clone()));
                        inner.sessions.remove(&id);
                        if inner.triggers.started(id) {
                            inner.with_triggers("a session never began", |s, _| s.never_began(id));
                        }
                    } else if unread && inner.triggers.started(id) {
                        inner.with_triggers("a session did not wake", |s, _| s.never_woke(id));
                    }
                    if over {
                        inner.end_rename_grants(id);
                    }
                    Some(ws)
                }
                None => None,
            }
        };
        if let Some((cwd, recorded)) = forget {
            crate::store::delete_transcript(id, &cwd, recorded.as_deref());
            tracing::info!(session = %id, "closed before its first turn; forgotten");
            /* A pane you opened and closed and an agent that cannot start are the
            same exit to everything above: turnless, so the row, the transcript and
            the tree all go. The difference is *why*, and without it the second case
            is completely silent — a `claude` shadowed on PATH by a broken install
            took every press of the new-worktree button and left nothing on screen,
            no row, no pane, no message.

            Two conditions, and both are needed. A non-zero code is the failure; and
            `stopped_deliberately` excludes the kill button, which ends a session by
            `SIGKILL` and so produces a failure code of exactly this shape. What the
            agent printed is the useful half — it is the binary's own sentence about
            itself — so the tail of the ring buffer travels with the report. */
            if code != 0 && !handle.stopped_deliberately() {
                let said = agent_complaint(&drained(&handle).await);
                let mut inner = app.inner.write().await;
                inner.agent_error = Some(match said {
                    Some(line) => format!("the agent exited at once ({code}): {line}"),
                    None => format!("the agent exited at once ({code}) and said nothing"),
                });
            }
            /* And the tree it opened in, which is the half that leaked. Forgetting
            the row left a worktree on disk with nothing pointing at it: 32 of the
            61 trees on the machine this was written for, and the retention timer
            could not date any of them because the record that dates a tree is
            the one just deleted. A session and the worktree cut for it are one
            thing, so they end together.

            Through the ordinary preflight, which is what makes it safe without a
            second set of rules: a tree holding uncommitted or unpushed work
            refuses, and so does one a *second* session is still live in — the
            case that matters, since two conversations can share a worktree.

            Not gated on `spawn_cut_worktree`: that flag is only ever set on the
            agent-spawn path, so every worktree session you start from the rail
            has it false, which is exactly the population this is for. The
            preflight is the authorisation instead. Same switch as the timer:
            `0` means the daemon never removes a worktree by itself. */
            /* **Only when no other record points at the tree.** A worktree outlives
            the conversations in it, and teardown archives every one it finds there
            before it removes the tree — so an empty pane opened beside a stopped
            conversation took that conversation's tree with it, unasked. A tree
            somebody else's record names is `reap_old`'s to judge, on its clock. */
            let shared = match workspace.as_deref() {
                Some(ws) => app
                    .inner
                    .read()
                    .await
                    .sessions
                    .values()
                    .any(|s| s.workspace == ws),
                None => false,
            };
            if app.settings().worktree_retention_days > 0 && !shared {
                if let Some(ws) = workspace.as_deref() {
                    if ws != MAIN && ws != PENDING_WORKTREE {
                        match crate::worktree::teardown(&app, ws).await {
                            Ok(_) => tracing::info!(
                                workspace = %ws,
                                "removed the worktree it opened in, having left nothing behind"
                            ),
                            // Debug: a tree that carries work is a correct refusal,
                            // and the row is gone either way.
                            Err(e) => tracing::debug!(workspace = %ws, "tree left in place: {e:#}"),
                        }
                    }
                }
            }
        }
        app.release_main(id).await;
        /* And the news, after the claim is given back rather than before it, so
        whatever a subscriber starts finds the record `Exited` and main let go.
        That was load-bearing for the review's hand-off to `fix-pr`, which went
        with the overlay; `fix_pr::settle`, the one subscriber left, does not care
        either way. Kept, because the order costs nothing and the other one is a
        trap for the next subscriber. */
        if let Some(exit) = ended {
            app.run_ended(exit).await;
        }
        /* **Not for a session the fold quit or something else killed.** Its
        conversation is coming back to this workspace, so the drawer's processes
        stay up and main stays on the branch it was on, the reason a shutdown does
        not park main either. */
        if let Some(ws) = workspace.filter(|_| !coming_back) {
            left_workspace(&app, &ws).await;
        }
        app.notify().await;
    });
}

/// What a workspace owes the session that just left it, however it left: the
/// exit watcher, and the rail's delete and `orch kill`, which remove the record
/// themselves (`api::forget_session`). Those used to race the watcher for it, and
/// when the delete won, the watcher found no record and main kept the PR's branch
/// and its processes. Safe to run twice: the second finds nothing left to stop
/// and main already on its base.
pub(crate) async fn left_workspace(app: &Arc<AppState>, ws: &str) {
    // The drawer's processes belong to whoever was working here. Only once
    // the workspace is empty, though: a worktree holds one session at a time
    // now, but the swap's relocation briefly leaves the incoming one live
    // beside the outgoing, and killing the shells then would pull them out
    // from under the session that is staying.
    if app.live_sessions_in(ws).await.is_empty() {
        // Through `stop_managed`, like every other path that means stop
        // this: it runs the configured `stop_command` and escalates past a
        // trapped `SIGHUP`, neither of which a bare `kill` here did.
        let leaving = app.processes_to_stop(ws).await;
        for (name, pty) in &leaving {
            crate::managed::stop_managed(app, ws, name, pty).await;
        }
        if !leaving.is_empty() {
            tracing::info!(
                workspace = %ws,
                "stopped {} process(es) with the last session",
                leaving.len()
            );
        }
        // And main goes back to its base branch, so it stops holding a
        // PR's branch hostage the moment you are done with it.
        if ws == MAIN {
            crate::carry::park_main(app).await;
        }
    }
    // Closing Claude is a moment the changed-file pane must be right
    // about: whatever the last turn left behind is now the whole story.
    let _ = app.reconcile(ws).await;
}

/// Resolve the worktree a session actually landed in.
///
/// `claude --worktree` reports the real path at `SessionStart`; until then the
/// daemon only knows where it asked for the worktree to be created.
pub fn worktree_name_of(path: &Path, worktrees_dir: &Path) -> Option<String> {
    path.strip_prefix(worktrees_dir)
        .ok()
        .and_then(|rest| rest.components().next())
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
}

/// The worktree `path` is in, as its name and its root.
///
/// **The root, because a path inside a worktree is not one** (#55). A hook's cwd
/// is wherever the shell was, and registering `<tree>/tests/mcp` as the workspace
/// sent every diff and every new session into that folder.
pub fn worktree_of(path: &Path, worktrees_dir: &Path) -> Option<(String, PathBuf)> {
    let name = worktree_name_of(path, worktrees_dir)?;
    let root = worktrees_dir.join(&name);
    Some((name, root))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session with a turn behind it and a real pty under the exit watcher.
    /// `cat` stands in for the agent: the watcher only reads how the pty ended.
    async fn watched(app: &Arc<AppState>, dir: &Path) -> (SessionId, Arc<PtyHandle>, u32) {
        let id = uuid::Uuid::new_v4();
        let spawned =
            PtyHandle::spawn(&["cat".to_string()], dir, &[], &[], (24, 80)).expect("spawn cat");
        let mut s = Session::new(id, "main".to_string(), dir.to_path_buf(), None);
        s.set_state(State::Working);
        s.had_a_turn = true;
        s.pty = Some(spawned.handle.clone());
        app.inner.write().await.sessions.insert(id, s);
        watch_session_exit(app.clone(), id, spawned.handle.clone());
        (id, spawned.handle, spawned.pid.expect("a pid"))
    }

    async fn settled(app: &Arc<AppState>, id: SessionId) -> Option<crate::model::Killed> {
        for _ in 0..100 {
            if let Some(killed) = app
                .with_session(id, |s| (!s.state.is_live()).then_some(s.killed))
                .await
                .flatten()
            {
                return killed;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("the exit watcher never settled {id}");
    }

    /// A session whose hooks never reported a turn, closed: the transcript on
    /// disk decides. One with a conversation keeps its row and its file; one with
    /// only headers is forgotten, as before.
    #[tokio::test]
    async fn a_conversation_no_hook_reported_survives_its_exit() {
        let (app, dir) = crate::testutil::app("unreported-turn");
        let mut closed = Vec::new();
        for (name, body) in [
            ("talked", "{\"type\":\"user\",\"message\":{}}\n"),
            ("empty", "{\"type\":\"mode\"}\n"),
        ] {
            let file = dir.join(format!("{name}.jsonl"));
            std::fs::write(&file, body).unwrap();
            let id = uuid::Uuid::new_v4();
            let spawned = PtyHandle::spawn(&["cat".to_string()], &dir, &[], &[], (24, 80))
                .expect("spawn cat");
            // Left in `Starting`, where a session whose hooks never arrive stays.
            let mut s = Session::new(id, "main".to_string(), dir.clone(), None);
            s.transcript_path = Some(file.clone());
            s.pty = Some(spawned.handle.clone());
            app.inner.write().await.sessions.insert(id, s);
            watch_session_exit(app.clone(), id, spawned.handle.clone());
            spawned.handle.kill_gracefully().await;
            closed.push((id, file));
        }
        let (talked, empty) = (&closed[0], &closed[1]);
        for _ in 0..100 {
            if !app.inner.read().await.sessions.contains_key(&empty.0) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let inner = app.inner.read().await;
        assert!(
            inner.sessions.get(&talked.0).is_some_and(|s| s.had_a_turn),
            "the conversation keeps its row"
        );
        assert!(talked.1.exists(), "and its transcript");
        assert!(
            !inner.sessions.contains_key(&empty.0),
            "a remnant is forgotten"
        );
        assert!(!empty.1.exists(), "and its file removed");
    }

    /// The rule phase one turns on: a signal from outside leaves the session owed a
    /// resume, and orchd's own stop does not. The second half is the one with power,
    /// because the kill button ends a session with a signal too.
    #[tokio::test]
    async fn only_a_signal_orchd_did_not_send_marks_a_session_killed() {
        let (app, dir) = crate::testutil::app("killed-outside");
        let (outside, _h, pid) = watched(&app, &dir).await;
        std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .expect("kill");
        assert_eq!(
            settled(&app, outside).await,
            Some(crate::model::Killed::Outside)
        );

        let (ours, handle, _) = watched(&app, &dir).await;
        handle.kill_gracefully().await;
        assert_eq!(
            settled(&app, ours).await,
            None,
            "the kill button is not an outside kill"
        );
    }

    /// A resumed fix run is held to the one-run-per-PR rule and leaves no record
    /// behind when it cannot start.
    ///
    /// Boot demoted every running record while auto-resume brought the run back,
    /// so a resumed run had none: a second run could start beside it and its exit
    /// settled nothing. Now the resume takes the record back — refused while
    /// another run holds the PR, and let go again when the spawn fails, because a
    /// record naming a run that is not going refuses every press on that PR.
    #[tokio::test]
    async fn a_resumed_fix_run_takes_its_record_back_or_leaves_none() {
        let (app, dir) = crate::testutil::app("resume-fix");
        let pass = Pass {
            pr: 7,
            command: Pass::FIX_PR.to_string(),
        };
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let resume = || spawn_session(&app, "nowhere", Some(pass.clone()), Source::Resume(id));

        // Another run holds #7: refused, and that run's record is untouched.
        let _ = app
            .inner
            .write()
            .await
            .take_back_fix_run(7, other, "a test");
        let err = format!("{:#}", resume().await.expect_err("a second run on #7"));
        assert!(
            err.contains("already has a fix-pr session running"),
            "{err}"
        );
        assert!(matches!(
            app.inner.read().await.automation.get(7),
            Some(PrAutomation::Running { session, .. }) if *session == other
        ));

        // Nobody holds it, and the spawn fails (no such workspace): no record.
        app.inner
            .write()
            .await
            .with_automation("a test", |a| a.let_go(7, other));
        let err = format!("{:#}", resume().await.expect_err("no workspace"));
        assert!(err.contains("unknown workspace"), "{err}");
        assert!(app.inner.read().await.automation.get(7).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A conversation is continued by the agent that holds it, so a resume and a
    /// restart of one whose agent this checkout does not have are refused — the
    /// restart before it kills anything, and neither leaves main claimed.
    #[tokio::test]
    async fn a_conversation_is_not_continued_by_an_agent_that_is_not_here() {
        let (app, dir) = crate::testutil::app("not-here");
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            inner.agents = vec![crate::agent::Agent::Claude];
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.agent = crate::agent::Agent::Codex;
            s.had_a_turn = true;
            s.agent_session_id = Some("019a0000-0000-7000-8000-000000000000".into());
            s.set_state(State::YourTurn {
                since: std::time::SystemTime::now(),
                reason: TurnReason::TurnComplete,
            });
            inner.sessions.insert(id, s);
        }
        let err = spawn_session(&app, MAIN, None, Source::Resume(id))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Codex is not on this checkout's PATH"),
            "{err}"
        );
        assert_eq!(
            app.inner.read().await.workspaces[MAIN].occupant,
            None,
            "the claim went back"
        );

        let Err(err) = relocate_session(&app, id, MAIN, std::time::Duration::from_millis(10)).await
        else {
            panic!("a restart onto a missing agent was not refused");
        };
        let err = err.to_string();
        assert!(err.contains("not on this checkout's PATH"), "{err}");
        assert!(
            app.inner.read().await.sessions[&id].state.is_live(),
            "refused before anything was stopped"
        );
    }

    /// An Antigravity conversation is resumed in its own folder or not at all, and a
    /// restart is a resume in its own folder.
    #[tokio::test]
    async fn an_agy_conversation_restarts_but_neither_moves_nor_forks() {
        let (app, dir) = crate::testutil::app("agy-stays");
        let id = Uuid::new_v4();
        app.register_worktree("wt", dir.join("wt"), None).await;
        {
            let mut inner = app.inner.write().await;
            inner.agents = vec![crate::agent::Agent::Agy];
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.agent = crate::agent::Agent::Agy;
            s.had_a_turn = true;
            s.agent_session_id = Some(Uuid::new_v4().to_string());
            s.set_state(State::YourTurn {
                since: std::time::SystemTime::now(),
                reason: TurnReason::TurnComplete,
            });
            inner.sessions.insert(id, s);
        }
        let grace = std::time::Duration::from_millis(10);
        let said = |e: anyhow::Error| format!("{e:#}");
        const STAYS: &str = "only continue in the folder it started in";

        let Err(moved) = relocate_session(&app, id, "wt", grace).await else {
            panic!("a move was not refused");
        };
        let msg = said(moved);
        assert!(msg.contains(STAYS), "{msg}");
        assert!(
            app.inner.read().await.sessions[&id].state.is_live(),
            "refused before anything was stopped"
        );
        let resumed = spawn_session(&app, "wt", None, Source::Resume(id)).await;
        let msg = said(resumed.expect_err("a resume elsewhere"));
        assert!(msg.contains(STAYS), "{msg}");

        let forked =
            spawn_worktree_session(&app, Some("agy-fork"), crate::agent::Agent::Agy, Some(id))
                .await;
        let msg = said(forked.expect_err("a fork"));
        assert!(msg.contains("cannot fork"), "{msg}");
        assert!(
            !app.cfg.worktree_path("agy-fork").exists(),
            "refused before a tree was cut"
        );

        // The restart gets past the check, to the hooks a test has not written.
        let restarted = spawn_session(&app, MAIN, None, Source::Resume(id)).await;
        let msg = said(restarted.expect_err("no hooks"));
        assert!(msg.contains("hooks were never written"), "{msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A per-PR run rebases onto the PR's own base, not the daemon's global one.
    ///
    /// A normal PR based on the configured branch renders exactly `upstream_ref`,
    /// so nothing changes for the ordinary case. A PR on a release branch renders
    /// that branch on the upstream remote instead of the wrong ancestor. A PR the
    /// poll does not carry falls back to the configured base rather than an empty
    /// or malformed ref.
    #[test]
    fn a_run_rebases_onto_the_prs_own_base_not_the_global_one() {
        // The ordinary case: same base as configured, so the ref is unchanged.
        assert_eq!(
            rebase_target("upstream/develop", "upstream", Some("develop")),
            "upstream/develop"
        );
        // A release-branch PR: the run must target that branch, not develop.
        assert_eq!(
            rebase_target("upstream/develop", "upstream", Some("release/2.0")),
            "upstream/release/2.0"
        );
        // Not in the poll, or GitHub named no base: fall back to the configured ref.
        assert_eq!(rebase_target("origin/main", "origin", None), "origin/main");
        assert_eq!(
            rebase_target("origin/main", "origin", Some("")),
            "origin/main"
        );
    }

    /// All three variables or none, and this is the seam that decides it.
    ///
    /// `spawn_worktree_session` built its environment by hand and pushed only
    /// `ORCH_SESSION_ID`, so every session started from the new-worktree button had
    /// an `orch` that could not reach the daemon and, on an AppImage or a `.app`,
    /// was not even on `PATH`. The failure was silent in the worst way: the CLI read
    /// the subset as "you are not in a session" and said so.
    #[tokio::test]
    async fn a_session_is_handed_the_whole_orch_environment_or_it_cannot_ask() {
        // `env_source: none`: this pins what the *daemon* puts in, and a real
        // source would add whatever the machine running the test exports. The port
        // is named because `ORCH_URL` below is read back against it.
        let (app, dir) =
            crate::testutil::app_with("agent-env", r#""port":7794,"env_source":"none""#);

        let id = Uuid::new_v4();
        #[expect(
            clippy::disallowed_methods,
            reason = "asserting on what the seam wraps"
        )]
        let (env, _) = crate::launch::session_env(&app.cfg, &dir, id, Some("ask-tok"));
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| panic!("{k} is not in the environment"))
        };
        assert_eq!(get("ORCH_SESSION_ID"), id.to_string());
        assert_eq!(get("ORCH_ASK_TOKEN"), "ask-tok");
        // The port the daemon is actually on, or the agent's curl reaches nothing.
        assert_eq!(get("ORCH_URL"), "http://127.0.0.1:7794");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A managed process that exits has to *say* so.
    ///
    /// The health watcher used to end its loop only when the output channel closed
    /// — and the `Process` record holds the pty handle, so the sender outlives the
    /// child and that never happened. A process that had exited sat at `Starting`
    /// forever, which the drawer draws as a live tab. In-tree with a real pty
    /// rather than in `e2e`: nothing here needs a worktree, a branch or the agent,
    /// only a child that ends.
    #[tokio::test]
    async fn a_managed_process_that_exits_is_reported_dead() {
        let (app, _dir) = crate::testutil::app("managed");

        let spec = crate::config::ManagedSpec {
            name: "quick".into(),
            // POSIX, and it ends on its own without printing a health line — so
            // only the exit can move it off `Starting`.
            command: vec!["sh".into(), "-c".into(), "exit 3".into()],
            failure_patterns: Vec::new(),
            ok_patterns: Vec::new(),
            restart: crate::config::RestartPolicy::Never,
            autostart: true,
            stop_command: Vec::new(),
        };
        let id = crate::managed::start_managed(&app, MAIN, &spec)
            .await
            .expect("started");

        let health = |app: Arc<AppState>, id: String| async move {
            let inner = app.inner.read().await;
            inner
                .workspaces
                .get(MAIN)
                .and_then(|w| w.processes.iter().find(|p| p.id == id))
                .map(|p| p.health.clone())
        };
        // A second is generous for `sh -c 'exit 3'`; before the fix this never
        // arrived, however long you waited.
        for _ in 0..100 {
            if health(app.clone(), id.clone()).await == Some(Health::Dead) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!(
            "still {:?} after a second — the exit went unobserved",
            health(app.clone(), id.clone()).await
        );
    }

    /// Main holding the PR's own branch, dirty, is got out of rather than bailed on.
    ///
    /// The state a session in main leaves behind: `park_main` will not carry your
    /// work to another branch, so main stands on the feature branch, and cutting
    /// the worktree every PR flow needs is impossible while it does. It used to
    /// refuse and tell you to stash. Now the branch and its work move into the very
    /// tree the flow was about to cut.
    #[tokio::test]
    async fn a_pr_worktree_gets_cut_by_moving_mains_branch_into_it() {
        let dir = crate::testutil::scratch("prcut");
        let main = dir.join("repo");
        let run = crate::testutil::git;
        run(&dir, &["init", "-q", "-b", "develop", "repo"]);
        run(&main, &["config", "user.email", "t@t"]);
        run(&main, &["config", "user.name", "t"]);
        std::fs::write(main.join("f.txt"), "base\n").unwrap();
        run(&main, &["add", "-A"]);
        run(&main, &["commit", "-qm", "base"]);
        // Main on the PR's branch, with a change nobody committed — the exact state.
        run(&main, &["switch", "-qc", "feature/theirs"]);
        std::fs::write(main.join("f.txt"), "edited in main\n").unwrap();

        let app = crate::testutil::app_at(&main, r#""upstream_ref":"origin/develop""#);

        let ws = ensure_pr_worktree(&app, 4242, "feature/theirs")
            .await
            .expect("the flow has to get itself out of this");
        assert_eq!(ws, "pr-4242");

        let tree = app.cfg.worktree_path("pr-4242");
        assert_eq!(crate::git::current_branch(&tree).unwrap(), "feature/theirs");
        assert_eq!(crate::git::current_branch(&main).unwrap(), "develop");
        assert_eq!(
            std::fs::read_to_string(tree.join("f.txt")).unwrap(),
            "edited in main\n",
            "the uncommitted work did not travel with its branch"
        );
        // And the daemon agrees about who holds it, or the next flow looks in main.
        assert_eq!(
            app.worktree_holding("feature/theirs").await.as_deref(),
            Some("pr-4242")
        );
    }

    /// A PR whose head is another repository's branch of the same name is not
    /// attached to yours.
    ///
    /// With `origin` as your fork, a PR headed from the base repo as `fix-x` and
    /// your own `fix-x` shared a name and nothing else — and every PR lookup is by
    /// name, so the PR row showed your tree, `branch_busy` reported your session,
    /// and the flows opened the PR on your branch. Driven through the gate every
    /// one of them now asks first, and the snapshot that cannot ask.
    #[tokio::test]
    async fn a_pr_from_another_repository_is_not_your_same_named_branch() {
        let dir = crate::testutil::scratch("prhead");
        let main = dir.join("repo");
        let run = crate::testutil::git;
        run(&dir, &["init", "-q", "-b", "develop", "repo"]);
        run(&main, &["config", "user.email", "t@t"]);
        run(&main, &["config", "user.name", "t"]);
        run(&main, &["commit", "-q", "--allow-empty", "-m", "base"]);
        run(
            &main,
            &["remote", "add", "origin", "git@github.com:me/repo.git"],
        );
        run(
            &main,
            &["remote", "add", "upstream", "git@github.com:acme/repo.git"],
        );
        run(&main, &["branch", "fix-x"]);
        run(&main, &["config", "branch.fix-x.remote", "origin"]);
        let tree = main.join(".claude/worktrees/mine");
        run(
            &main,
            &["worktree", "add", "-q", tree.to_str().unwrap(), "fix-x"],
        );

        let app = crate::testutil::app_at(&main, r#""upstream_ref":"origin/develop""#);
        app.register_worktree("mine", tree.clone(), Some("fix-x".into()))
            .await;
        let _ = app.reconcile("mine").await;
        let theirs = crate::forge::Pr {
            head_ref: "fix-x".into(),
            head_repo: Some("acme/repo".into()),
            ..crate::testutil::pr(7)
        };
        let yours = crate::forge::Pr {
            head_ref: "fix-x".into(),
            head_repo: Some("me/repo".into()),
            ..crate::testutil::pr(8)
        };
        app.inner.write().await.prs = vec![theirs, yours];

        let err = ensure_pr_worktree(&app, 7, "fix-x")
            .await
            .expect_err("their PR was attached to your branch");
        assert!(format!("{err:#}").contains("tracks origin"), "{err:#}");
        assert!(
            !app.cfg.worktree_path("pr-7").exists(),
            "and nothing was cut for it"
        );
        // Your own PR on the same branch still finds your tree.
        assert_eq!(ensure_pr_worktree(&app, 8, "fix-x").await.unwrap(), "mine");

        // The snapshot reads the cache the gate keeps.
        let snap = app.snapshot().await;
        let row = |n: u64| snap.prs.iter().find(|p| p.pr.number == n).unwrap();
        assert_eq!(row(7).workspace, None, "their PR's row shows your tree");
        assert_eq!(row(8).workspace.as_deref(), Some("mine"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The race a relocation would otherwise lose.
    ///
    /// Relocating resumes under the *same id*, so the record the old watcher wakes
    /// up to find is a **live session at the far end** — and settling it there would
    /// mark it exited and, because `release_main` keys on the id, hand main's claim
    /// straight back out from under it. Two real ptys, because the pty is the
    /// identity that tells the two apart and a mock would be asserting the fix
    /// against itself.
    /// A workspace record outlives the directory it names, and the PR flows key on
    /// that record. The run this cost opened in `$HOME`: the tree had been removed,
    /// `AppState::worktree_holding` handed its name back anyway, `ensure_pr_worktree` took the
    /// early return, and the spawn was aimed at a path that was not there.
    #[tokio::test]
    async fn a_worktree_whose_directory_is_gone_does_not_hold_a_branch() {
        let (app, dir) = crate::testutil::app("holding");

        let here = dir.join("here");
        std::fs::create_dir_all(&here).unwrap();
        let gone = dir.join("gone");
        let _ = std::fs::remove_dir_all(&gone);

        app.register_worktree("here", here, Some("feature/here".into()))
            .await;
        app.register_worktree("gone", gone, Some("feature/gone".into()))
            .await;

        // PR 0 is in no poll, so its head is taken as this checkout's own branch.
        let at = |head: &'static str| {
            let app = app.clone();
            async move {
                match crate::locate::locate_pr(&app, 0, head).await.unwrap().place {
                    crate::locate::PrPlace::Worktree { ws, path } => (ws, path),
                    other => panic!("{head} is not in a worktree: {other:?}"),
                }
            }
        };
        let (name, path) = at("feature/here").await;
        assert_eq!((name.as_str(), path.is_dir()), ("here", true));

        // The one that matters: the record survives its directory, and it comes back
        // with the path so the flow rebuilds the tree where it stood rather than
        // cutting a second one for the same branch.
        let (name, path) = at("feature/gone").await;
        assert_eq!(name, "gone");
        assert!(!path.is_dir(), "the tree is gone; the record is not");
        assert!(
            path.ends_with("gone"),
            "and it names where it stood: {}",
            path.display()
        );

        // And it is still where that branch is being worked on, which is a different
        // question and the one the busy guard asks.
        assert_eq!(
            app.worktree_holding("feature/gone").await.as_deref(),
            Some("gone"),
            "a deleted tree does not free the branch for a second agent"
        );
    }

    /// The stop command runs, and it runs *before* the pty dies.
    ///
    /// The order is the entire fix: `docker compose exec` leaves the container-side
    /// process running when its client is killed, so a kill-then-stop would be
    /// talking to a client that is already gone. Proven by having the stop command
    /// write a file and then asserting the pty was still alive when it ran — the
    /// script records the client's own liveness, so a reordering fails this.
    #[tokio::test]
    async fn the_stop_command_runs_before_the_client_is_killed() {
        use crate::config::{Config, ManagedSpec, RestartPolicy};

        let dir = crate::testutil::scratch("stopcmd");
        // Built by hand rather than through `testutil::app`, because the managed
        // process below is a `ManagedSpec` value rather than something spellable
        // in the config JSON.
        let mut cfg: Config = serde_json::from_str(&format!(
            r#"{{"main_checkout":{:?}}}"#,
            dir.to_string_lossy()
        ))
        .unwrap();
        cfg.main_processes = vec![ManagedSpec {
            name: "watcher".into(),
            // Stands in for the exec client: writes its own pid, then waits to be
            // killed.
            command: vec![
                "sh".into(),
                "-c".into(),
                format!("echo $$ > {}/client.pid; sleep 30", dir.display()),
            ],
            failure_patterns: Vec::new(),
            ok_patterns: Vec::new(),
            restart: RestartPolicy::Never,
            autostart: false,
            // Reads that pid and records whether the client was still alive when
            // this ran. `kill -0` asks without signalling.
            stop_command: vec![
                "sh".into(),
                "-c".into(),
                format!(
                    "if kill -0 $(cat {d}/client.pid) 2>/dev/null;                      then echo alive > {d}/stopped; else echo dead > {d}/stopped; fi",
                    d = dir.display()
                ),
            ],
        }];
        let app = AppState::new(cfg, "t".into(), crate::window::Chrome::None);

        let spec = app.cfg.main_processes[0].clone();
        crate::managed::start_managed(&app, MAIN, &spec)
            .await
            .expect("started");
        let pty = {
            let inner = app.inner.read().await;
            inner.workspaces[MAIN].processes[0]
                .pty
                .clone()
                .expect("a pty")
        };
        assert!(pty.is_alive(), "the stand-in client is running");
        // Its pid file, which the stop command reads.
        for _ in 0..40 {
            if dir.join("client.pid").exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        crate::managed::stop_managed(&app, MAIN, "watcher", &pty).await;

        let recorded =
            std::fs::read_to_string(dir.join("stopped")).expect("the stop command ran at all");
        assert_eq!(
            recorded.trim(),
            "alive",
            "it must run before the kill, not after"
        );
        // And the client is gone afterwards, stop command or not.
        for _ in 0..40 {
            if !pty.is_alive() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(!pty.is_alive(), "the pty is killed after the stop command");
    }

    /// The record has to be visible to a hook before the process that fires it
    /// exists. Asserted on the helper rather than on a spawn, because the thing
    /// that made this a bug — a real agent booting faster than the insert — is
    /// exactly what a test cannot reproduce.
    #[tokio::test]
    async fn the_record_is_in_the_map_before_the_process_starts() {
        let (app, dir) = crate::testutil::app("insert");

        let id = Uuid::new_v4();
        let session = Session::new(id, MAIN.to_string(), dir.clone(), None);
        let cmd = ["cat".to_string()];
        let spawned = insert_and_spawn(&app, id, session, &cmd, &dir, &[], &[])
            .await
            .expect("spawn cat");

        let inner = app.inner.read().await;
        let s = inner.sessions.get(&id).expect("the record is there");
        assert!(
            s.pty.is_some(),
            "the handle is hung on the record afterwards"
        );
        assert_eq!(s.pid, spawned.pid);
        drop(inner);
        let _ = spawned.handle.kill();
    }

    /// A session auto-resume could not bring back stays in `pending_resume`, which
    /// writes it `was_live: true`. Any later spawn or exit has to end that, or a
    /// session you resumed by hand and then stopped is still recorded as live for
    /// the life of the process, and comes back on the next start.
    #[tokio::test]
    async fn a_spawn_and_an_exit_each_end_auto_resume_s_intent() {
        let (app, dir) = crate::testutil::app("pendingend");
        let id = Uuid::new_v4();
        let pending = |app: &Arc<AppState>| {
            app.pending_resume
                .lock()
                .expect("the pending set")
                .contains(&id)
        };

        app.pending_resume
            .lock()
            .expect("the pending set")
            .insert(id);
        let mut session = Session::new(id, MAIN.to_string(), dir.clone(), None);
        // A turn, so the exit archives the row rather than forgetting it.
        session.set_state(State::Working);
        let spawned = insert_and_spawn(&app, id, session, &["cat".to_string()], &dir, &[], &[])
            .await
            .expect("spawn cat");
        assert!(!pending(&app), "a spawn ends the intent, whoever made it");

        // Back in, as if the spawn had been auto-resume's and had failed; the exit
        // of what is running must end it too.
        app.pending_resume
            .lock()
            .expect("the pending set")
            .insert(id);
        watch_session_exit(app.clone(), id, spawned.handle.clone());
        spawned.handle.kill_gracefully().await;
        for _ in 0..200 {
            if !pending(&app) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!pending(&app), "an exit ends the intent");
        assert!(
            !app.session_records().await[0].was_live,
            "a stopped session is written as stopped"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// And a spawn that never happened leaves nothing behind: the record would
    /// otherwise sit in the rail as a session with no process, holding its
    /// workspace against the next attempt.
    #[tokio::test]
    async fn a_refused_spawn_takes_its_record_back_out() {
        let (app, dir) = crate::testutil::app("refused");

        let id = Uuid::new_v4();
        let session = Session::new(id, MAIN.to_string(), dir.clone(), None);
        let cmd = ["orchd-no-such-binary-ever".to_string()];
        let err = insert_and_spawn(&app, id, session, &cmd, &dir, &[], &[]).await;

        assert!(err.is_err(), "a missing binary is a failed spawn");
        assert!(
            !app.inner.read().await.sessions.contains_key(&id),
            "the record must not outlive the attempt"
        );
    }

    /// A resume reuses the id, so its insert replaced the record it continues. A
    /// spawn that then fails puts that record back: it is what a move's undo moves
    /// home, and removing it left the conversation as a transcript with no row.
    #[tokio::test]
    async fn a_refused_resume_puts_the_record_it_replaced_back() {
        let (app, dir) = crate::testutil::app("refused-resume");

        let id = Uuid::new_v4();
        let mut before = Session::new(id, "invoice".to_string(), dir.clone(), None);
        before.had_a_turn = true;
        before.set_state(State::Exited);
        app.inner.write().await.sessions.insert(id, before);

        let resumed = Session::new(id, MAIN.to_string(), dir.clone(), None);
        let cmd = ["orchd-no-such-binary-ever".to_string()];
        let err = insert_and_spawn(&app, id, resumed, &cmd, &dir, &[], &[]).await;

        assert!(err.is_err(), "a missing binary is a failed spawn");
        let inner = app.inner.read().await;
        let kept = inner
            .sessions
            .get(&id)
            .expect("the record it replaced is back");
        assert_eq!(
            kept.workspace, "invoice",
            "and it is the old record, not the new one"
        );
        assert!(kept.had_a_turn);
    }

    #[tokio::test]
    async fn a_stale_watcher_does_not_settle_the_session_that_replaced_it() {
        use crate::pty::PtyHandle;

        let (app, dir) = crate::testutil::app("stale");

        let pty = |()| {
            PtyHandle::spawn(
                &["cat".to_string()],
                std::path::Path::new("/tmp"),
                &[],
                &[],
                (24, 80),
            )
            .unwrap()
        };
        let (old, new) = (pty(()), pty(()));

        // The session as the relocation leaves it: same id, holding the *new* pty,
        // live, and owning main.
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.pty = Some(new.handle.clone());
            s.set_state(State::Working);
            inner.sessions.insert(id, s);
        }
        app.claim_main(id).await.unwrap();

        // The watcher belonging to the pty that was killed on the way out.
        watch_session_exit(app.clone(), id, old.handle.clone());
        let _ = old.handle.kill();

        // Long enough that a watcher which was going to act has acted.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        let inner = app.inner.read().await;
        let s = inner.sessions.get(&id).expect("the session is still there");
        assert!(
            s.state.is_live(),
            "a stale watcher exited the live session: {:?}",
            s.state
        );
        assert_eq!(
            inner.workspaces.get(MAIN).and_then(|w| w.occupant),
            Some(id),
            "a stale watcher released the main claim the resume had taken"
        );
        drop(inner);

        let _ = new.handle.kill();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An agent that cannot start has to say so, because nothing else is left to.
    ///
    /// The row, the transcript and the worktree all go with a turnless session, so
    /// the whole failure was silent: a `claude` shadowed on PATH by a broken
    /// install took every press of the new-worktree button and put nothing at all
    /// on screen.
    #[tokio::test]
    async fn an_agent_that_dies_at_once_reports_what_it_said() {
        use crate::pty::PtyHandle;

        let (app, dir) = crate::testutil::app("agenterr");
        let spawned = PtyHandle::spawn(
            &[
                "sh".to_string(),
                "-c".to_string(),
                // The shape the real one had: a first line that says what is wrong
                // and three more telling you how to fix it.
                "echo 'Error: claude native binary not installed.'; echo; \
                 echo 'Run the postinstall manually'; exit 1"
                    .to_string(),
            ],
            std::path::Path::new("/tmp"),
            &[],
            &[],
            (24, 80),
        )
        .unwrap();

        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.pty = Some(spawned.handle.clone());
            /* Deliberately *not* `set_state(Working)`: that latches `had_a_turn`,
            which is the whole condition being tested. A session that never had a
            turn is one that never reached `Working`, and writing it the other way
            made this test pass through the branch it was written to exercise. */
            inner.sessions.insert(id, s);
        }
        watch_session_exit(app.clone(), id, spawned.handle.clone());
        // A condition rather than a sleep: what is being waited for is the watcher
        // having settled, and a fixed sleep trades flakiness for slowness and gets
        // both. The race underneath it is `drained`'s.
        for _ in 0..200 {
            if app.inner.read().await.agent_error.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let inner = app.inner.read().await;
        assert!(
            !inner.sessions.contains_key(&id),
            "a turnless session is still forgotten; this changes what is said, not what is kept"
        );
        let said = inner.agent_error.clone().expect("the failure is reported");
        assert!(
            said.contains("claude native binary not installed"),
            "the agent's own first line is the part that says what to fix: {said}"
        );
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Ending a session yourself is not a fault, and it exits like one.
    ///
    /// `kill_gracefully` escalates to `SIGKILL`, so the code a killed session
    /// leaves is indistinguishable from a crash — which is why the handle records
    /// that the stop came from us.
    #[tokio::test]
    async fn killing_a_turnless_session_reports_nothing() {
        use crate::pty::PtyHandle;

        let (app, dir) = crate::testutil::app("agentkill");
        let spawned = PtyHandle::spawn(
            &["cat".to_string()],
            std::path::Path::new("/tmp"),
            &[],
            &[],
            (24, 80),
        )
        .unwrap();

        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.pty = Some(spawned.handle.clone());
            // Turnless, like the test above and for the same reason: this is the
            // branch that reports, so the kill has to arrive inside it to be excluded.
            inner.sessions.insert(id, s);
        }
        watch_session_exit(app.clone(), id, spawned.handle.clone());
        spawned.handle.kill_gracefully().await;
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;

        let inner = app.inner.read().await;
        assert!(
            inner.agent_error.is_none(),
            "a session you ended reads as a fault: {:?}",
            inner.agent_error
        );
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Antigravity's wait is followed off the pane itself, and a watcher whose pty the
    /// session no longer holds says nothing about it.
    #[tokio::test]
    async fn a_title_that_asks_for_you_is_a_wait() {
        use crate::pty::PtyHandle;

        let (app, dir) = crate::testutil::app("title-wait");
        // `cat` gives back what the test writes, which stands for the agent drawing.
        let pane = || {
            let raw = "stty raw -echo; echo up; exec cat";
            let cmd = ["sh", "-c", raw].map(str::to_string);
            PtyHandle::spawn(&cmd, &dir, &[], &[], (24, 80)).unwrap()
        };
        let (old, new) = (pane(), pane());
        let id = Uuid::new_v4();
        let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
        s.agent = crate::agent::Agent::Agy;
        s.set_state(State::Working);
        s.pty = Some(new.handle.clone());
        app.inner.write().await.sessions.insert(id, s);
        for p in [&old, &new] {
            // Raw before anything is written, or the terminal echoes it changed.
            while p.handle.snapshot().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            watch_waits(app.clone(), id, p.handle.clone());
        }
        let waits = || async {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            app.inner.read().await.sessions[&id].state.clone()
        };
        let up = "\x1b]2;⚑ 1 needs you · Antigravity CLI\x07".as_bytes();

        old.handle.write(up).unwrap();
        assert!(matches!(waits().await, State::Working), "not its pane");

        let (a, b) = up.split_at(9);
        new.handle.write(a).unwrap();
        assert!(matches!(waits().await, State::Working), "half a title");
        new.handle.write(b).unwrap();
        assert!(matches!(
            waits().await,
            State::YourTurn {
                reason: TurnReason::NeedsPermission,
                ..
            }
        ));
        new.handle.write(b"\x1b]2;\x07").unwrap();
        assert!(matches!(waits().await, State::Working), "a yes");

        // A no looks the same in the pane.
        let transcript = dir.join("transcript_full.jsonl");
        let step = r#"{"status":"ERROR","error":"user denied permission to run command"}"#;
        std::fs::write(&transcript, format!("{{}}\n{step}\n")).unwrap();
        app.with_session(id, |s| s.transcript_path = Some(transcript))
            .await;
        new.handle.write(up).unwrap();
        waits().await;
        new.handle.write(b"\x1b]2;\x07").unwrap();
        assert!(matches!(
            waits().await,
            State::YourTurn {
                reason: TurnReason::Interrupted,
                ..
            }
        ));
        for p in [old, new] {
            let _ = p.handle.kill();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A command another hook approves is reported blocked for an instant.
    #[tokio::test]
    async fn a_prompt_that_is_gone_at_once_is_not_a_wait() {
        let (app, dir) = crate::testutil::app("status-report");
        let cmd = ["sh", "-c", "stty raw -echo; echo up; exec cat"].map(str::to_string);
        let pane = PtyHandle::spawn(&cmd, &dir, &[], &[], (24, 80))
            .unwrap()
            .handle;
        while pane.snapshot().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let id = Uuid::new_v4();
        let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
        s.set_state(State::Working);
        s.pty = Some(pane.clone());
        app.inner.write().await.sessions.insert(id, s);
        watch_status(app.clone(), id, pane.clone());
        let said = |ms: u64| {
            let app = app.clone();
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                app.inner.read().await.sessions[&id].state.clone()
            }
        };
        let blocked = b"\x1b]7501;state=blocked:kind=permission\x1b\\";
        let working = b"\x1b]7501;state=working\x1b\\";

        pane.write(blocked).unwrap();
        said(30).await;
        pane.write(working).unwrap();
        for _ in 0..12 {
            assert!(
                matches!(said(50).await, State::Working),
                "nobody had to act"
            );
        }

        pane.write(blocked).unwrap();
        let waits = |s: State| matches!(s, State::YourTurn { reason, .. } if reason == TurnReason::NeedsPermission);
        assert!(waits(said(900).await));
        pane.write(b"\x1b]7501;state=idle\x1b\\").unwrap();
        assert!(matches!(
            said(400).await,
            State::YourTurn {
                reason: TurnReason::Interrupted,
                ..
            }
        ));
        let _ = pane.kill();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A reaped process's number is the kernel's to reuse, and the next start
    /// `SIGTERM`s whatever a record's pid names — so the exit that frees the number
    /// has to take it off the record.
    #[tokio::test]
    async fn an_exited_session_forgets_its_pid() {
        use crate::pty::PtyHandle;

        let (app, dir) = crate::testutil::app("exitpid");
        let spawned = PtyHandle::spawn(
            &["cat".to_string()],
            std::path::Path::new("/tmp"),
            &[],
            &[],
            (24, 80),
        )
        .unwrap();

        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.pty = Some(spawned.handle.clone());
            s.pid = spawned.pid;
            // A turn, so the exit archives the row rather than forgetting it: the
            // record has to survive for its pid to matter.
            s.set_state(State::Working);
            inner.sessions.insert(id, s);
        }
        assert!(spawned.pid.is_some(), "the spawn reports a pid");
        watch_session_exit(app.clone(), id, spawned.handle.clone());
        spawned.handle.kill_gracefully().await;
        for _ in 0..200 {
            if app
                .inner
                .read()
                .await
                .sessions
                .get(&id)
                .is_some_and(|s| !s.state.is_live())
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let inner = app.inner.read().await;
        let s = inner
            .sessions
            .get(&id)
            .expect("a session with a turn is kept");
        assert!(!s.state.is_live(), "the watcher settled the exit");
        assert_eq!(s.pid, None, "an exited session must not keep its pid");
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_agent_complaint_is_its_first_line_without_escapes() {
        // A clear, a home, and a title sequence — what anything writes to a pty
        // before it says a word.
        let buf = b"\x1b[2J\x1b[H\x1b]0;a title\x07Error: not installed.\r\nhow to fix it\r\n";
        assert_eq!(
            agent_complaint(buf).as_deref(),
            Some("Error: not installed."),
            "the first line with anything in it, and no escapes left in it"
        );
        assert_eq!(agent_complaint(b"").as_deref(), None, "said nothing");
        assert_eq!(
            agent_complaint(b"\r\n   \r\n").as_deref(),
            None,
            "whitespace is saying nothing"
        );
        let long = agent_complaint(&vec![b'x'; 400]).expect("a long line still answers");
        assert!(
            long.chars().count() <= 201,
            "the bar is one line tall: {}",
            long.chars().count()
        );
    }

    /// The prompt is on the record the spawn inserts, not set afterwards. Two of
    /// the four run spawns used to set it under a fresh lock after `spawn_session`
    /// returned, and a `SessionStart` landing in between took nothing and dropped
    /// it: a run that never received its instructions.
    #[test]
    fn a_run_spec_puts_the_prompt_on_the_record_before_the_spawn() {
        let spec = RunSpec {
            command: Pass::FIX_PR.to_string(),
            skill: "fix-pr".to_string(),
            args: "7".to_string(),
            agent: crate::agent::Agent::Claude,
            launch: crate::agent::Launch {
                model: Some("haiku".to_string()),
                effort: None,
            },
            extra_env: Vec::new(),
            prompt: None,
        };
        let id = Uuid::new_v4();
        let s = spec.session(id, "pr-7", PathBuf::from("/tmp"), 7);
        assert_eq!(
            s.pending_prompt.as_ref().map(|l| l.text.as_str()),
            Some("/orchd:fix-pr 7")
        );
        assert_eq!(s.id, id);
        assert_eq!(s.launch, spec.launch);
        assert!(matches!(
            &s.pass,
            Some(Pass { pr: 7, command }) if command == Pass::FIX_PR
        ));

        // The same run on Codex is a Codex session, typed in the form its
        // instructions teach, since Codex refuses a slash command it does not know.
        let codex = RunSpec {
            agent: crate::agent::Agent::Codex,
            ..spec
        };
        let session = codex.session(id, "pr-7", PathBuf::from("/tmp"), 7);
        assert_eq!(session.agent, crate::agent::Agent::Codex);
        assert_eq!(
            session.pending_prompt.as_ref().map(|l| l.text.as_str()),
            Some("orchd:fix-pr 7")
        );

        // A repo's own first turn is typed as written, on either agent: it names
        // the repo's command, not one of ours.
        let own = RunSpec {
            prompt: Some("/review 7".to_string()),
            ..codex
        }
        .session(id, "review-7", PathBuf::from("/tmp"), 7);
        assert_eq!(
            own.pending_prompt.as_ref().map(|l| l.text.as_str()),
            Some("/review 7")
        );
    }

    /// Every field a resume carries actually lands on the record that continues it.
    ///
    /// **The one test the four historical losses would each have failed.**
    /// `created_at`, `spawned_by`, `spawn_cut_worktree` and `forked_from` all
    /// persisted, were restored at boot, and were then thrown away by the respawn a
    /// moment later — each found by a behaviour that had quietly stopped working
    /// (a stale-file warning that never fired, a spawned child that could no longer
    /// be undone, a forked row that stopped reading as forked), never by a test.
    /// Checked against deliberate breakage: dropping any assignment in
    /// [`Carried::apply`] fails this.
    #[test]
    fn a_resume_carries_every_field_it_says_it_does() {
        let parent = Uuid::new_v4();
        let began = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let mut prev = Session::new(Uuid::new_v4(), "wt".into(), PathBuf::from("/tmp"), None);
        prev.interrupted = true;
        prev.left_kinds = vec!["monitor".into()];
        prev.shell_lost = true;
        prev.had_a_turn = true;
        let rested = State::YourTurn {
            since: began,
            reason: TurnReason::TurnComplete,
        };
        prev.comes_back_as = at_rest(&rested);
        prev.branch = Some("feature/x".into());
        prev.arrival_notice = Some("moved while you were away".into());
        prev.name = Some("the one you named".into());
        prev.spawned_by = Some(parent);
        prev.rename_grants = vec![parent];
        prev.spawn_cut_worktree = true;
        prev.forked_from = Some(parent);
        prev.pr = Some(41);
        prev.created_at = began;
        prev.launch = crate::agent::Launch {
            model: Some("haiku".into()),
            effort: Some("low".into()),
        };

        let mut next = Session::new(Uuid::new_v4(), "wt".into(), PathBuf::from("/tmp"), None);
        let branch = Carried::from(Some(&prev), false).apply(&mut next);

        assert_eq!(branch.as_deref(), Some("feature/x"), "the branch");
        assert!(next.interrupted, "the interrupted turn");
        assert_eq!(next.left_kinds, ["monitor"], "what the turn left out");
        assert!(next.shell_lost, "the shell the restart killed");
        assert_eq!(next.comes_back_as, Some(rested), "where the turn stood");
        assert!(next.had_a_turn, "that it is a conversation at all");
        assert_eq!(
            next.arrival_notice.as_deref(),
            Some("moved while you were away")
        );
        assert_eq!(next.name.as_deref(), Some("the one you named"));
        assert_eq!(next.spawned_by, Some(parent), "who spawned it");
        assert_eq!(next.rename_grants, [parent], "who may rename it");
        assert!(next.spawn_cut_worktree, "whether that spawn cut the tree");
        assert_eq!(next.forked_from, Some(parent), "that it was forked");
        assert_eq!(next.pr, Some(41), "the PR it was about");
        assert_eq!(next.created_at, began, "when the conversation began");
        assert_eq!(
            next.launch, prev.launch,
            "the model and effort it was spawned on"
        );
    }

    /// A question belonged to the process that asked it, so a respawn never comes
    /// back claiming to ask it.
    #[test]
    fn only_a_state_the_new_process_can_be_in_comes_back() {
        let at = std::time::SystemTime::UNIX_EPOCH;
        let turn = |reason| State::YourTurn { since: at, reason };
        assert!(at_rest(&turn(TurnReason::TurnComplete)).is_some());
        assert!(at_rest(&turn(TurnReason::Interrupted)).is_some());
        assert!(at_rest(&turn(TurnReason::AskedAQuestion)).is_none());
        assert!(at_rest(&turn(TurnReason::NeedsPermission)).is_none());
        assert!(at_rest(&State::Working).is_none());
    }

    /// A fork is a new conversation, so four of those deliberately do *not* travel.
    #[test]
    fn a_fork_starts_its_own_conversation() {
        let parent = Uuid::new_v4();
        let began = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let mut prev = Session::new(Uuid::new_v4(), "wt".into(), PathBuf::from("/tmp"), None);
        prev.interrupted = true;
        prev.name = Some("the one you named".into());
        prev.forked_from = Some(parent);
        prev.pr = Some(41);
        prev.created_at = began;
        prev.had_a_turn = true;
        prev.comes_back_as = at_rest(&State::YourTurn {
            since: began,
            reason: TurnReason::TurnComplete,
        });

        let mut next = Session::new(Uuid::new_v4(), "wt".into(), PathBuf::from("/tmp"), None);
        Carried::from(Some(&prev), true).apply(&mut next);

        assert!(!next.interrupted, "a fork opens at a fresh prompt");
        assert!(
            next.comes_back_as.is_none(),
            "a fork opens at a fresh prompt"
        );
        assert!(next.name.is_none(), "a fork earns its own name");
        assert!(
            next.forked_from.is_none(),
            "spawn_session sets this from the Source"
        );
        assert_eq!(
            next.pr,
            Some(41),
            "a fork keeps the parent's branch, so its PRs and unlinks come with it"
        );
        assert_ne!(next.created_at, began, "a fork started when it was forked");
        // And the one that does: a fork replays the parent's turns, so it opens on
        // a conversation rather than an empty pane.
        assert!(next.had_a_turn);
    }

    /// A message that woke a session rides its resume, and a fork starts without
    /// it: the sender wrote to the conversation, not to a copy of it.
    #[test]
    fn the_inbox_rides_a_resume_and_not_a_fork() {
        let mut prev = Session::new(Uuid::new_v4(), "wt".into(), PathBuf::from("/tmp"), None);
        prev.inbox = vec!["rebase on develop".into()];
        let waits = prev.inbox.clone();

        let mut resumed = Session::new(prev.id, "wt".into(), PathBuf::from("/tmp"), None);
        Carried::from(Some(&prev), false).apply(&mut resumed);
        assert_eq!(resumed.inbox, waits);

        let mut forked = Session::new(Uuid::new_v4(), "wt".into(), PathBuf::from("/tmp"), None);
        Carried::from(Some(&prev), true).apply(&mut forked);
        assert!(forked.inbox.is_empty());
    }

    /// **A Codex conversation is found by what Codex named it**, so both of those
    /// have to travel. A resume carries the rollout, which nothing else can name
    /// until Codex sends a hook, and a move in that window read the conversation as
    /// empty. A fork carries the parent's id into `agent_argv`, which reads it for
    /// `codex fork` and then clears it; cleared here, the fork started blank.
    #[test]
    fn a_codex_conversation_travels_by_its_own_id_and_rollout() {
        let rollout = PathBuf::from("/home/x/.codex/sessions/rollout-2026-10-13T10-10-02-a.jsonl");
        let mut prev = Session::new(Uuid::new_v4(), "wt".into(), PathBuf::from("/tmp"), None);
        prev.agent = crate::agent::Agent::Codex;
        prev.agent_session_id = Some("theirs".into());
        prev.transcript_path = Some(rollout.clone());

        let mut resumed = Session::new(prev.id, "wt".into(), PathBuf::from("/tmp"), None);
        Carried::from(Some(&prev), false).apply(&mut resumed);
        assert_eq!(
            resumed.transcript_path,
            Some(rollout),
            "the rollout, on a resume"
        );
        assert_eq!(resumed.agent_session_id.as_deref(), Some("theirs"));

        let mut forked = Session::new(Uuid::new_v4(), "wt".into(), PathBuf::from("/tmp"), None);
        Carried::from(Some(&prev), true).apply(&mut forked);
        assert_eq!(
            forked.agent_session_id.as_deref(),
            Some("theirs"),
            "the parent's id, for `codex fork` to be given"
        );
        assert_eq!(
            forked.transcript_path, None,
            "a fork writes a rollout of its own"
        );
    }

    /// What the exit watcher published, for the test below.
    ///
    /// A `static` because [`crate::state::RunObserver`] is a plain `fn`: the
    /// observer is installed once per process and outlives every call, so there is
    /// nothing for a closure to capture.
    static PUBLISHED: std::sync::Mutex<Vec<crate::state::RunExit>> =
        std::sync::Mutex::new(Vec::new());

    /// A run says so when its pty ends.
    ///
    /// A spawner once armed a watcher of its own, and the run's end never reached
    /// whoever was owed it. What is asserted is the *published* exit, since
    /// settling one is `orchd-serve`'s ([`crate::state::RunObserver`]).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_runs_exit_is_published() {
        use crate::pty::PtyHandle;

        let (app, dir) = crate::testutil::app("handoff-exit");

        let pty = PtyHandle::spawn(
            &["cat".to_string()],
            std::path::Path::new("/tmp"),
            &[],
            &[],
            (24, 80),
        )
        .unwrap();
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(
                id,
                "wt".to_string(),
                dir.clone(),
                Some(Pass {
                    pr: 4242,
                    command: Pass::FIX_PR.to_string(),
                }),
            );
            s.pty = Some(pty.handle.clone());
            s.set_state(State::Working);
            inner.sessions.insert(id, s);
        }

        app.observe_runs(|_app, exit| {
            Box::pin(async move {
                PUBLISHED.lock().expect("the recorder").push(exit);
            })
        });
        PUBLISHED.lock().expect("the recorder").clear();

        watch_session_exit(app.clone(), id, pty.handle.clone());
        let _ = pty.handle.kill();

        /* **Waited on the publication itself, not on the state.** The state flips
        first and the observer runs after it, so a loop that stopped at "no longer
        live" and only then looked could find nothing yet — which failed this on a
        busy machine as "never published". By this session's id, because the
        recorder is a `static` every test in the process shares. */
        let mut published = None;
        for _ in 0..300 {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            let mut seen = PUBLISHED.lock().expect("the recorder");
            if let Some(at) = seen.iter().position(|e| e.session == id) {
                published = Some(seen.remove(at));
                break;
            }
        }
        let exit = published.expect("the exit was never published");
        assert_eq!(exit.session, id);
        assert_eq!(exit.pass.pr, 4242);
        assert_eq!(exit.pass.command, Pass::FIX_PR);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Main goes back to base when the last session leaves it, whatever put the
    /// branch there — and it takes the base back off a worktree that is sitting on
    /// it, because git allows one checkout per branch and that tree is the reason
    /// the switch is impossible rather than merely refused.
    ///
    /// Driven against a real checkout: the interesting half is git's own refusal,
    /// which no hand-built state can produce.
    #[tokio::test]
    async fn park_returns_main_to_base_and_takes_the_base_back_to_do_it() {
        let dir = crate::testutil::scratch("park");
        let git = |args: &[&str], at: &std::path::Path| {
            crate::testutil::git(at, args);
        };
        git(&["init", "-q", "-b", "main", "main"], &dir);
        // Canonical because `scratch` is, which is what makes this fixture behave
        // like a real checkout on a Mac — see that docblock.
        let repo = dir.join("main");
        git(&["config", "user.email", "t@t"], &repo);
        git(&["config", "user.name", "t"], &repo);
        std::fs::write(repo.join("f.txt"), "base\n").unwrap();
        git(&["add", "-A"], &repo);
        git(&["commit", "-qm", "base"], &repo);
        git(&["branch", "feature/x"], &repo);

        // `origin/main` resolves to the local `main` branch as the base — no remote
        // needed, since only the branch part is used for a non-HEAD ref.
        let app = crate::testutil::app_at(&repo, r#""upstream_ref":"origin/main""#);

        let on = |b: &str| git(&["switch", "-q", b], &repo);
        let branch = || crate::git::current_branch(&repo).unwrap();

        // Whatever put it there. This used to need an `open_pr(main)` mark, so a
        // swapped-in branch or a hand-checkout stayed in main for good — and a
        // branch nobody is working blocks every flow that needs main on base.
        on("feature/x");
        crate::carry::park_main(&app).await;
        assert_eq!(
            branch(),
            "main",
            "the last session left; main goes back to base"
        );

        // Already there: nothing to do and nothing said.
        crate::carry::park_main(&app).await;
        assert_eq!(branch(), "main");

        // --- and now the case that could not be fixed from inside main ---
        //
        // A worktree holding base, switched there by hand or by an older build's swap,
        // and `git switch main` in main then fails outright.
        let tree = repo.join(".claude/worktrees/w");
        git(
            &["worktree", "add", "-q", tree.to_str().unwrap(), "feature/x"],
            &repo,
        );
        git(&["switch", "-q", "-c", "feature/x-2"], &repo);
        git(&["switch", "-q", "main"], &tree);
        assert_eq!(crate::git::current_branch(&tree).unwrap(), "main");
        // Registered, because "is anybody working in there" is asked of the
        // workspace, and an unmanaged directory is deliberately left alone.
        app.register_worktree("w", tree.clone(), Some("main".into()))
            .await;

        assert!(
            crate::git::switch_branch(&repo, "main").is_err(),
            "git must refuse a branch checked out elsewhere",
        );

        /* **Nothing moves unless everything can.** A dirty main cannot park —
        `park_on_base` says so by doing nothing — so taking the base off the
        worktree first would undo a swap for a park that never happens, and say
        only that the tree "is on worktree-w now". Asserted before the happy
        path, because the happy path would hide it. */
        std::fs::write(repo.join("f.txt"), "editing in main\n").unwrap();
        crate::carry::park_main(&app).await;
        assert_eq!(branch(), "feature/x-2", "a dirty main does not park");
        assert_eq!(
            crate::git::current_branch(&tree).unwrap(),
            "main",
            "and nothing was taken off the worktree for it",
        );
        git(&["checkout", "-q", "--", "f.txt"], &repo);

        // A stopped conversation in that tree, recorded on the base it holds.
        let resting = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(resting, "w".into(), tree.clone(), None);
            s.branch = Some("main".into());
            s.had_a_turn = true;
            s.set_state(State::Exited);
            inner.sessions.insert(resting, s);
        }

        crate::carry::park_main(&app).await;
        assert_eq!(branch(), "main", "main took its base back");
        /* The record names the branch its tree holds now. Left on the base, it read
        as main's conversation to `to_carry`, and the next move of main would have
        carried it away from the tree its work is in. */
        assert_eq!(
            app.inner.read().await.sessions[&resting].branch.as_deref(),
            Some("worktree-w"),
            "the conversation in the tree still names the base it gave up",
        );
        assert_eq!(
            crate::git::current_branch(&tree).unwrap(),
            "worktree-w",
            "the tree keeps its content and gets a name of its own",
        );
        /* And the *record* followed the branch. `reconcile` only ever adds to a
        workspace's set, so a base left in there is claimed by two workspaces
        for good — which `AppState::worktree_holding` and the snapshot's PR lookup both
        read. Asserted here because the git side passing says nothing about it. */
        assert!(
            !app.inner.read().await.workspaces["w"]
                .branches
                .iter()
                .any(|b| b == "main"),
            "the worktree still claims the base it gave up",
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The fix-pr guard used to ask `is_busy()` while the spawn enforces `is_live`,
    /// so a session sitting idle on the branch passed a guard whose refusal reads
    /// "live session" and was only stopped later, once the run looked started. Both
    /// now read this.
    #[tokio::test]
    async fn an_idle_session_on_the_branch_still_makes_it_busy() {
        let dir = crate::testutil::scratch("busy");
        let cfg = crate::config::Config::parse(&format!(
            r#"{{"main_checkout":{:?}}}"#,
            dir.to_string_lossy()
        ))
        .expect("parse");
        let app = crate::state::AppState::new(cfg, "t".into(), crate::window::Chrome::None);

        let id = uuid::Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            inner.workspaces.insert(
                "pr-4".into(),
                crate::model::Workspace {
                    id: "pr-4".into(),
                    path: dir.join("pr-4"),
                    kind: crate::model::WorkspaceKind::Worktree {
                        name: "pr-4".into(),
                    },
                    branches: ["feature".to_string()].into_iter().collect(),
                    processes: Vec::new(),
                    occupant: None,
                    tree: crate::model::Tree {
                        branch: Some("feature".into()),
                        ..Default::default()
                    },
                    banked: None,
                },
            );
            let mut s = Session::new(id, "pr-4".into(), dir.join("pr-4"), None);
            // Idle, not mid-turn — the case the two rules disagreed on. Its pid is
            // this test process, because `live_sessions_in` also wants it alive.
            s.set_state(State::YourTurn {
                since: std::time::SystemTime::now(),
                reason: TurnReason::TurnComplete,
            });
            s.pid = Some(std::process::id());
            inner.sessions.insert(id, s);
        }
        assert_eq!(
            branch_busy(&app, &locate_pr(&app, 4, "feature").await.unwrap())
                .await
                .as_deref(),
            Some("pr-4")
        );

        // Archived is the other side of the same rule: nothing is running there.
        {
            let mut inner = app.inner.write().await;
            inner
                .sessions
                .get_mut(&id)
                .unwrap()
                .set_state(State::Archived { resumable: true });
        }
        assert_eq!(
            branch_busy(&app, &locate_pr(&app, 4, "feature").await.unwrap()).await,
            None
        );
        // A branch no worktree holds is never busy.
        assert_eq!(
            branch_busy(&app, &locate_pr(&app, 4, "other").await.unwrap()).await,
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_worktree_names_that_would_escape_the_worktrees_dir() {
        assert!(validate_worktree_name("invoice-export").is_ok());
        assert!(validate_worktree_name("../../etc").is_err());
        assert!(validate_worktree_name("a/b").is_err());
        assert!(validate_worktree_name(".hidden").is_err());
        assert!(validate_worktree_name("").is_err());
    }

    // Mirrors the real ng-watch spec (`config::default_main_processes`) so these
    // health-scan tests track the patterns actually shipped.
    #[test]
    fn reads_the_worktree_name_out_of_a_path() {
        let dir = PathBuf::from("/repo/.claude/worktrees");
        let p = PathBuf::from("/repo/.claude/worktrees/invoice/src/Foo.php");
        assert_eq!(worktree_name_of(&p, &dir), Some("invoice".to_string()));
        assert_eq!(worktree_name_of(&PathBuf::from("/repo/src"), &dir), None);
        assert_eq!(
            worktree_of(&p, &dir),
            Some(("invoice".to_string(), dir.join("invoice"))),
            "a path inside the tree gives the tree's root"
        );
    }
}
