//! Walking through the whole review queue: a few prepared, the next on a finish.
//!
//! One press takes the PRs the pane shows. `walkthrough_count` of them are open at a time,
//! and one more starts when you finish one, so there is always something to read and
//! the tokens are spent only on what you get to.
//!
//! **Nothing starts except from a queue just read.** The review poll calls [`top_up`]
//! when it lands, and a finish asks for a poll rather than starting anything itself.
//! So a PR that merged in the meantime is no longer in the list and is dropped.
//!
//! **In memory.** After a restart the prepared sessions are still on the rail, and
//! another press goes on: a PR with a live review counts as prepared.

use anyhow::{bail, Result};
use std::sync::Arc;

use crate::forge::{Forge, PrOutcome};
use crate::model::SessionId;
use crate::reviews::ReviewState;
use crate::state::{AppState, Inner};
use crate::walk::Walk;

/// The queue's PRs, in its order: those you could review now, and all it lists.
fn listed(inner: &Inner, requested_only: bool) -> Option<(Vec<u64>, Vec<u64>)> {
    let ReviewState::Ok(q) = &inner.reviews else {
        return None;
    };
    // The page offers the filter only where a row says whether it asked.
    let reviewable: Vec<u64> = q
        .actionable
        .iter()
        .filter(|r| !requested_only || r.requested == Some(true))
        .map(|r| r.number)
        .collect();
    let all = q.actionable.iter().chain(&q.blocked);
    Some((reviewable, all.map(|r| r.number).collect()))
}

/// Walk through the queue. The first ones start when the poll this asks for lands.
pub async fn start(app: &Arc<AppState>, requested_only: bool) -> Result<usize> {
    let count = {
        let mut inner = app.inner.write().await;
        if inner.walk.is_some() {
            bail!("already walking through the queue");
        }
        let Some((todo, _)) = listed(&inner, requested_only) else {
            bail!("the review queue has not been read");
        };
        if todo.is_empty() {
            bail!("no reviews to walk through");
        }
        let count = todo.len();
        inner.walk = Some(Walk {
            todo,
            ..Walk::default()
        });
        count
    };
    app.review_refresh.notify_one();
    app.notify().await;
    Ok(count)
}

/// Start no more. What is prepared stays open.
pub async fn stop(app: &Arc<AppState>) {
    app.inner.write().await.walk = None;
    app.notify().await;
}

/// `session` is finished with, by `orch done` or by closing it: its place is free.
pub async fn finished(app: &Arc<AppState>, session: SessionId) {
    let freed = {
        let mut inner = app.inner.write().await;
        let Some(walk) = inner.walk.as_mut() else {
            return;
        };
        let before = walk.ready.len();
        walk.ready.retain(|(_, id)| *id != session);
        let freed = walk.ready.len() < before;
        if walk.is_over() {
            inner.walk = None;
        }
        freed
    };
    if freed {
        app.review_refresh.notify_one();
        app.notify().await;
    }
}

/// Fill the free places from the queue that was just read.
pub async fn top_up(app: &Arc<AppState>) {
    let left = {
        let mut inner = app.inner.write().await;
        let Some((reviewable, all)) = listed(&inner, false) else {
            return;
        };
        let Some(mut walk) = inner.walk.take() else {
            return;
        };
        walk.keep(&reviewable);
        // Closed without a word to `finished`: a session deleted while it slept.
        walk.ready.retain(|(_, id)| {
            inner
                .sessions
                .get(id)
                .is_some_and(|s| s.state.is_live() || s.asleep)
        });
        let left: Vec<_> = walk
            .ready
            .iter()
            .filter(|(pr, _)| !all.contains(pr))
            .copied()
            .collect();
        inner.walk = Some(walk);
        left
    };
    for (pr, session) in left {
        drop_if_ended(app, pr, session).await;
    }

    while let Some(pr) = next(app).await {
        app.notify().await;
        let started = crate::triage::spawn_review_session(app, pr).await;
        let mut inner = app.inner.write().await;
        // Stopped meanwhile: the session stays, and nothing counts it.
        let Some(walk) = inner.walk.as_mut() else {
            break;
        };
        walk.starting.retain(|n| *n != pr);
        match started {
            Ok(id) => walk.ready.push((pr, id)),
            Err(e) => {
                tracing::warn!(pr, "walkthrough did not start: {e:#}");
                walk.trouble = Some(format!("#{pr} did not start: {e:#}"));
            }
        }
    }

    {
        let mut inner = app.inner.write().await;
        if inner.walk.as_ref().is_some_and(Walk::is_over) {
            inner.walk = None;
        }
    }
    app.notify().await;
}

async fn next(app: &Arc<AppState>) -> Option<u64> {
    let most = app.settings().walkthrough_count as usize;
    app.inner.write().await.walk.as_mut()?.take(most)
}

/// A prepared PR left the queue. When it merged or closed, its place is free and its
/// row says so. The session stays: you may be in the middle of it.
///
/// Asked of the forge, because a PR leaves a queue for other reasons too, such as
/// your own review landing on it.
async fn drop_if_ended(app: &Arc<AppState>, pr: u64, session: SessionId) {
    let asking = app.clone();
    let answer = crate::proc::run_blocking("asking whether a PR ended", move || {
        let slug = asking.repos.upstream.as_deref().unwrap_or_default();
        let Some((owner, name)) = slug.split_once('/') else {
            return Ok(None);
        };
        let (owner, name) = (owner.to_string(), name.to_string());
        let token = crate::forge::resolve_token(asking.cfg.github_token_file.as_deref())?;
        crate::forge::ForgeImpl::for_kind(asking.cfg.forge, owner, name, token.value).pr_outcome(pr)
    })
    .await;
    let ended = match answer {
        Ok(Ok(Some(ended))) => ended,
        Ok(Ok(None)) => return,
        // It keeps its place, and the next poll asks again.
        Ok(Err(e)) | Err(e) => {
            tracing::debug!(pr, "could not ask whether it ended: {e:#}");
            return;
        }
    };
    let word = match ended.outcome {
        PrOutcome::Merged => "merged",
        PrOutcome::Closed => "closed",
    };
    let mut inner = app.inner.write().await;
    if let Some(s) = inner.sessions.get_mut(&session) {
        // The rail draws it after the number, `Review #12 merged`.
        s.name.get_or_insert_with(|| word.to_string());
    }
    if let Some(walk) = inner.walk.as_mut() {
        walk.ready.retain(|(_, id)| *id != session);
    }
}
