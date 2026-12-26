//! A session's life past its first start: resume, wake, and the guard that
//! says whether a tree is free to start one in.
//!
//! Routes, hooks and the review hand-off all resume or wake sessions, so this is
//! the one place that does it; `api` adapts it to HTTP. It answers in `anyhow`,
//! and a `Refusal` in the chain still sets the status a route answers with.

use anyhow::Context;
use std::sync::Arc;
use uuid::Uuid;

use crate::model::*;
use crate::spawn;
use crate::state::AppState;

/// Refuse if a workspace already holds a live session.
///
/// One live session per workspace: two agents in one checkout share a cwd and edit
/// the same files, and the daemon's dirty-tracking and reconcile are per-workspace,
/// so a second one is corruption waiting to happen. Main enforces this through
/// `claim_main`; this is the same rule for every other tree, applied at the paths a
/// person or agent asks for a session — `new_session`, `open_pr`, resume.
///
/// Deliberately *not* inside `spawn_session`: the swap's `relocate_session` goes
/// straight through that and legitimately holds both trees' sessions for the instant
/// it exchanges them. The guard lives at the request boundary so that internal move
/// is exempt. The trade-off is a narrow window — the check and the later insert are
/// not one atomic step, so two *simultaneous* duplicate requests could both pass —
/// which teardown already tolerates and which only the (rejected) in-`spawn_session`
/// version would close.
///
/// `resuming` is the session a resume is bringing back, which may itself be the one
/// auto-resume is still waiting to reach — it does not occupy its own workspace.
pub(crate) async fn refuse_if_occupied(
    app: &Arc<AppState>,
    workspace: &str,
    resuming: Option<SessionId>,
) -> anyhow::Result<()> {
    // The one relaxation, and it is main's alone: a worktree exists so that two
    // pieces of work do not share an index, so lifting it there would undo the
    // thing the worktree is for.
    if workspace == MAIN && app.settings().allow_several_in_main {
        return Ok(());
    }
    // A session auto-resume has not reached yet holds its tree too
    // (`AppState::occupancy`), except against its own resume.
    let occupancy = app.occupancy(workspace).await;
    let held = occupancy
        .live
        .first()
        .copied()
        .or(occupancy.waiting.filter(|id| Some(*id) != resuming));
    let Some(held) = held else {
        return Ok(());
    };
    // Name it the way the rail does, so the message points at a row you can find.
    let who = {
        let inner = app.inner.read().await;
        inner
            .sessions
            .get(&held)
            .and_then(|s| s.label().map(str::to_owned))
            .unwrap_or_else(|| crate::model::short_id(&held))
    };
    Err(anyhow::anyhow!(
        "{workspace} already has a live session ({who}); close it before starting another"
    ))
}

/// Wake every session asleep in this checkout and wait until each is at its
/// prompt, or until `deadline`. Answers how many came up and how many are still
/// on their way. For `ListAgents`, which can only list a session that runs.
///
/// The wake runs detached, so a deadline that passes stops the waiting, never a
/// resume half-way through.
pub async fn wake_for_a_list(app: &Arc<AppState>, deadline: std::time::Duration) -> (usize, usize) {
    let owed: Vec<SessionId> = {
        let inner = app.inner.read().await;
        let mut owed: Vec<&crate::model::Session> = inner
            .sessions
            .values()
            .filter(|s| s.asleep && !s.state.is_live())
            .collect();
        owed.sort_by_key(|s| s.created_at);
        owed.iter().map(|s| s.id).collect()
    };
    wake_and_wait(app, owed, deadline).await
}

/// Wake the sleeper `ListAgents` would have called by `workspace`, for a
/// `SendMessage` aimed at it, and wait as [`wake_for_a_list`] does. `None` when
/// nothing here sleeps in that workspace; `Some(Err)` when there is no memory to
/// wake it, which is said rather than waited out.
///
/// **Two sleepers in one workspace: the one used last.** A session and its fork
/// can share a tree, and the one you were in most recently is the one somebody
/// is most likely writing to.
pub async fn wake_named(
    app: &Arc<AppState>,
    workspace: &str,
    deadline: std::time::Duration,
) -> Option<Result<(usize, usize), String>> {
    let id = {
        let inner = app.inner.read().await;
        inner
            .sessions
            .values()
            .filter(|s| s.asleep && !s.state.is_live() && s.workspace == workspace)
            .max_by_key(|s| s.state_since)
            .map(|s| s.id)
    }?;
    if let Err(why) = crate::headroom::check() {
        return Some(Err(why));
    }
    Some(Ok(wake_and_wait(app, vec![id], deadline).await))
}

/// Wake `owed` with the stagger, detached, and wait until each is at its prompt
/// or `deadline` passes: how many came up, and how many are still on their way.
async fn wake_and_wait(
    app: &Arc<AppState>,
    owed: Vec<SessionId>,
    deadline: std::time::Duration,
) -> (usize, usize) {
    if owed.is_empty() {
        return (0, 0);
    }
    {
        let (app, owed) = (app.clone(), owed.clone());
        tokio::spawn(async move { wake(&app, owed).await });
    }
    let up = |inner: &crate::state::Inner| {
        owed.iter()
            .filter(|id| {
                inner.sessions.get(id).is_some_and(|s| {
                    s.state.is_live() && !matches!(s.state, crate::model::State::Starting)
                })
            })
            .count()
    };
    let began = std::time::Instant::now();
    loop {
        let woken = up(&*app.inner.read().await);
        if woken == owed.len() || began.elapsed() >= deadline {
            return (woken, owed.len() - woken);
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

pub(crate) async fn is_asleep(app: &Arc<AppState>, id: SessionId) -> bool {
    app.with_session(id, |s| s.asleep && !s.state.is_live())
        .await
        .unwrap_or(false)
}

/// Wake `id` if it is asleep, for a message now in its inbox; answers whether it
/// did. The inbox rides the resume (`spawn::Carried`) and `SessionStart` types it
/// in once the prompt is up.
///
pub(crate) async fn wake_for_a_message(app: &Arc<AppState>, id: SessionId) -> bool {
    if !is_asleep(app, id).await {
        return false;
    }
    let app = app.clone();
    tokio::spawn(async move { wake(&app, vec![id]).await });
    true
}

async fn wake(app: &Arc<AppState>, owed: Vec<Uuid>) {
    for (n, id) in owed.into_iter().enumerate() {
        if n > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        }
        // A quit asked for a moment ago may not have landed yet, and a session
        // still live cannot be resumed. The kill escalates within seconds.
        for _ in 0..100 {
            let live = app
                .with_session(id, |s| s.state.is_live())
                .await
                .unwrap_or(false);
            if !live {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        if let Err(e) = revive(app, id).await {
            /* **Not enough memory is the one failure that stays asleep.** It is the
            common one on a full machine, and it passes: the row keeps saying
            sleeping, and a click resumes it once something has been closed. The
            rest wait too, since they would be refused the same way. */
            if e.downcast_ref::<crate::headroom::NoRoom>().is_some() {
                tracing::warn!(session = %id, "left asleep: {}", e);
                return;
            }
            /* Cleared rather than left for the next unfold, which would only fail
            the same way. The conversation stays in the archive, resumable by hand. */
            let unread = app
                .with_session(id, |s| {
                    s.asleep = false;
                    !s.inbox.is_empty()
                })
                .await
                .unwrap_or(false);
            if unread {
                app.inner
                    .write()
                    .await
                    .with_triggers("a session did not wake", |s, _| s.never_woke(id));
            }
            app.notify().await;
            tracing::warn!(session = %id, "could not resume a session the fold quit: {}", e);
        }
    }
}

/// Resume: get the worktree back, then relaunch under the same id.
pub(crate) async fn revive(
    app: &Arc<AppState>,
    id: Uuid,
) -> anyhow::Result<(SessionId, Option<String>)> {
    let (workspace, recovery, cwd) = {
        let inner = app.inner.read().await;
        let s = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        (s.workspace.clone(), s.recovery.clone(), s.cwd.clone())
    };
    let path_exists = cwd.exists();

    if matches!(recovery, Some(ArchiveState::TranscriptOnly)) {
        anyhow::bail!(
            "session {id} is transcript-only: the branch is gone and the commit is unreachable"
        );
    }

    // Resume-into-occupied: the worktree this session lived in may hold a fresh
    // live session now. Refuse before rebuilding anything. The session being revived
    // is archived, so it is never the occupant this finds.
    refuse_if_occupied(app, &workspace, Some(id)).await?;

    // A worktree that was torn down is rebuilt before the session goes back into
    // it. `worktree::revive` owns that, next to the archive that recorded it; the
    // warning it hands back means the branch moved on, which is worth saying and
    // not worth refusing.
    let warning = if path_exists {
        // Standing, but not necessarily *this* conversation's tree — the rebuild
        // that would have noticed is the branch that is skipped here.
        // Off the runtime, because it reads the tree's branch with a git child
        // process, like every other git call on this path.
        let (at, rec) = (cwd.clone(), recovery.clone());
        crate::proc::run_blocking("reading the revived tree's branch", move || {
            crate::worktree::branch_drift(&at, rec.as_ref())
        })
        .await
        .unwrap_or(None)
    } else {
        crate::worktree::revive(app, &cwd, recovery)
            .await
            .with_context(|| format!("session {id}"))?
    };

    // Its recorded pass, not `None`: the run's PR and command are what settles it
    // and what the PR row's `fixing` or `handling` chip reads.
    let pass = {
        let inner = app.inner.read().await;
        inner.sessions.get(&id).and_then(|s| s.pass.clone())
    };
    let new_id = spawn::spawn_session(app, &workspace, pass, spawn::Source::Resume(id)).await?;
    Ok((new_id, warning))
}
