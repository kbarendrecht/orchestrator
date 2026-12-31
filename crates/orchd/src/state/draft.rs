//! The half-typed line, shared between devices and moved to and from the agent's own box.

use super::{no_such_session, AppState};
use crate::model::{Refusal, SessionId};
use crate::pty::PtyHandle;
use crate::screen::Prompt;
use crate::sender::Draft;
use anyhow::Result;
use std::sync::Arc;

impl AppState {
    /// The shared draft, and what is in the agent's own box at the desk.
    pub async fn drafts(&self, id: SessionId) -> Result<(Draft, Option<Prompt>)> {
        let inner = self.inner.read().await;
        let s = inner.sessions.get(&id).ok_or_else(|| no_such_session(id))?;
        let desk = s.pty.as_ref().filter(|_| s.state.is_live());
        Ok((s.draft.clone(), desk.and_then(|p| p.draft())))
    }

    /// Write the shared draft. `false` with the newest one when `rev` is an older one.
    pub async fn write_draft(
        &self,
        id: SessionId,
        rev: u32,
        text: String,
        from: Option<String>,
    ) -> Result<(bool, Draft)> {
        let mut inner = self.inner.write().await;
        let s = inner.sessions.get_mut(&id);
        let s = s.ok_or_else(|| no_such_session(id))?;
        let written = s.draft.change(rev, text, from);
        Ok((written, s.draft.clone()))
    }

    /// Go on elsewhere with what was typed at the desk: it leaves the agent's box and becomes
    /// the shared draft, over the one that was there.
    pub async fn take_draft(&self, id: SessionId, rev: u32) -> Result<Draft> {
        let (pty, _) = self.draft_pty(id, rev).await?;
        let text = pty.take_draft().await.ok_or_else(|| {
            Refusal::Busy(
                "there is no draft at the desk that can be read whole; send it from there".into(),
            )
        })?;
        let mut inner = self.inner.write().await;
        let s = inner.sessions.get_mut(&id);
        let s = s.ok_or_else(|| no_such_session(id))?;
        // It is out of the box by now, so one that was written meanwhile is joined and
        // neither is lost.
        let text = if s.draft.rev == rev || s.draft.text.is_empty() {
            text
        } else {
            format!("{}\n\n{text}", s.draft.text)
        };
        s.draft.change(s.draft.rev, text, None);
        Ok(s.draft.clone())
    }

    /// Go on at the desk with the shared draft: it is typed into the agent's box, not sent.
    pub async fn put_draft(&self, id: SessionId, rev: u32) -> Result<Draft> {
        let (pty, draft) = self.draft_pty(id, rev).await?;
        if draft.text.is_empty() {
            return Err(Refusal::Missing("there is no draft to put at the desk".into()).into());
        }
        if !pty.put_draft(draft.text).await {
            let why = "the agent's prompt box is not empty, or is not on its screen";
            return Err(Refusal::Busy(why.into()).into());
        }
        let (_, draft) = self.write_draft(id, rev, String::new(), None).await?;
        Ok(draft)
    }

    async fn draft_pty(&self, id: SessionId, rev: u32) -> Result<(Arc<PtyHandle>, Draft)> {
        let inner = self.inner.read().await;
        let s = inner.sessions.get(&id).ok_or_else(|| no_such_session(id))?;
        if s.draft.rev != rev {
            let why = "the draft was changed on another device; read it again";
            return Err(Refusal::Busy(why.into()).into());
        }
        let pty = s.pty.clone().filter(|_| s.state.is_live());
        let pty = pty.ok_or_else(|| Refusal::Busy("this session is not running".into()))?;
        Ok((pty, s.draft.clone()))
    }
}
