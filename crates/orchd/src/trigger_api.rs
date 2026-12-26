//! The automations page's routes.
//!
//! All of them take the app token, which agents do not hold, so no session can write
//! itself a rule. None belongs in `ASK_ROUTES`.

use anyhow::Context;
use axum::extract::{Path, State};
use axum::Json;
use serde::Serialize;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

use crate::api::{refuse, ApiError, ApiResult};
use crate::state::AppState;
use crate::tracker::{self, Board, Named, Story};
use crate::trigger::{Rule, Rules};
use crate::trigger_run::Pick;
use crate::usage::Reading;

/// Save the rules. `revision` is the one the page edited, and an older one is
/// refused rather than written over a newer.
pub async fn save(
    State(app): State<Arc<AppState>>,
    Json(mut next): Json<Rules>,
) -> ApiResult<serde_json::Value> {
    if let Err(why) = next.check() {
        refuse!("{why}");
    }
    let revision = {
        let mut inner = app.inner.write().await;
        if inner.trigger_rules.revision != next.revision {
            refuse!("the rules changed in another window; reopen the page and try again");
        }
        next.revision += 1;
        let revision = next.revision;
        inner.set_trigger_rules(next)?;
        revision
    };
    // A rule about stories counts from now, and the first look is what now is.
    app.tracker_look.notify_one();
    app.notify().await;
    Ok(Json(json!({ "revision": revision })))
}

async fn rule_of(app: &AppState, id: Uuid) -> Result<Rule, ApiError> {
    let inner = app.inner.read().await;
    let rule = inner.trigger_rules.get(id).cloned();
    Ok(rule.context("that rule is gone")?)
}

/// The epics and the states a rule can watch.
pub async fn board(State(app): State<Arc<AppState>>) -> ApiResult<Board> {
    Ok(Json(crate::trigger_look::board(&app).await?))
}

/// The stories Run now can be pressed for, by key and name.
pub async fn stories(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Vec<Named>> {
    let rule = rule_of(&app, id).await?;
    let all = crate::trigger_look::stories_of(&app, &rule).await?;
    let named = |s: Story| Named {
        id: s.key,
        name: s.name,
    };
    Ok(Json(all.into_iter().map(named).collect()))
}

/// Start a rule without its conditions, for what [`Pick`] says.
pub async fn run(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(pick): Json<Pick>,
) -> ApiResult<serde_json::Value> {
    let rule = rule_of(&app, id).await?;
    // Two presses would cut two worktrees.
    let Some(_claim) = app.try_claim(format!("rule:{id}:{pick:?}")) else {
        refuse!("that rule is already starting");
    };
    let session = crate::trigger_run::run_now(&app, &rule, pick).await?;
    Ok(Json(json!({ "session": session })))
}

/// What the editor offers, read when it opens rather than carried in every snapshot.
#[derive(Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleChoices")
)]
pub struct Choices {
    /// The skills you and the project wrote. The daemon's own are the page's to name.
    pub skills: Vec<crate::skills::Own>,
    pub claude: Option<Reading>,
    pub codex: Option<Reading>,
    /// The base branches of the PRs and reviews in the last poll, and the checkout's.
    pub bases: Vec<String>,
    /// Whether the app can read this project's tracker, so a rule can listen to stories.
    pub stories: bool,
}

pub async fn choices(State(app): State<Arc<AppState>>) -> ApiResult<Choices> {
    let main = app.cfg.main_checkout.clone();
    let (skills, codex) = crate::proc::run_blocking("reading skills and usage", move || {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        (
            crate::skills::own(&main, home.as_deref()),
            crate::usage::codex(),
        )
    })
    .await?;
    let inner = app.inner.read().await;
    let mut bases: Vec<String> = inner
        .prs
        .iter()
        .map(|p| p.base_ref.clone())
        .chain(inner.queued_reviews().filter_map(|r| r.base_ref.clone()))
        .filter(|b| !b.is_empty())
        .collect();
    let own = &app.cfg.upstream_ref;
    bases.push(own.split_once('/').map_or(own.as_str(), |(_, b)| b).into());
    bases.sort();
    bases.dedup();
    Ok(Json(Choices {
        skills,
        claude: inner.triggers.claude,
        codex,
        bases,
        stories: app.cfg.tracker.as_ref().is_some_and(tracker::readable),
    }))
}

/// The page was touched: what the "I am away" condition measures from.
pub async fn here(State(app): State<Arc<AppState>>) -> ApiResult<serde_json::Value> {
    crate::trigger_run::here(&app);
    Ok(Json(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_save_from_an_older_revision_is_refused() {
        let (app, _dir) = crate::testutil::app("trig-rev");
        assert!(save(State(app.clone()), Json(Rules::default()))
            .await
            .is_ok());
        let again = save(State(app.clone()), Json(Rules::default())).await;
        assert!(again.is_err(), "revision 0 was written over revision 1");
    }
}
