//! The automations page's routes, and `orch automations`.
//!
//! The page's take the app token, which agents do not hold. The agent's take its ask
//! token, and every one of them is a question to the person first, because a rule
//! starts agents later with nobody watching: a session may *propose* a rule, and only
//! a yes in the app writes it.

use anyhow::Context;
use axum::extract::{Path, State};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

use crate::api::{approve, ask_token_ok, asked, refuse, ApiError, ApiResult};
use crate::model::Approval;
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
    app.reviews_wanted().await;
    app.notify().await;
    Ok(Json(json!({ "revision": revision })))
}

#[derive(Deserialize)]
pub struct AgentSave {
    rule: Rule,
    /// Change the rule with this id. Without it the id must be new.
    #[serde(default)]
    replace: bool,
}

/// `orch automations add | edit`: one rule, written once the person says yes.
///
/// The daemon reads, changes and writes the list under one lock, so the agent never
/// handles `revision`; the page's editor, still open on the old list, is refused at
/// its next save the way a second window is.
pub async fn agent_save(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<AgentSave>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let rule = body.rule;
    let shown = serde_json::to_string_pretty(&rule)?;
    let revision = {
        let mut inner = app.inner.write().await;
        let mut next = Rules::clone(&inner.trigger_rules);
        let old = next.rules.iter_mut().find(|r| r.id == rule.id);
        let detail = match (old, body.replace) {
            (Some(old), true) => {
                let was = serde_json::to_string_pretty(old)?;
                *old = rule.clone();
                line_diff(&was, &shown)
            }
            (None, false) => {
                next.rules.push(rule.clone());
                shown.clone()
            }
            (Some(_), false) => refuse!(
                "a rule with the id {} exists; `orch automations edit` changes it",
                rule.id
            ),
            (None, true) => refuse!("there is no rule {}", rule.id),
        };
        // Before the question, so the person is never asked about a rule the save
        // would then refuse.
        if let Err(why) = next.check() {
            refuse!("{why}");
        }
        let verb = if body.replace { "change" } else { "add" };
        let question = format!(
            "This session wants to {verb} the automation \"{}\". Save it?",
            rule.name.trim()
        );
        let caller = inner
            .sessions
            .get_mut(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        if let Some(ask) = approve(caller, Approval::RuleSave(shown), question, &detail)? {
            drop(inner);
            app.notify().await;
            return Ok(Json(asked(ask)));
        }
        next.revision += 1;
        let revision = next.revision;
        inner.set_trigger_rules(next)?;
        revision
    };
    app.tracker_look.notify_one();
    app.reviews_wanted().await;
    app.notify().await;
    Ok(Json(json!({ "rule": rule.id, "revision": revision })))
}

#[derive(Deserialize)]
pub struct AgentRule {
    rule: Uuid,
    #[serde(flatten)]
    pick: Pick,
}

/// `orch automations rm`.
pub async fn agent_delete(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<AgentRule>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    {
        let mut inner = app.inner.write().await;
        let mut next = Rules::clone(&inner.trigger_rules);
        let Some(at) = next.rules.iter().position(|r| r.id == body.rule) else {
            refuse!("there is no rule {}", body.rule);
        };
        let gone = next.rules.remove(at);
        let question = format!(
            "This session wants to delete the automation \"{}\". Delete it?",
            gone.name.trim()
        );
        let caller = inner
            .sessions
            .get_mut(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        let detail = "It stops starting agents. Its past runs go with it.";
        if let Some(ask) = approve(caller, Approval::RuleDelete(body.rule), question, detail)? {
            drop(inner);
            app.notify().await;
            return Ok(Json(asked(ask)));
        }
        next.revision += 1;
        inner.set_trigger_rules(next)?;
    }
    app.notify().await;
    Ok(Json(json!({ "deleted": body.rule })))
}

/// `orch automations run`: the page's Run now, once the person says yes.
pub async fn agent_run(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<AgentRule>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let rule = rule_of(&app, body.rule).await?;
    let pick = body.pick;
    {
        let mut inner = app.inner.write().await;
        let what = match (&pick.number, &pick.story) {
            (Some(n), _) => format!(" for #{n}"),
            (None, Some(s)) => format!(" for {s}"),
            (None, None) => String::new(),
        };
        let question = format!(
            "This session wants to run the automation \"{}\"{what} now. Run it?",
            rule.name.trim()
        );
        let caller = inner
            .sessions
            .get_mut(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        let act = Approval::RuleRun(rule.id, format!("{pick:?}"));
        let detail = "Like Run now on the page: its conditions and its limit are skipped.";
        if let Some(ask) = approve(caller, act, question, detail)? {
            drop(inner);
            app.notify().await;
            return Ok(Json(asked(ask)));
        }
    }
    let Some(_claim) = app.try_claim(format!("rule:{}:{pick:?}", rule.id)) else {
        refuse!("that rule is already starting");
    };
    let session = crate::trigger_run::run_now(&app, &rule, pick).await?;
    Ok(Json(json!({ "session": session })))
}

/// `old` to `new` a line at a time, marked `-` and `+` so the ask box colours it as
/// a diff: a change to one field of a rule is otherwise a needle in its whole JSON.
fn line_diff(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    // `same[i][j]`: the longest run of lines `a[i..]` and `b[j..]` share. A rule is
    // tens of lines, so the square is small.
    let mut same = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            same[i][j] = if a[i] == b[j] {
                same[i + 1][j + 1] + 1
            } else {
                same[i + 1][j].max(same[i][j + 1])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push(format!(" {}", a[i]));
            (i, j) = (i + 1, j + 1);
        } else if i < a.len() && (j == b.len() || same[i + 1][j] >= same[i][j + 1]) {
            // The old line first, the way a diff reads.
            out.push(format!("-{}", a[i]));
            i += 1;
        } else {
            out.push(format!("+{}", b[j]));
            j += 1;
        }
    }
    out.join("\n")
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
    /// The labels on those PRs and reviews.
    pub labels: Vec<String>,
    /// Whether the app can read this project's tracker, so a rule can listen to stories.
    pub stories: bool,
    /// Whether this project has the walkthrough on, so a rule can start one.
    pub walkthrough: bool,
    /// The efforts each agent takes.
    pub claude_efforts: &'static [&'static str],
    pub codex_efforts: &'static [&'static str],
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
    let on_prs = inner.prs.iter().flat_map(|p| &p.labels);
    let mut labels: Vec<String> = on_prs
        .chain(inner.queued_reviews().flat_map(|r| &r.labels))
        .cloned()
        .collect();
    labels.sort_unstable();
    labels.dedup();
    Ok(Json(Choices {
        skills,
        claude: inner.triggers.claude,
        codex,
        bases,
        labels,
        stories: app.cfg.tracker.as_ref().is_some_and(tracker::readable),
        walkthrough: app.cfg.walkthrough_preview,
        claude_efforts: crate::agent::Agent::Claude.efforts(),
        codex_efforts: crate::agent::Agent::Codex.efforts(),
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

    #[tokio::test]
    async fn an_agent_writes_a_rule_only_after_a_yes_to_that_rule() {
        use crate::api::{answer, AnswerBody, APPROVE};
        use crate::model::{Session, MAIN};

        let (app, dir) = crate::testutil::app("trig-agent");
        let caller = Uuid::new_v4();
        app.inner.write().await.sessions.insert(
            caller,
            Session::new(caller, MAIN.to_string(), dir.clone(), None),
        );
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-orch-token", "t".parse().unwrap());
        let id = Uuid::new_v4();
        let rule = |prompt: &str, percent: u32| -> Rule {
            serde_json::from_value(json!({
                "id": id, "name": "Red", "on": true,
                "when": [{ "type": "pr.checks_red", "base": null, "off": false }],
                "if": [{ "type": "usage.claude", "is": "less", "percent": percent, "off": false }],
                "do": { "agent": "claude", "skill": null, "args": "", "prompt": prompt, "in": "own-worktree" },
            }))
            .unwrap()
        };
        let save = |rule: Rule, replace: bool| {
            agent_save(
                State(app.clone()),
                Path(caller),
                headers.clone(),
                Json(AgentSave { rule, replace }),
            )
        };
        let yes = |v: serde_json::Value| {
            let ask: Uuid = v["ask"].as_str().unwrap().parse().unwrap();
            answer(
                State(app.clone()),
                Path(caller),
                Json(AnswerBody {
                    ask,
                    answer: APPROVE.into(),
                    text: None,
                }),
            )
        };
        let rules = || async { app.inner.read().await.trigger_rules.rules.clone() };

        // A rule the page would refuse is refused before anybody is asked.
        let said = format!("{:#}", save(rule("x", 0), false).await.expect_err("bad").0);
        assert!(said.contains("between 1 and 100"), "{said}");
        assert!(app.inner.read().await.sessions[&caller]
            .interaction
            .is_none());

        let asked = save(rule("look at {pr}", 80), false)
            .await
            .map_err(|e| e.0)
            .unwrap()
            .0;
        assert_eq!(asked["asked"], true);
        assert!(rules().await.is_empty(), "written before the yes");
        let _ = yes(asked).await.map_err(|e| e.0).unwrap();
        let saved = save(rule("look at {pr}", 80), false)
            .await
            .map_err(|e| e.0)
            .unwrap()
            .0;
        assert_eq!(saved["revision"], 1);
        assert_eq!(rules().await, vec![rule("look at {pr}", 80)]);

        // Adding the same id again is not an edit in disguise.
        let said = format!("{:#}", save(rule("y", 80), false).await.expect_err("dup").0);
        assert!(said.contains("exists"), "{said}");

        // An edit shows what changes, and a yes to it does not cover another prompt.
        let asked = save(rule("fix {pr}", 80), true)
            .await
            .map_err(|e| e.0)
            .unwrap()
            .0;
        let shown = app.inner.read().await.sessions[&caller]
            .interaction
            .clone()
            .unwrap()
            .detail
            .unwrap();
        assert!(
            shown.contains("-    \"prompt\": \"look at {pr}\""),
            "{shown}"
        );
        assert!(shown.contains("+    \"prompt\": \"fix {pr}\""), "{shown}");
        let _ = yes(asked).await.map_err(|e| e.0).unwrap();
        let other = save(rule("delete everything", 80), true)
            .await
            .map_err(|e| e.0)
            .unwrap()
            .0;
        assert_eq!(other["asked"], true, "a yes to one prompt wrote another");
        assert_eq!(rules().await, vec![rule("look at {pr}", 80)]);

        // Delete asks too, and goes on a yes.
        app.inner
            .write()
            .await
            .sessions
            .get_mut(&caller)
            .unwrap()
            .interaction = None;
        let delete = || {
            agent_delete(
                State(app.clone()),
                Path(caller),
                headers.clone(),
                Json(AgentRule {
                    rule: id,
                    pick: Pick::default(),
                }),
            )
        };
        let asked = delete().await.map_err(|e| e.0).unwrap().0;
        assert_eq!(rules().await.len(), 1, "deleted before the yes");
        let _ = yes(asked).await.map_err(|e| e.0).unwrap();
        assert_eq!(
            delete().await.map_err(|e| e.0).unwrap().0["deleted"],
            json!(id)
        );
        assert!(rules().await.is_empty());
    }

    #[test]
    fn a_line_diff_marks_only_what_changed() {
        assert_eq!(line_diff("a\nb\nc", "a\nx\nc"), " a\n-b\n+x\n c");
        assert_eq!(line_diff("", "a"), "+a");
        assert_eq!(line_diff("a", ""), "-a");
    }
}
