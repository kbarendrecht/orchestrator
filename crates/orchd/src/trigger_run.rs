//! Running an automation rule: the facts its conditions ask for, and its one action.
//!
//! `crate::trigger` decides and this carries it out, through the starts the rail's own
//! buttons use, so a rule has the same guards as a press. The one thing it does not
//! have is your open session: **only a press may type into that one**. A rule that
//! finds you on the branch does not start. A session that sleeps is woken and given
//! the line, and so is one the rule started itself, unless you typed into it since.

use anyhow::{bail, Context, Result};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::agent::Agent;
use crate::forge::{Forge, PrOutcome};
use crate::locate::PrPlace;
use crate::model::{Pass, Session, SessionId, State, TurnReason, MAIN};
use crate::state::{now_ms, AppState, Inner};
use crate::tracker::Story;
use crate::trigger::{
    now_of, Action, Facts, Fire, Kind, Labels, Now, Outcome, Place, Rule, Source, Subject, Test,
    Tracked,
};

/// Run what a poll matched, off the poller: a start cuts a worktree.
pub fn start_all(app: &Arc<AppState>, fires: Vec<Fire>) {
    if fires.is_empty() {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        for fire in fires {
            run(&app, fire).await;
        }
    });
}

/// Tell the rules what became of the PRs under yours. **One answer after the other**: a
/// rule that changes labels has to see what the merge before this one left.
pub fn heard_below(app: &Arc<AppState>, answers: Vec<(u64, Option<PrOutcome>)>) {
    if answers.is_empty() {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        for (n, became) in answers {
            let fires = {
                let mut inner = app.inner.write().await;
                let prs = inner.prs.clone();
                inner.with_triggers("a pr under yours", |s, rules| {
                    s.saw_below(rules, &prs, n, became)
                })
            };
            for fire in fires {
                run(&app, fire).await;
            }
        }
    });
}

/// Start what waits for its turn, one for each rule that has nothing at work.
pub async fn take_turns(app: &Arc<AppState>) {
    let queued = app.inner.read().await.triggers.queued();
    for id in queued {
        loop {
            let next = {
                let inner = app.inner.read().await;
                match inner.trigger_rules.get(id) {
                    Some(rule) if !busy(&inner, rule) => inner.triggers.next_waiting(id),
                    _ => None,
                }
            };
            let Some(fire) = next else { break };
            // One that was skipped or failed leaves the turn to the next.
            if !run(app, fire).await {
                break;
            }
        }
    }
}

/// Decide about one event and carry it out. `false` when it has to wait longer.
async fn run(app: &Arc<AppState>, fire: Fire) -> bool {
    // One at a time, so "fewer than 3 agents work" sees the one before this.
    let _turn = app.rule_turn.lock().await;
    run_in_turn(app, fire).await
}

/// [`run`] for a caller that holds `rule_turn`.
pub(crate) async fn run_in_turn(app: &Arc<AppState>, fire: Fire) -> bool {
    let n = fire.subject.as_ref().map(|s| s.number);
    let Some(rule) = app.inner.read().await.trigger_rules.get(fire.rule).cloned() else {
        return false;
    };
    // Switched off while the one before it was starting.
    if !rule.on {
        return false;
    }
    let key = fire.key();
    let facts = facts(app, &rule, &fire).await;
    let decided = app
        .inner
        .write()
        .await
        .with_triggers("a rule decided", |s, _| {
            let attempt = s.decide(&rule, &fire, &facts)?;
            s.counted(&fire, facts.today);
            Ok(attempt)
        });
    let outcome = match decided {
        Err(outcome) => outcome,
        Ok(attempt) => match carry_out(app, &rule, &fire, attempt, false).await {
            Ok(outcome) => outcome,
            Err(e) => {
                app.inner
                    .write()
                    .await
                    .with_triggers("a rule did not start", |s, _| s.uncount(&fire));
                // Memory comes back. Without this one full moment failed a whole queue.
                let full = e.downcast_ref::<crate::headroom::NoRoom>().is_some();
                if full && (fire.waited.is_some() || fire.on == Kind::ReviewWaiting) {
                    tracing::debug!(rule = %rule.name, "a turn waits: {e}");
                    return false;
                }
                match e.downcast_ref::<InUse>() {
                    Some(_) => Outcome::Skipped { why: e.to_string() },
                    None => Outcome::Failed {
                        why: format!("Did not start: {e:#}"),
                    },
                }
            }
        },
    };
    tracing::info!(rule = %rule.name, about = ?key, ?outcome, "an automation rule ran");
    app.inner.write().await.with_triggers("a rule ran", |s, _| {
        if let Some(waited) = fire.waited {
            s.drop_run(rule.id, waited);
        }
        s.note(rule.id, n, fire.tracked, outcome, now_ms());
    });
    app.notify().await;
    true
}

/// What a press on Run now is for. Nothing, for a rule on the clock or on an epic.
#[derive(Debug, Default, serde::Deserialize)]
pub struct Pick {
    /// A PR or a review.
    #[serde(default)]
    pub number: Option<u64>,
    /// A story, by its key.
    #[serde(default)]
    pub story: Option<String>,
    /// A run that did not start: the press is for what that one was about.
    #[serde(default)]
    pub run: Option<uuid::Uuid>,
}

/// Start `rule` because somebody pressed Run now: no conditions and no limit, and a
/// session you have open on the branch is given the line, as every press does.
///
/// Answers the session, for an action that has one.
pub async fn run_now(app: &Arc<AppState>, rule: &Rule, pick: Pick) -> Result<Option<SessionId>> {
    let old = {
        let inner = app.inner.read().await;
        let runs = inner.triggers.runs.get(&rule.id).into_iter().flatten();
        runs.clone().find(|r| Some(r.id) == pick.run).cloned()
    };
    if pick.run.is_some() && old.is_none() {
        bail!("that run is no longer in the list");
    }
    let (number, tracked) = old.map_or((pick.number, None), |r| (r.number, r.tracked));
    let (mut subject, mut about) = (None, None);
    match rule.source() {
        Source::Clock => {}
        Source::Prs => {
            let n = number.context("choose a pull request to run it for")?;
            subject = Some(in_last_poll(app, n).await?);
        }
        Source::Stories => {
            about = match (tracked, pick.story) {
                (Some(Tracked::Story(s)), _) => Some(Tracked::Story(s)),
                (_, Some(key)) => {
                    let all = crate::trigger_look::stories_of(app, rule).await?;
                    let found = all.into_iter().find(|s| s.key == key);
                    Some(Tracked::Story(found.with_context(|| {
                        format!("{key} is not in what this rule watches")
                    })?))
                }
                _ => bail!("choose a story to run it for"),
            };
        }
        // As it is now, also for a run from last week.
        Source::Epic => about = Some(crate::trigger_look::epic_of(app, rule).await?),
    }
    let on = rule.when.first().context("the rule has no trigger")?.kind;
    let fire = Fire {
        rule: rule.id,
        on,
        subject,
        tracked: about,
        waited: None,
    };
    let _turn = app.rule_turn.lock().await;
    let labels = rule.action.labels.as_ref().zip(fire.subject.as_ref());
    if let Some(why) = labels.and_then(|(l, s)| l.refusal(s)) {
        bail!("nothing to change: {why}");
    }
    let outcome = carry_out(app, rule, &fire, 0, true).await?;
    let session = match outcome {
        Outcome::Started { session, .. } => Some(session),
        _ => None,
    };
    let number = fire.subject.as_ref().map(|s| s.number);
    app.inner.write().await.with_triggers("run now", |s, _| {
        if let Some(run) = pick.run {
            s.drop_run(rule.id, run);
        }
        s.note(rule.id, number, fire.tracked, outcome, now_ms());
    });
    app.notify().await;
    Ok(session)
}

async fn in_last_poll(app: &Arc<AppState>, number: u64) -> Result<Subject> {
    let inner = app.inner.read().await;
    inner
        .pr(number)
        .map(|p| Subject::of_pr(p, &inner.prs))
        .or_else(|| {
            inner
                .queued_reviews()
                .find(|r| r.number == number)
                .map(Subject::of_review)
        })
        .with_context(|| format!("#{number} is not in the last poll"))
}

/// Whether `s` is about this PR: on its branch, linked to it, or in its review tree.
pub(crate) fn about(s: &Session, subject: &Subject) -> bool {
    let n = subject.number;
    (subject.head.is_some() && s.branch == subject.head && !s.prs_unlinked.contains(&n))
        || s.prs.iter().any(|p| p.number == n)
        || s.workspace == crate::triage::review_tree(n)
}

/// Whether `s` is about this story: in the worktree of its name, or on a branch that
/// names it.
fn about_story(s: &Session, story: &Story) -> bool {
    s.workspace == story.key || s.branch.as_deref().is_some_and(|b| names(b, &story.key))
}

/// Whether `text` has `key` as a word, so `sc-43` is not in `fix/sc-431`.
fn names(text: &str, key: &str) -> bool {
    let (text, key) = (text.to_ascii_lowercase(), key.to_ascii_lowercase());
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    text.match_indices(&key).any(|(at, _)| {
        let before = text.get(..at).and_then(|t| t.chars().next_back());
        let after = text.get(at + key.len()..).and_then(|t| t.chars().next());
        !word(before) && !word(after)
    })
}

pub(crate) fn open(s: &Session) -> bool {
    s.state.is_live() || s.asleep
}

/// The sessions `rule` started for the PR or story of `fire` that are still its own, the
/// newest first. All of them without a `fire`.
fn its_own(inner: &Inner, rule: &Rule, fire: Option<&Fire>) -> Vec<SessionId> {
    let mut ids = inner.triggers.sessions_of(rule.id, fire);
    ids.retain(|id| !inner.triggers.taken.contains(id));
    ids
}

/// Whether the last session of `rule` works or waits on you. One you typed into is yours
/// and holds nothing up.
fn busy(inner: &Inner, rule: &Rule) -> bool {
    its_own(inner, rule, None)
        .iter()
        .filter_map(|id| inner.sessions.get(id))
        .find(|s| open(s))
        .is_some_and(|s| matches!(now_of(s), Some(Now::Working | Now::Waking | Now::Waiting)))
}

pub(crate) async fn facts(app: &Arc<AppState>, rule: &Rule, fire: &Fire) -> Facts {
    let asks = |f: fn(&Test) -> bool| rule.conditions.iter().any(|c| !c.off && f(&c.test));
    let now = now_ms() / 1000;
    let codex = if asks(|t| matches!(t, Test::UsageCodex { .. })) {
        crate::proc::run_blocking("reading codex usage", crate::usage::codex)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let main = app.occupancy(MAIN).await;
    let inner = app.inner.read().await;
    let own = its_own(&inner, rule, Some(fire));
    let story = match &fire.tracked {
        Some(Tracked::Story(story)) => Some(story.clone()),
        _ => None,
    };
    let about = |s: &Session| match (&fire.subject, &story) {
        (Some(subject), _) => about(s, subject),
        (_, Some(story)) => about_story(s, story),
        _ => false,
    };
    Facts {
        claude: inner.triggers.claude.map(|r| r.at(now)),
        codex: codex.map(|r| r.at(now)),
        open: inner
            .sessions
            .values()
            .any(|s| open(s) && about(s) && !own.contains(&s.id)),
        story,
        working: inner
            .sessions
            .values()
            .filter(|s| s.state.is_busy())
            .count(),
        main_free: main.live.is_empty() && main.waiting.is_none(),
        away_minutes: now_ms().saturating_sub(app.here_ms.load(Ordering::Relaxed)) / 60_000,
        clock: crate::proc::local_time().map(|t| (t.weekday, t.minute)),
        today: now / 86_400,
    }
}

/// Somebody is in the tree, which is a rule that does not start rather than one that
/// broke.
#[derive(Debug)]
struct InUse(&'static str);

impl std::fmt::Display for InUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InUse {}

/// Do what `rule` says. `attempt` is the try at red checks this is, 0 for no such try.
async fn carry_out(
    app: &Arc<AppState>,
    rule: &Rule,
    fire: &Fire,
    attempt: u32,
    pressed: bool,
) -> Result<Outcome> {
    if let Some(labels) = &rule.action.labels {
        let n = fire.subject.as_ref().context("there is no pull request")?;
        relabel(app, n.number, labels).await?;
        return Ok(Outcome::Done {
            what: labels.done(),
        });
    }
    Ok(Outcome::Started {
        session: start(app, rule, fire, pressed).await?,
        attempt,
        red: attempt > 0,
        green: false,
    })
}

async fn relabel(app: &Arc<AppState>, n: u64, labels: &Labels) -> Result<()> {
    let forge = crate::api::url_forge(app).map_err(|e| e.0)?;
    let change = labels.clone();
    crate::proc::run_blocking("changing labels", move || {
        forge.change_labels(n, change.remove(), change.add())
    })
    .await??;
    // The next poll is minutes away, and the next rule reads these.
    let mut inner = app.inner.write().await;
    if let Some(p) = inner.prs.iter_mut().find(|p| p.number == n) {
        p.labels = labels.applied(&p.labels);
    }
    Ok(())
}

async fn start(app: &Arc<AppState>, rule: &Rule, fire: &Fire, pressed: bool) -> Result<SessionId> {
    let act = &rule.action;
    let Some(subject) = &fire.subject else {
        return match &fire.tracked {
            Some(Tracked::Story(story)) if act.place == Place::OwnWorktree => {
                for_a_story(app, rule, story, fire, pressed).await
            }
            Some(_) => apart(app, rule, fire).await,
            None => on_the_clock(app, rule, fire, pressed).await,
        };
    };
    let n = subject.number;
    // It amends and force-pushes, so this is asked before a session is.
    if act.rewrites() {
        crate::triage::may_push(app, n).await?;
    }
    if act.place != Place::OwnWorktree {
        return apart(app, rule, fire).await;
    }

    if act.walks() {
        // One that is open is still being read, and its chapters are about its own commit.
        let open = app.live_sessions_in(&crate::triage::review_tree(n)).await;
        return match open.first() {
            Some(id) if pressed => Ok(*id),
            Some(_) => bail!(InUse("a review of it is open")),
            None => crate::triage::spawn_review_for(app, n, Some(act)).await,
        };
    }

    let reviews = subject.is_review() || act.built_in() == Some(Pass::REVIEW);
    let (tree, located) = if reviews {
        (crate::triage::review_tree(n), None)
    } else {
        let head = subject.head.as_deref().context("its branch is not known")?;
        let located = crate::locate::locate_pr(app, n, head).await?;
        let tree = match &located.place {
            PrPlace::Worktree { ws, .. } => ws.clone(),
            PrPlace::Main => MAIN.to_string(),
            PrPlace::Foreign(why) => bail!("{why}"),
            // No tree, so nobody is in it.
            PrPlace::Nowhere => String::new(),
        };
        (tree, Some(located))
    };
    if let Some(id) = hand_over(app, rule, &tree, fire, pressed).await? {
        return Ok(id);
    }

    match act.built_in() {
        Some(Pass::REVIEW) => crate::triage::spawn_review_for(app, n, Some(act)).await,
        Some(Pass::FIX_PR) => crate::fix_pr::start_for(app, n, Some(act)).await,
        Some(own) => {
            let head = subject.head.as_deref().context("its branch is not known")?;
            crate::triage::spawn_command_for(app, n, head, own, Some(act)).await
        }
        None => {
            let name = match &located {
                None => crate::triage::ensure_review_tree(app, n).await?,
                Some(at) => {
                    if let Some(g) = crate::triage::gate(app, n, at).await? {
                        return Err(g.refusal());
                    }
                    let head = subject.head.as_deref().unwrap_or_default();
                    crate::spawn::ensure_pr_worktree_at(app, n, head, at).await?
                }
            };
            let path = app
                .workspace_path(&name)
                .await
                .context("the worktree is gone")?;
            skill_is_in(act, &path)?;
            fresh(app, rule, Some(&name), None, fire).await
        }
    }
}

/// A session in main, or in a worktree cut for it.
async fn apart(app: &Arc<AppState>, rule: &Rule, fire: &Fire) -> Result<SessionId> {
    let at = (rule.action.place == Place::Main).then_some(MAIN);
    if at.is_some() {
        crate::lifecycle::refuse_if_occupied(app, MAIN, None)
            .await
            .map_err(|_| InUse("main is in use"))?;
    }
    skill_is_in(&rule.action, &app.cfg.main_checkout)?;
    fresh(app, rule, at, None, fire).await
}

/// A session in the worktree with the story's name, cut when it is not there. **The name
/// is what links the work**: the branch gets it, and a tracker looks for it there.
async fn for_a_story(
    app: &Arc<AppState>,
    rule: &Rule,
    story: &Story,
    fire: &Fire,
    pressed: bool,
) -> Result<SessionId> {
    let tree = story.key.as_str();
    if let Some(id) = hand_over(app, rule, tree, fire, pressed).await? {
        return Ok(id);
    }
    let path = app.workspace_path(tree).await;
    skill_is_in(
        &rule.action,
        path.as_deref().unwrap_or(&app.cfg.main_checkout),
    )?;
    let (at, name) = match path {
        Some(_) => (Some(tree), None),
        None => (None, Some(tree)),
    };
    fresh(app, rule, at, name, fire).await
}

/// Start a rule at its time.
///
/// **Not while its last session works or waits on you**, or a rule every two hours
/// piles up agents behind one question.
async fn on_the_clock(
    app: &Arc<AppState>,
    rule: &Rule,
    fire: &Fire,
    pressed: bool,
) -> Result<SessionId> {
    if !pressed && busy(&*app.inner.read().await, rule) {
        bail!(InUse("its last session is not done"));
    }
    apart(app, rule, fire).await
}

/// Give the line to the session in `tree`, when there is one that may have it.
/// `None` when nobody is there.
async fn hand_over(
    app: &Arc<AppState>,
    rule: &Rule,
    tree: &str,
    fire: &Fire,
    pressed: bool,
) -> Result<Option<SessionId>> {
    let found = {
        let inner = app.inner.read().await;
        let own = its_own(&inner, rule, Some(fire));
        inner
            .sessions
            .values()
            .filter(|s| s.workspace == tree && open(s))
            // Awake before asleep: two in one tree are a session and its sleeping fork.
            .max_by_key(|s| (s.state.is_live(), s.created_at))
            .map(|s| (s.id, s.agent, s.state.clone(), own.contains(&s.id)))
    };
    let Some((id, agent, state, own)) = found else {
        return Ok(None);
    };
    let act = &rule.action;
    let awake = state.is_live();
    if awake && !own && !pressed {
        bail!(InUse("a session is open"));
    }
    if awake && !pressed && !at_prompt(&state) {
        bail!(InUse("its last session is not done"));
    }
    let line = line_for(act, agent, fire)?;
    if awake {
        app.type_user_turn(id, &line).await?;
        // Working from the moment it is typed, as `triage::hand_to_live_session` does.
        app.with_session(id, |s| s.set_state(State::Working)).await;
    } else {
        app.with_session(id, |s| s.inbox.push(line.into())).await;
        crate::lifecycle::wake_for_a_message(app, id).await;
    }
    app.notify().await;
    Ok(Some(id))
}

/// Whether a line typed now is a prompt and not an answer to something.
fn at_prompt(state: &State) -> bool {
    matches!(state, State::YourTurn { reason, .. } if !reason.awaits_an_answer()
        && *reason != TurnReason::Ready)
}

fn line_for(act: &Action, agent: Agent, fire: &Fire) -> Result<String> {
    if !act.runs_on(agent) {
        bail!(
            "the session on the branch is {agent}, which cannot run {}",
            act.skill.as_deref().unwrap_or_default()
        );
    }
    let n = fire.subject.as_ref().map(|s| s.number);
    Ok(act.line(agent, n, fire.tracked.as_ref()))
}

/// A skill can be missing on the branch of a PR, and Claude Code would answer the
/// line with "unknown command" in a session nobody is watching.
fn skill_is_in(act: &Action, tree: &std::path::Path) -> Result<()> {
    let Some(skill) = &act.skill else {
        return Ok(());
    };
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    if crate::skills::command_file(skill, tree, home.as_deref()).is_none() {
        bail!("the skill {skill} is not on this branch");
    }
    Ok(())
}

/// A session of its own for the line, named after the rule: in `workspace`, or in a new
/// worktree that gets `tree` as its name when it has to have one.
async fn fresh(
    app: &Arc<AppState>,
    rule: &Rule,
    workspace: Option<&str>,
    tree: Option<&str>,
    fire: &Fire,
) -> Result<SessionId> {
    let agent = crate::spawn::run_agent(app, Some(&rule.action)).await?;
    let (id, _, _) = crate::api::spawn_here(
        app,
        agent,
        workspace,
        tree,
        Some(line_for(&rule.action, agent, fire)?.into()),
        rule.action.launch(),
    )
    .await
    .map_err(|e| e.0)?;
    let of = match (&fire.subject, &fire.tracked) {
        (Some(s), _) => format!(" #{}", s.number),
        (_, Some(Tracked::Story(story))) => format!(" {}", story.key),
        _ => String::new(),
    };
    let name: String = format!("{}{of}", rule.name.trim())
        .chars()
        .take(80)
        .collect();
    app.with_session(id, |s| s.name = Some(name)).await;
    Ok(id)
}

/// Somebody touched the page.
pub fn here(app: &AppState) {
    app.here_ms.store(now_ms(), Ordering::Relaxed);
}

/// Somebody typed into `id`. A session a rule started is theirs from then on.
pub async fn typed_into(app: &Arc<AppState>, id: SessionId) {
    let mut inner = app.inner.write().await;
    if inner.triggers.started(id) && !inner.triggers.taken.contains(&id) {
        inner.with_triggers("typed into", |s, _| s.taken.insert(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_names_a_story_only_as_a_whole_word() {
        assert!(names("fix/SC-43-total", "sc-43"));
        assert!(names("worktree-sc-43", "sc-43"));
        assert!(!names("fix/sc-431", "sc-43"));
        assert!(!names("disc-43", "sc-43"));
    }
}
