//! One key into an agent's pane on behalf of somebody who is not looking at it: the
//! number that answers its question, and the escape that stops its turn.
//!
//! **A key means whatever the pane shows when it lands**, so both are checked against
//! what the agent says about itself ([`crate::osc::Status`]) as the byte is queued, and
//! not against what the caller saw. A late number is a character left in the prompt box,
//! and a second escape opens the rewind picker. What the agent says next is the only
//! proof that it took the key.

use super::{no_such_session, AppState};
use crate::model::{Refusal, Session, SessionId, State};
use crate::osc::{BlockedOn, Status};
use crate::pty::PtyHandle;
use anyhow::{bail, Result};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How long an agent gets to say it took the key. Measured under 0.1s for Claude Code
/// 2.1.355, Codex and Antigravity, so this is for a machine under load.
const TAKEN: Duration = Duration::from_secs(3);

/// How long after a line was typed an agent that reports its state has begun on it.
/// Measured at 0.7s with the gap before the return in it, and 1.0s right after a start.
const BEGUN: Duration = Duration::from_secs(3);
/// How long an agent that has said nothing yet may still be starting.
const STARTED: Duration = Duration::from_secs(30);

/// Type `text` at an agent as a turn, and see that it was sent.
///
/// **An agent that is not reading yet gets the text and its return in one read**, which is
/// a paste, so the line sat in the box with nothing to say so. `SessionStart` comes before
/// that moment: on a busy machine Claude Code 2.1.318 read its first key 6s after it, and
/// 12 of 12 lines typed in between were lost. So the wait begins at its first report, and
/// one that still says it is idle after [`BEGUN`] gets the return again, unless something
/// was typed since: that would send somebody's draft.
pub fn send_line(pty: &Arc<PtyHandle>, text: &str) {
    pty.type_and_send(text.as_bytes());
    // `/model` and its like open a picker and start no turn, and a return would choose in
    // it. A skill's command has a colon, and does start one.
    let command = text.split_whitespace().next().unwrap_or_default();
    if command.starts_with('/') && !command.contains(':') {
        return;
    }
    let (pty, text) = (pty.clone(), text.to_string());
    tokio::spawn(async move {
        let mut said = pty.status();
        // One that never reports is left alone, as it was.
        let started = said.wait_for(Option::is_some);
        if !matches!(tokio::time::timeout(STARTED, started).await, Ok(Ok(_))) {
            return;
        }
        // Read here, because a terminal answers what an agent asks as it starts, and that
        // is input too. The gap is for the last of those answers.
        tokio::time::sleep(crate::pty::TYPE_GAP).await;
        let typed = pty.last_input();
        let begun =
            |s: &Option<Status>| matches!(s, Some(Status::Working | Status::Blocked { .. }));
        if tokio::time::timeout(BEGUN, said.wait_for(begun))
            .await
            .is_ok()
        {
            return;
        }
        let idle = matches!(*said.borrow(), Some(Status::Idle { .. } | Status::Done));
        // What is in the box says it best: a draft that was put back is not the line.
        let words = |s: &str| s.split_whitespace().collect::<String>();
        let there = pty
            .draft()
            .is_none_or(|p| !p.whole || words(&p.text) == words(&text));
        if idle && there && pty.last_input() == typed {
            tracing::info!("a line was typed and not taken; sending its return again");
            let _ = pty.write(b"\r");
        }
    });
}

impl AppState {
    /// Answer the agent's own question with the option at `option`, counted from 0, and
    /// say which one that was.
    pub async fn choose(&self, id: SessionId, question: Uuid, option: usize) -> Result<String> {
        let (label, _) = self
            .press(
                id,
                |s, said| {
                    let name = s.label().unwrap_or(&s.workspace);
                    if !s.agent.answers_by_number() {
                        bail!("{} takes its answers in its own pane only", s.agent);
                    }
                    let open = matches!(
                        said,
                        Some(Status::Blocked {
                            on: BlockedOn::Question,
                            ..
                        })
                    );
                    let Some(asking) = s.asking().filter(|a| open && a.id == question) else {
                        return Err(Refusal::Busy(format!(
                            "{name} is not asking that question any more"
                        ))
                        .into());
                    };
                    // Neither menu is measured, so what a number does there is not known.
                    let [one] = asking.questions.as_slice() else {
                        bail!("{name} asks several questions at once; answer them in its pane");
                    };
                    if one.multi_select {
                        bail!("{name} takes several answers to this; give them in its pane");
                    }
                    let key = u8::try_from(option).ok().filter(|n| *n < 9);
                    let (Some(n), Some(picked)) = (key, one.options.get(option)) else {
                        bail!("that is not one of the options");
                    };
                    Ok((vec![b'1' + n], picked.label.clone()))
                },
                |was, now| was != now,
            )
            .await?;
        Ok(label)
    }

    /// Stop the turn an agent is in. `false` when the turn ended by itself first.
    ///
    /// The session's own state is moved by the report that follows
    /// (`spawn::watch_status`), which also sends what waited for the turn to end.
    pub async fn interrupt(&self, id: SessionId) -> Result<bool> {
        let ((), now) = self
            .press(
                id,
                |s, said| {
                    let name = s.label().unwrap_or(&s.workspace);
                    match (&s.state, said) {
                        (State::Working, Some(Status::Working)) => Ok((b"\x1b".to_vec(), ())),
                        (State::Working, None) => {
                            bail!("{name} does not report its state; stop it in its pane")
                        }
                        _ => Err(Refusal::Busy(format!("{name} is not working")).into()),
                    }
                },
                // A command another hook approves is blocked for an instant.
                |_, now| !matches!(now, Some(Status::Working | Status::Blocked { .. })),
            )
            .await?;
        Ok(matches!(now, Some(Status::Idle { .. })))
    }

    /// Queue the key `check` allows, and wait until the agent's report is one that
    /// `taken` accepts. Answers what `check` made, and that report.
    async fn press<T>(
        &self,
        id: SessionId,
        check: impl FnOnce(&Session, &Option<Status>) -> Result<(Vec<u8>, T)>,
        taken: impl Fn(&Option<Status>, &Option<Status>) -> bool,
    ) -> Result<(T, Option<Status>)> {
        let pty = {
            let inner = self.inner.read().await;
            let s = inner.sessions.get(&id).ok_or_else(|| no_such_session(id))?;
            let Some(pty) = s.pty.clone().filter(|p| p.is_alive()) else {
                bail!("that session is not running");
            };
            pty
        };
        // Held until the report, because until then the agent still says what allowed the
        // first key, and a second device would pass the same check.
        let Some(_held) = pty.hold_keys() else {
            return Err(Refusal::Busy("another key is on its way to that session".into()).into());
        };
        let mut said = pty.status();
        let (made, before) = {
            let inner = self.inner.read().await;
            let s = inner.sessions.get(&id).ok_or_else(|| no_such_session(id))?;
            if !s.pty.as_ref().is_some_and(|p| Arc::ptr_eq(p, &pty)) {
                bail!("that session was restarted");
            }
            let before = said.borrow_and_update().clone();
            let (key, made) = check(s, &before)?;
            pty.write(&key)?;
            (made, before)
        };
        let heard = tokio::time::timeout(TAKEN, said.wait_for(|now| taken(&before, now)))
            .await
            .ok()
            .and_then(|r| r.ok().map(|now| now.clone()));
        match heard {
            Some(now) => Ok((made, now)),
            None => Err(Refusal::Busy(
                "the key was sent and the agent did not react; look at its pane".into(),
            )
            .into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Asking, TurnReason, WaitedTool, MAIN, QUESTION_TOOL};

    const WORKING: &str = r"\033]7501;state=working\033\\";
    const IDLE: &str = r"\033]7501;state=idle\033\\";
    const ASKS: &str = r"\033]7501;state=blocked:kind=question\033\\";

    /// An agent that says `first`, and for every key it reads writes `[key]` and `then`.
    /// `tr`, because `od` on macOS pads with more spaces than the one on Linux.
    async fn agent(first: &str, then: &str) -> (Arc<AppState>, SessionId, Arc<PtyHandle>) {
        let (app, dir) = crate::testutil::app("keys");
        let script = format!(
            "stty raw -echo; printf '{first}up'; while k=$(dd bs=1 count=1 2>/dev/null | od -An -tx1 | tr -d ' '); do \
             [ -n \"$k\" ] || exit; printf '[%s]{then}' \"$k\"; done"
        );
        let pane = PtyHandle::spawn(
            &["sh".into(), "-c".into(), script],
            &dir,
            &[],
            &[],
            (24, 80),
        )
        .unwrap()
        .handle;
        shows(&pane, "up").await;
        let id = Uuid::new_v4();
        let mut s = Session::new(id, MAIN.to_string(), dir, None);
        s.set_state(State::Working);
        s.pty = Some(pane.clone());
        app.inner.write().await.sessions.insert(id, s);
        (app, id, pane)
    }

    async fn shows(pane: &PtyHandle, what: &str) {
        for _ in 0..500 {
            if String::from_utf8_lossy(&pane.snapshot()).contains(what) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the pane never showed {what:?}");
    }

    fn keys(pane: &PtyHandle) -> usize {
        pane.snapshot().iter().filter(|b| **b == b'[').count()
    }

    /// Put a question on the session, as `PermissionRequest` does.
    async fn asks(app: &AppState, id: SessionId, questions: serde_json::Value) -> Uuid {
        let asking = Asking::read(Some(&serde_json::json!({ "questions": questions }))).unwrap();
        let question = asking.id;
        app.with_session(id, |s| {
            s.wait_for(TurnReason::AskedAQuestion);
            s.waits_on_tool = Some(WaitedTool {
                tool: QUESTION_TOOL.into(),
                agent: None,
                asking: Some(asking),
            });
        })
        .await;
        question
    }

    fn colours() -> serde_json::Value {
        serde_json::json!([{ "question": "Which?", "options": [{ "label": "Red" }, { "label": "Green" }] }])
    }

    /// Two devices at once are one key, and the one that was late is told so.
    #[tokio::test]
    async fn a_question_takes_one_answer() {
        let (app, id, pane) = agent(ASKS, WORKING).await;
        let question = asks(&app, id, colours()).await;
        let (a, b) = tokio::join!(app.choose(id, question, 1), app.choose(id, question, 0));
        assert_eq!(a.unwrap(), "Green");
        assert!(b.is_err());
        shows(&pane, "[32]").await;
        // The session may still show the question; the agent says it is past it.
        assert!(app.choose(id, question, 0).await.is_err());
        assert_eq!(keys(&pane), 1);
        let _ = pane.kill();
    }

    /// Everything that is not the one menu a number is known to answer gets no key.
    #[tokio::test]
    async fn a_number_goes_nowhere_else() {
        let (app, id, pane) = agent(ASKS, WORKING).await;
        assert!(
            app.choose(id, Uuid::new_v4(), 0).await.is_err(),
            "no question"
        );
        let first = asks(&app, id, colours()).await;
        let second = asks(&app, id, colours()).await;
        assert!(app.choose(id, first, 0).await.is_err(), "the one before");
        assert!(app.choose(id, second, 2).await.is_err(), "no such option");
        let two = serde_json::json!([{ "question": "a" }, { "question": "b" }]);
        let two = asks(&app, id, two).await;
        assert!(app.choose(id, two, 0).await.is_err(), "two questions");
        let many = serde_json::json!([{ "question": "a", "multiSelect": true, "options": [{ "label": "x" }] }]);
        let many = asks(&app, id, many).await;
        assert!(app.choose(id, many, 0).await.is_err(), "several answers");
        assert!(
            app.interrupt(id).await.is_err(),
            "an escape would reject it"
        );
        assert_eq!(keys(&pane), 0);
        let _ = pane.kill();
    }

    /// One escape for a turn, however many ask, and none once it is over.
    #[tokio::test]
    async fn a_turn_is_stopped_once() {
        let (app, id, pane) = agent(WORKING, IDLE).await;
        let (a, b) = tokio::join!(app.interrupt(id), app.interrupt(id));
        assert!(a.unwrap());
        assert!(b.is_err());
        // Before any watcher has moved the session: the agent's own word is enough.
        assert!(app.interrupt(id).await.is_err());
        shows(&pane, "[1b]").await;
        assert_eq!(keys(&pane), 1);
        let _ = pane.kill();
    }

    /// An agent that says nothing is never sent a key, and one that ignores it is not
    /// reported as stopped.
    #[tokio::test]
    async fn a_stop_nobody_confirms_is_not_a_stop() {
        let (app, id, pane) = agent("", "").await;
        assert!(app.interrupt(id).await.is_err());
        assert_eq!(keys(&pane), 0);
        let _ = pane.kill();

        let (app, id, pane) = agent(WORKING, "").await;
        assert!(app.interrupt(id).await.is_err());
        shows(&pane, "[1b]").await;
        let _ = pane.kill();
    }

    /// The return is sent again to an agent that did not begin, and to no other.
    #[tokio::test]
    async fn a_line_that_was_not_taken_is_sent_again() {
        let (_a, _, slept) = agent(IDLE, "").await;
        let (_b, _, took) = agent(IDLE, WORKING).await;
        let (_c, _, typing) = agent(IDLE, "").await;
        let (_d, _, silent) = agent("", "").await;
        // Its first report comes after the line, as from one that is still starting.
        let (_e, _, late) = agent("", IDLE).await;
        for pane in [&slept, &took, &typing, &silent, &late] {
            send_line(pane, "x");
        }
        send_line(&took, "/model");
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        typing.write(b"y").unwrap();
        tokio::time::sleep(BEGUN).await;
        assert_eq!(keys(&late), 3, "x, its return, and the return again");
        assert_eq!(keys(&slept), 3, "x, its return, and the return again");
        assert_eq!(keys(&took), 1 + 1 + 6 + 1);
        assert_eq!(keys(&typing), 3, "x, its return, and what was typed since");
        assert_eq!(keys(&silent), 2, "nothing says that one is idle");
        for pane in [slept, took, typing, silent, late] {
            let _ = pane.kill();
        }
    }
}
