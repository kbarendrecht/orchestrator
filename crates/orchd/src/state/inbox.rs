//! What the daemon tells a session: messages, its inbox, and the notes it types in.

use super::*;

/// How every note the daemon writes to an agent starts, and so how an inbox
/// entry the daemon wrote is told from one you typed.
pub const DAEMON_NOTE: &str = "orchd: ";

/// How many messages one session may send another through `orch tell`.
pub const TELL_CAP: u32 = 3;

/// How long a Send may lie unread before the agent is told. An `orch wait` takes it
/// within milliseconds, but it polls: between two polls nobody is waiting, and
/// telling an agent that is about to read types a turn for nothing.
const UNREAD_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

const UNREAD: &str = "orchd: what was sent to you in the app is waiting. \
                      Run `orch wait` to read it.";

use super::send_line;
use crate::sender::{self, Waiting};

impl AppState {
    /// What this session's agent hears on its next prompt: only what orchd did to
    /// its branch (a restack, a stack rebase), because its commit ids changed.
    ///
    /// **Conflicts, stacks and upstream used to ride here too**, and that was the
    /// problem: they reached a session that was only reading code, and the brief
    /// had two agents negotiate in work that had nothing to do with each other.
    /// They are said at the moment they matter now, the agent's next push
    /// (`crate::push`). Handed over as `additionalContext` (measured on Claude Code
    /// 2.1.318 and Codex 0.166.0), never typed in as a turn.
    pub async fn overlap_note(&self, session: SessionId) -> Option<String> {
        self.inner
            .write()
            .await
            .sessions
            .get_mut(&session)?
            .restacked
            .take()
    }

    /// Queue `text` from session `from` for session `to`, and type it in now if
    /// `to` is idle. Answers whether it was delivered rather than queued.
    ///
    /// **Only between two sessions whose workspaces share a file.** This is the
    /// channel for settling an overlap, not a way for one agent to steer any
    /// other; a pair the daemon has not seen collide is refused.
    ///
    /// **Capped per direction at [`TELL_CAP`].** Two agents in auto mode can keep
    /// each other busy for as long as there is budget, and past a few messages the
    /// question is one for the person anyway, so the refusal says to ask them.
    pub async fn message_session(
        &self,
        from: SessionId,
        to: SessionId,
        text: &str,
    ) -> anyhow::Result<bool> {
        {
            let mut inner = self.inner.write().await;
            if from == to {
                anyhow::bail!("that is you");
            }
            let me = inner
                .sessions
                .get(&from)
                .ok_or_else(|| no_such_session(from))?;
            let them = inner.sessions.get(&to).ok_or_else(|| no_such_session(to))?;
            // A sleeping one takes the message: it queues, and the route wakes it.
            if !them.state.is_live() && !them.asleep {
                anyhow::bail!("{} is not running", crate::model::short_id(&to));
            }
            let (mine, theirs) = (me.workspace.clone(), them.workspace.clone());
            // A pair warned at an edit counts too: the warning tells the agent to
            // talk before it writes, which is before the overlap exists.
            let warned =
                |a: &crate::model::Session, ws: &str| a.edit_warned.iter().any(|(_, w)| w == ws);
            if !inner
                .overlaps
                .iter()
                .any(|p| p.involves(&mine) && p.other(&mine) == theirs)
                && !warned(me, &theirs)
                && !warned(them, &mine)
            {
                anyhow::bail!(
                    "{} has changed no file you changed; `orch tell` is for settling an overlap",
                    crate::model::short_id(&to)
                );
            }
            let sent = me.told.get(&to).copied().unwrap_or(0);
            if sent >= TELL_CAP {
                anyhow::bail!(
                    "you have sent {} {TELL_CAP} messages already; ask the user with `orch ask` instead",
                    crate::model::short_id(&to)
                );
            }
            let who = me.label().unwrap_or(&me.workspace).to_string();
            let branch = inner
                .workspaces
                .get(&mine)
                .and_then(|w| w.tree.branch.clone())
                .map(|b| format!(", branch `{b}`"))
                .unwrap_or_default();
            let left = TELL_CAP - sent - 1;
            let note = format!(
                "orchd: a message from session `{who}` (id {from}, workspace `{mine}`{branch}), \
                 which changes files you changed too:\n\n{}\n\n\
                 Reply with `orch tell {from} --text \"...\"`. You can send it {TELL_CAP} \
                 messages in all; past that, ask the user with `orch ask`.",
                text.trim()
            );
            if let Some(s) = inner.sessions.get_mut(&from) {
                *s.told.entry(to).or_insert(0) += 1;
            }
            if let Some(s) = inner.sessions.get_mut(&to) {
                s.inbox.push(note.into());
            }
            tracing::info!(%from, %to, left, "queued a message between overlapping sessions");
        }
        Ok(self.deliver_inbox(to).await)
    }

    /// "Tell them now" on the Conflicts card: what this session and every
    /// session it conflicts with would hear at their next push, typed in at once,
    /// mid-turn or not. Answers how many sessions were told.
    pub async fn tell_overlaps_now(&self, session: SessionId) -> anyhow::Result<usize> {
        let partners: Vec<SessionId> = {
            let inner = self.inner.read().await;
            let ws = inner
                .sessions
                .get(&session)
                .ok_or_else(|| no_such_session(session))?
                .workspace
                .clone();
            let theirs: std::collections::HashSet<&str> = inner
                .overlaps
                .iter()
                .filter(|p| p.involves(&ws) && inner.real_conflict(p))
                .map(|p| p.other(&ws))
                .collect();
            inner
                .sessions
                .values()
                .filter(|x| x.state.is_live() && theirs.contains(x.workspace.as_str()))
                .map(|x| x.id)
                .collect()
        };
        let mut told = 0;
        for id in std::iter::once(session).chain(partners) {
            if let Some(note) = self.push_brief(id).await {
                if let Some(x) = self.inner.write().await.sessions.get_mut(&id) {
                    x.inbox.push(note.into());
                }
            }
            if self.deliver_inbox_now(id).await.is_ok() {
                told += 1;
            }
        }
        Ok(told)
    }

    /// Type everything waiting in `id`'s inbox in now, whatever the state says:
    /// the overlap card's "Send now", pressed by somebody looking at the pane.
    ///
    /// The state check in [`Self::type_user_turn`] is there for a keystroke landing
    /// on a question or a permission prompt. The state is the daemon's guess, and
    /// a turn that ended on an escape leaves it guessing wrong with nothing to
    /// correct it; the person can see the prompt, so the person decides.
    pub async fn deliver_inbox_now(&self, id: SessionId) -> anyhow::Result<()> {
        let (pty, waiting) = {
            let mut inner = self.inner.write().await;
            let s = inner
                .sessions
                .get_mut(&id)
                .ok_or_else(|| no_such_session(id))?;
            let Some(pty) = s.pty.clone().filter(|p| p.is_alive()) else {
                anyhow::bail!("that session is not running");
            };
            if s.inbox.is_empty() {
                anyhow::bail!("no message is waiting");
            }
            let waiting = std::mem::take(&mut s.inbox);
            sender::keep(&mut s.sent, &waiting);
            (pty, waiting)
        };
        send_line(&pty, &sender::together(&waiting));
        Ok(())
    }

    /// Type everything waiting in `id`'s inbox in as one turn, if `id` can take a
    /// turn now. Called when a message arrives and when a turn ends (`Stop`).
    ///
    /// A session that cannot ([`pty_for_a_turn`]: mid-turn, a permission prompt, an
    /// open question) keeps its messages for the next `Stop`. **Asked and taken under
    /// one lock**: taken first and put back on a refusal, the inbox read empty in
    /// between, to a snapshot and to whatever asks if a message is waiting.
    pub async fn deliver_inbox(&self, id: SessionId) -> bool {
        let (pty, waiting) = {
            let mut inner = self.inner.write().await;
            let Some(s) = inner.sessions.get_mut(&id).filter(|s| !s.inbox.is_empty()) else {
                return false;
            };
            let Ok(pty) = pty_for_a_turn(s) else {
                return false;
            };
            let waiting = std::mem::take(&mut s.inbox);
            sender::keep(&mut s.sent, &waiting);
            (pty, waiting)
        };
        send_line(&pty, &sender::together(&waiting));
        true
    }

    /// [`Self::tell_unread`] after [`UNREAD_GRACE`], without holding the caller up.
    ///
    /// Called on Send, and wherever [`Self::deliver_inbox`] is called because a
    /// session came to rest or started: a restart ends the agent's `orch wait`, and
    /// nothing else starts it again.
    pub fn tell_unread_soon(self: &Arc<Self>, id: SessionId) {
        let app = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(UNREAD_GRACE).await;
            app.tell_unread(id).await;
        });
    }

    /// Tell `id`'s agent that something sent to it is unread, once per Send. One that
    /// cannot take a turn now is told when it next comes to rest.
    async fn tell_unread(&self, id: SessionId) {
        if self.waiting_on_queue(id) {
            return;
        }
        let last = self
            .inner
            .read()
            .await
            .queues
            .get(&id)
            .and_then(crate::queue::Queue::last_sent);
        let Some(last) = last else { return };
        let told = || {
            self.queue_told
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        // Marked before the typing, so two calls at once cannot both type it.
        if told().insert(id, last) == Some(last) {
            return;
        }
        if self.type_user_turn(id, UNREAD).await.is_err() {
            told().remove(&id);
        }
    }

    /// The daemon's notes waiting in `id`'s inbox, taken for a hook to hand over: as
    /// `PostToolUse` context mid-turn, or as the reason a `Stop` keeps the turn
    /// going. Either way it reaches the agent without a turn typed in your name,
    /// which is how the pane showed every message before.
    ///
    /// **Claude Code only.** Measured on 2.1.336: both answers reach the model, and
    /// the transcript keeps them as hook output, not as a prompt. Codex runs a hook
    /// only once its hash is trusted, so it was not measured outside a session the
    /// daemon started, and its messages are still typed in by
    /// [`Self::deliver_inbox`]. An idle session fires no hook at all and is typed
    /// at the same way.
    ///
    /// Only the notes: the inbox also holds a slash command a wake brings
    /// (`/orchd:fix-pr`) and drawer output you sent, and both mean something only
    /// as a typed turn. Those stay, in order, for [`Self::deliver_inbox`].
    pub async fn take_inbox_for_hook(&self, id: SessionId) -> Option<String> {
        let mut inner = self.inner.write().await;
        let s = inner.sessions.get_mut(&id)?;
        if s.agent != crate::agent::Agent::Claude {
            return None;
        }
        let (notes, typed): (Vec<_>, Vec<_>) = std::mem::take(&mut s.inbox)
            .into_iter()
            .partition(|m| m.text.starts_with(DAEMON_NOTE));
        s.inbox = typed;
        (!notes.is_empty()).then(|| sender::together(&notes))
    }

    /// The one-off notice for a session the daemon moved, taken so it is said once.
    ///
    /// Lives beside [`Self::claim_stale_warning`] because it is the same idea and the
    /// same delivery: the daemon has something the agent must know, and a refused
    /// tool call is the only way to say it.
    pub async fn take_arrival_notice(&self, session: SessionId) -> Option<String> {
        let mut inner = self.inner.write().await;
        inner.sessions.get_mut(&session)?.arrival_notice.take()
    }

    /// Whether this session should be interrupted before writing `path`.
    ///
    /// Returns the message once per session per edit; afterwards the write is
    /// allowed, so the agent's retry after re-reading succeeds.
    ///
    /// **Only a session that could have read the old file.** The message says
    /// "after you last read it", and for a session started after the edit that is
    /// false: whatever it read was already the new file. It used to be refused all
    /// the same, on its first write to anything you had touched days before, with a
    /// message about a rewrite it never saw. So an edit older than the session is
    /// no edit to it.
    pub async fn claim_stale_warning(&self, session: SessionId, path: &Path) -> Option<String> {
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let mut inner = self.inner.write().await;
        let started = inner.sessions.get(&session).map(|s| s.created_at);
        let edit = inner.human_edits.get_mut(&real)?;
        if started.is_some_and(|since| edit.at < since) {
            return None;
        }
        if !edit.told.insert(session) {
            return None;
        }
        let ago = edit.at.elapsed().map(|d| d.as_secs()).unwrap_or(0);
        Some(format!(
            "STALE BUFFER: this file was rewritten in the orchestrator's editor {ago}s ago, \
             after you last read it. Re-read {} before writing, or you will overwrite that change.",
            real.display()
        ))
    }

    /// Whether this session should be stopped once before writing `path`, because
    /// another session that is still running changed that file first.
    ///
    /// **Before the conflict, not after it.** The overlap check finds a conflict
    /// once both sides have written it; this is the moment one side is about to,
    /// so the two can agree who changes what. Once per file and other workspace,
    /// because the warning is a refused edit and a retry has to go through.
    ///
    /// Not between the two halves of a stack, where sharing a file is the point,
    /// and not for a generated file, which is regenerated rather than merged.
    pub async fn claim_overlap_warning(&self, session: SessionId, path: &Path) -> Option<String> {
        // Who else changed it, under a read lock: the answer for nearly every edit
        // is nobody, and that has to cost no git.
        let (root, rel, others) = {
            let inner = self.inner.read().await;
            let me = inner.sessions.get(&session)?;
            let ws = me.workspace.clone();
            let root = inner.workspaces.get(&ws)?.path.clone();
            let rel = path
                .strip_prefix(&root)
                .ok()?
                .to_string_lossy()
                .into_owned();
            let others: Vec<(String, SessionId, String)> = inner
                .workspaces
                .values()
                .filter(|w| w.id != ws && w.tree.changed.iter().any(|f| f.path == rel))
                .filter(|w| !me.edit_warned.contains(&(rel.clone(), w.id.clone())))
                .filter(|w| {
                    let key = if ws < w.id {
                        (ws.clone(), w.id.clone())
                    } else {
                        (w.id.clone(), ws.clone())
                    };
                    !inner.stacks.contains_key(&key)
                })
                .filter_map(|w| {
                    let x = inner
                        .sessions
                        .values()
                        .find(|x| x.workspace == w.id && x.state.is_live())?;
                    Some((w.id.clone(), x.id, x.label().unwrap_or(&w.id).to_string()))
                })
                .collect();
            (root, rel, others)
        };
        if others.is_empty() {
            return None;
        }
        let (r, p) = (root.clone(), rel.clone());
        let generated = orchd_base::proc::run_blocking("reading attributes", move || {
            crate::diff::is_generated(&r, &p)
        })
        .await
        .unwrap_or(false);
        if generated {
            return None;
        }
        {
            let mut inner = self.inner.write().await;
            let me = inner.sessions.get_mut(&session)?;
            // Two edits of one file can both get here; only the first is held.
            let fresh: Vec<bool> = others
                .iter()
                .map(|(w, _, _)| me.edit_warned.insert((rel.clone(), w.clone())))
                .collect();
            if !fresh.contains(&true) {
                return None;
            }
        }
        let who: Vec<String> = others
            .iter()
            .map(|(_, id, name)| format!("- `{name}` (id {id})"))
            .collect();
        let first = others.first().map(|(_, id, _)| *id)?;
        Some(format!(
            "orchd: {rel} is also changed by another session that is still running:\n{}\n\
             If you change the same lines, both PRs will conflict. Agree on who changes what \
             with `orch tell {first} --text \"...\"` first if that is likely. This edit was \
             held once so you see this; retry it when you are ready.",
            who.join("\n")
        ))
    }

    /// Type text at a session as an ordinary user turn, or say why a keystroke there
    /// would mean something else ([`pty_for_a_turn`]).
    ///
    /// **On the state, not in `api`, because it is about a session and its pty
    /// and nothing else.** It lived in `api` while only routes called it; the
    /// review hand-off in `triage` then made `api -> fix_pr -> triage -> api` a
    /// cycle the module ratchet refuses.
    pub(crate) async fn type_user_turn(&self, id: SessionId, text: &str) -> anyhow::Result<()> {
        self.type_line(id, &text.into()).await
    }

    /// [`Self::type_user_turn`], for a line that may have come from another device.
    pub(crate) async fn type_line(&self, id: SessionId, line: &Waiting) -> anyhow::Result<()> {
        let pty = {
            let mut inner = self.inner.write().await;
            let s = inner
                .sessions
                .get_mut(&id)
                .ok_or_else(|| crate::state::no_such_session(id))?;
            let pty = pty_for_a_turn(s)?;
            sender::keep(&mut s.sent, std::slice::from_ref(line));
            s.draft.was_sent(&line.text);
            pty
        };

        // The same two-step every typed line uses: write, wait, then send. Claude
        // Code's prompt box drops a `\r` that arrives in the same breath as the text.
        send_line(&pty, &line.text);
        Ok(())
    }

    /// Take a line back before it is typed.
    pub async fn take_back(&self, id: SessionId, line: uuid::Uuid) -> anyhow::Result<Waiting> {
        let mut inner = self.inner.write().await;
        let s = inner
            .sessions
            .get_mut(&id)
            .ok_or_else(|| no_such_session(id))?;
        let at = s.inbox.iter().position(|l| l.id == line);
        let at = at.ok_or_else(|| {
            crate::model::Refusal::Missing("that line is not waiting any more".into())
        })?;
        Ok(s.inbox.remove(at))
    }
}

/// The pty of a session that can take a turn now, or why it cannot.
///
/// The three refusals are the states where the pty is listening for an answer
/// rather than for a prompt: mid-turn (Claude Code submits whatever is half
/// typed), a permission prompt (consent) and an open question (the highlighted
/// choice). `nudge_sessions` learned them first, the drawer's hand-off second, and
/// the rebase button's is the third caller — which is what made this one function
/// instead of three copies of the table.
fn pty_for_a_turn(
    s: &crate::model::Session,
) -> anyhow::Result<std::sync::Arc<crate::pty::PtyHandle>> {
    let name = s.label().unwrap_or(&s.workspace).to_string();
    let Some(pty) = s.pty.clone().filter(|p| p.is_alive()) else {
        anyhow::bail!("{name} is not running — resume it first");
    };
    match &s.state {
        crate::model::State::Starting => {
            anyhow::bail!("{name} is still starting")
        }
        // A red build is drawn over a wait, and a question under it is
        // still a question.
        crate::model::State::YourTurn { reason, .. }
        | crate::model::State::BuildFailing { covers: reason, .. } => match reason {
            // Both take a keystroke as an answer rather than as a prompt.
            crate::model::TurnReason::NeedsPermission => {
                anyhow::bail!("{name} is waiting on a permission prompt; answer that first")
            }
            crate::model::TurnReason::NeedsSignIn => {
                anyhow::bail!("{name} has to be signed in; do that in its pane first")
            }
            crate::model::TurnReason::AskedAQuestion => {
                anyhow::bail!("{name} is asking you something; answer that first")
            }
            _ => {}
        },
        // Working, and everything else that is not a prompt: mid-turn.
        other => {
            if other.is_busy() {
                anyhow::bail!("{name} is mid-turn; wait for it to finish")
            }
        }
    }
    Ok(pty)
}

#[cfg(test)]
mod tests {
    use crate::model::{Session, State, MAIN};

    /// A refused message never leaves the inbox. The reader queues for the lock
    /// behind the delivery, so it looks at the first moment anybody could.
    #[tokio::test]
    async fn a_refused_message_is_never_seen_missing() {
        let dir = crate::testutil::scratch("inbox-refused");
        let app = crate::testutil::app_at(&dir, "");
        let id = uuid::Uuid::new_v4();
        let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
        s.set_state(State::Working);
        s.inbox.push("are you there?".into());
        app.inner.write().await.sessions.insert(id, s);

        let held = app.inner.read().await;
        let (delivered, seen, ()) = tokio::join!(
            app.deliver_inbox(id),
            async { app.inner.read().await.sessions[&id].inbox.len() },
            async { drop(held) },
        );
        assert!(!delivered, "a session mid-turn took a message");
        assert_eq!(
            seen, 1,
            "the inbox read empty while the message was refused"
        );
        assert_eq!(app.inner.read().await.sessions[&id].inbox.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
