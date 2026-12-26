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
use crate::locate::PrPlace;
use crate::model::{Pass, Session, SessionId, State, TurnReason, MAIN};
use crate::state::{now_ms, AppState, Inner};
use crate::trigger::{now_of, Action, Facts, Fire, Kind, Now, Outcome, Place, Rule, Subject, Test};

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

async fn run(app: &Arc<AppState>, fire: Fire) {
    // One at a time, so "fewer than 3 agents work" sees the one before this.
    let _turn = app.rule_turn.lock().await;
    let n = fire.subject.as_ref().map(|s| s.number);
    let Some(rule) = app.inner.read().await.trigger_rules.get(fire.rule).cloned() else {
        return;
    };
    // Switched off while the one before it was starting.
    if !rule.on {
        return;
    }
    let facts = facts(app, &rule, fire.subject.as_ref()).await;
    let decided = app
        .inner
        .write()
        .await
        .with_triggers("a rule decided", |s, _| {
            let attempt = s.decide(&rule, &fire, &facts)?;
            if let Some(n) = n {
                s.counted(rule.id, n);
            }
            Ok(attempt)
        });
    let outcome = match decided {
        Err(outcome) => outcome,
        Ok(attempt) => match start(app, &rule, fire.subject.as_ref(), false).await {
            Ok(session) => Outcome::Started {
                session,
                attempt,
                red: fire.on == Kind::PrChecksRed,
                green: false,
            },
            Err(e) => {
                if let Some(n) = n {
                    app.inner
                        .write()
                        .await
                        .with_triggers("a rule did not start", |s, _| s.uncount(rule.id, n));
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
    tracing::info!(rule = %rule.name, pr = ?n, ?outcome, "an automation rule ran");
    app.inner
        .write()
        .await
        .with_triggers("a rule ran", |s, _| s.note(rule.id, n, outcome, now_ms()));
    app.notify().await;
}

/// Start `rule` because somebody pressed Run now, for `number` unless it is on the
/// clock: no conditions and no limit, and a session you have open on the branch is
/// given the line, as every press does.
pub async fn run_now(app: &Arc<AppState>, rule: &Rule, number: Option<u64>) -> Result<SessionId> {
    let number = number.filter(|_| !rule.on_clock());
    let subject = match number {
        None if rule.on_clock() => None,
        None => bail!("choose a pull request to run it for"),
        Some(n) => Some(in_last_poll(app, n).await?),
    };
    let _turn = app.rule_turn.lock().await;
    let session = start(app, rule, subject.as_ref(), true).await?;
    let outcome = Outcome::Started {
        session,
        attempt: 0,
        red: false,
        green: false,
    };
    app.inner
        .write()
        .await
        .with_triggers("run now", |s, _| s.note(rule.id, number, outcome, now_ms()));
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
fn about(s: &Session, subject: &Subject) -> bool {
    let n = subject.number;
    (subject.head.is_some() && s.branch == subject.head && !s.prs_unlinked.contains(&n))
        || s.prs.iter().any(|p| p.number == n)
        || s.workspace == crate::triage::review_tree(n)
}

fn open(s: &Session) -> bool {
    s.state.is_live() || s.asleep
}

/// The sessions `rule` started for this PR that are still its own, the newest first.
fn its_own(inner: &Inner, rule: &Rule, number: Option<u64>) -> Vec<SessionId> {
    let mut ids = inner.triggers.sessions_of(rule.id, number);
    ids.retain(|id| !inner.triggers.taken.contains(id));
    ids
}

async fn facts(app: &Arc<AppState>, rule: &Rule, subject: Option<&Subject>) -> Facts {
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
    let own = its_own(&inner, rule, subject.map(|s| s.number));
    Facts {
        claude: inner.triggers.claude.map(|r| r.at(now)),
        codex: codex.map(|r| r.at(now)),
        open: subject.is_some_and(|subject| {
            inner
                .sessions
                .values()
                .any(|s| open(s) && about(s, subject) && !own.contains(&s.id))
        }),
        working: inner
            .sessions
            .values()
            .filter(|s| s.state.is_busy())
            .count(),
        main_free: main.live.is_empty() && main.waiting.is_none(),
        away_minutes: now_ms().saturating_sub(app.here_ms.load(Ordering::Relaxed)) / 60_000,
        clock: crate::proc::local_time().map(|t| (t.weekday, t.minute)),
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

async fn start(
    app: &Arc<AppState>,
    rule: &Rule,
    subject: Option<&Subject>,
    pressed: bool,
) -> Result<SessionId> {
    let act = &rule.action;
    let Some(subject) = subject else {
        return on_the_clock(app, rule, pressed).await;
    };
    let n = subject.number;
    // It amends and force-pushes, so this is asked before a session is.
    if act.rewrites() {
        crate::triage::may_push(app, n).await?;
    }
    if act.place != Place::OwnWorktree {
        return apart(app, rule, Some(n)).await;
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
    if let Some(id) = hand_over(app, rule, &tree, n, pressed).await? {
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
            fresh(app, rule, Some(&name), Some(n)).await
        }
    }
}

/// A session in main, or in a worktree cut for it.
async fn apart(app: &Arc<AppState>, rule: &Rule, n: Option<u64>) -> Result<SessionId> {
    let at = (rule.action.place == Place::Main).then_some(MAIN);
    if at.is_some() {
        crate::lifecycle::refuse_if_occupied(app, MAIN, None)
            .await
            .map_err(|_| InUse("main is in use"))?;
    }
    skill_is_in(&rule.action, &app.cfg.main_checkout)?;
    fresh(app, rule, at, n).await
}

/// Start a rule that has no PR.
///
/// **Not while its last session works or waits on you**, or a rule every two hours
/// piles up agents behind one question. One you typed into is yours and holds nothing
/// up.
async fn on_the_clock(app: &Arc<AppState>, rule: &Rule, pressed: bool) -> Result<SessionId> {
    let busy = {
        let inner = app.inner.read().await;
        its_own(&inner, rule, None)
            .iter()
            .filter_map(|id| inner.sessions.get(id))
            .find(|s| open(s))
            .is_some_and(|s| matches!(now_of(s), Some(Now::Working | Now::Waking | Now::Waiting)))
    };
    if busy && !pressed {
        bail!(InUse("its last session is not done"));
    }
    apart(app, rule, None).await
}

/// Give the line to the session in `tree`, when there is one that may have it.
/// `None` when nobody is there.
async fn hand_over(
    app: &Arc<AppState>,
    rule: &Rule,
    tree: &str,
    n: u64,
    pressed: bool,
) -> Result<Option<SessionId>> {
    let found = {
        let inner = app.inner.read().await;
        let own = its_own(&inner, rule, Some(n));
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
    let line = line_for(act, agent, n)?;
    if awake {
        app.type_user_turn(id, &line).await?;
        // Working from the moment it is typed, as `triage::hand_to_live_session` does.
        app.with_session(id, |s| s.set_state(State::Working)).await;
    } else {
        app.with_session(id, |s| s.inbox.push(line)).await;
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

fn line_for(act: &Action, agent: Agent, n: u64) -> Result<String> {
    if !act.runs_on(agent) {
        bail!(
            "the session on the branch is {agent}, which cannot run {}",
            act.skill.as_deref().unwrap_or_default()
        );
    }
    Ok(act.line(agent, Some(n)))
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

/// A session of its own for the line, named after the rule.
async fn fresh(
    app: &Arc<AppState>,
    rule: &Rule,
    workspace: Option<&str>,
    n: Option<u64>,
) -> Result<SessionId> {
    let agent = crate::spawn::run_agent(app, Some(&rule.action)).await?;
    let (id, _, _) = crate::api::spawn_here(
        app,
        agent,
        workspace,
        None,
        Some(rule.action.line(agent, n)),
        crate::agent::Launch::default(),
    )
    .await
    .map_err(|e| e.0)?;
    let of = n.map(|n| format!(" #{n}")).unwrap_or_default();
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
