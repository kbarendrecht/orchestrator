//! Keeping a few reviews prepared, for the rules that say so ([`Kind::ReviewWaiting`]).
//!
//! `walkthrough_count` of them are open at a time, and one more starts when you finish
//! one, so there is always something to read and the tokens are spent only on what you
//! get to. Which review is next is [`crate::trigger::Store::next_review`]'s.
//!
//! **Nothing starts except from a queue just read.** The review poll calls
//! [`keep_ready`] when it lands, and a finish asks for a poll
//! ([`AppState::review_ended`]) rather than starting anything itself. So a PR that merged
//! in the meantime is no longer in the list.

use std::sync::Arc;

use crate::forge::{Forge, PrOutcome};
use crate::model::{Pass, SessionId};
use crate::reviews::{Review, ReviewState};
use crate::state::{now_ms, AppState, Inner};
use crate::triage::review_tree;
use crate::trigger::{is_yours, Fire, Kind, QueueRow, Subject};
use crate::trigger_run::{about, facts, open, run_in_turn};

/// Fill the free places from the queue that was just read.
pub async fn keep_ready(app: &Arc<AppState>) {
    name_ended(app).await;
    let rules: Vec<_> = {
        let inner = app.inner.read().await;
        let waits = inner
            .trigger_rules
            .rules
            .iter()
            .filter(|r| r.keeps_reviews());
        waits.map(|r| r.id).collect()
    };
    if rules.is_empty() {
        return;
    }
    for rule in rules {
        while start_next(app, rule).await {}
    }
    // Why one holds back is on the page, and that changes without a start.
    app.notify().await;
}

/// The queue as the pane shows it, each review with whether you could do it now.
fn queue(inner: &Inner) -> Vec<(Review, bool)> {
    let ReviewState::Ok(q) = &inner.reviews else {
        return Vec::new();
    };
    let ready = q.actionable.iter().map(|r| (r.clone(), true));
    ready
        .chain(q.blocked.iter().map(|r| (r.clone(), false)))
        .collect()
}

/// The open session in the review worktree of `n`.
fn review_of(inner: &Inner, n: u64) -> Option<SessionId> {
    let tree = review_tree(n);
    let mut all = inner.sessions.values();
    all.find(|s| s.workspace == tree && open(s)).map(|s| s.id)
}

/// Start the next review of `rule`. `true` when one started, so there may be another.
async fn start_next(app: &Arc<AppState>, id: uuid::Uuid) -> bool {
    // The start is in the turn too, so the next look counts the session it made.
    let _turn = app.rule_turn.lock().await;
    let (rule, queue) = {
        let inner = app.inner.read().await;
        let rule = inner.trigger_rules.get(id).filter(|r| r.keeps_reviews());
        let Some(rule) = rule.cloned() else {
            return false;
        };
        (rule, queue(&inner))
    };
    let Some((any, _)) = queue.first() else {
        let mut inner = app.inner.write().await;
        inner.with_triggers("no reviews", |s, _| s.nothing_waits(id));
        return false;
    };
    let settings = app.settings();
    let most = settings.walkthrough_count.max(1) as usize;
    let every = settings.reviews_source.every_row_waits();
    let asked = Fire {
        rule: id,
        on: Kind::ReviewWaiting,
        subject: Some(Subject::of_review(any)),
        tracked: None,
        waited: None,
    };
    let facts = facts(app, &rule, &asked).await;
    let next = {
        let mut inner = app.inner.write().await;
        let rows: Vec<QueueRow> = queue
            .iter()
            .map(|(review, ready)| {
                let subject = Subject::of_review(review);
                let mut all = inner.sessions.values();
                QueueRow {
                    review,
                    ready: *ready,
                    yours: is_yours(review, every),
                    open: review_of(&inner, review.number).is_some(),
                    touched: all.any(|s| open(s) && about(s, &subject)),
                }
            })
            .collect();
        let off = rule.action.walks() && !app.cfg.walkthrough_preview;
        inner.with_triggers("reviews wait", |s, _| {
            if off {
                s.hold(
                    id,
                    "the walkthrough is off in Settings, under Reviews",
                    now_ms(),
                );
                return None;
            }
            s.next_review(&rule, &rows, every, most, &facts, now_ms())
        })
    };
    let Some(fire) = next else { return false };
    let Some(n) = fire.subject.as_ref().map(|s| s.number) else {
        return false;
    };
    if !run_in_turn(app, fire).await {
        let mut inner = app.inner.write().await;
        inner.with_triggers("no memory for a review", |s, _| {
            s.not_begun(n);
            s.hold(id, "there is not enough memory", now_ms());
        });
        return false;
    }
    // One that failed is in the runs. The next would most likely fail the same way.
    let started = review_of(&*app.inner.read().await, n).is_some();
    started
}

/// Say it on the rail when the PR of a prepared review merged or closed. The session
/// stays: you may be in the middle of it.
///
/// Asked of the forge, because a PR leaves the queue for other reasons too, such as a
/// request that was taken back.
async fn name_ended(app: &Arc<AppState>) {
    let left: Vec<(u64, SessionId)> = {
        let inner = app.inner.read().await;
        if !matches!(inner.reviews, ReviewState::Ok(_)) {
            return;
        }
        let reviews = inner
            .sessions
            .values()
            .filter(|s| open(s) && s.name.is_none() && inner.triggers.started(s.id));
        reviews
            .filter_map(|s| Some((s.pass.as_ref()?, s.id)))
            .filter(|(p, _)| p.command == Pass::REVIEW)
            .map(|(p, id)| (p.pr, id))
            .filter(|(pr, _)| inner.queued_reviews().all(|r| r.number != *pr))
            .collect()
    };
    for (pr, session) in left {
        let asking = app.clone();
        let answer = crate::proc::run_blocking("asking whether a PR ended", move || {
            let slug = asking.repos.upstream.as_deref().unwrap_or_default();
            let Some((owner, name)) = slug.split_once('/') else {
                return Ok(None);
            };
            let (owner, name) = (owner.to_string(), name.to_string());
            let token = crate::forge::resolve_token(asking.cfg.github_token_file.as_deref())?;
            crate::forge::ForgeImpl::for_kind(asking.cfg.forge, owner, name, token.value)
                .pr_outcome(pr)
        })
        .await;
        let ended = match answer {
            Ok(Ok(Some(ended))) => ended,
            Ok(Ok(None)) => continue,
            // The next poll asks again.
            Ok(Err(e)) | Err(e) => {
                tracing::debug!(pr, "could not ask whether it ended: {e:#}");
                continue;
            }
        };
        let word = match ended.outcome {
            PrOutcome::Merged => "merged",
            PrOutcome::Closed => "closed",
        };
        if let Some(s) = app.inner.write().await.sessions.get_mut(&session) {
            // The rail draws it after the number, `Review #12 merged`.
            s.name.get_or_insert_with(|| word.to_string());
        }
        app.notify().await;
    }
}
