//! Typing into an agent's prompt box beside somebody who may have left a draft in it.

use crate::osc::Status;
use crate::screen::{Prompt, Screen};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// How long [`crate::pty::PtyHandle::type_and_send`] holds the return back from its text, so
/// Claude Code reads a send and not a paste.
pub const TYPE_GAP: std::time::Duration = std::time::Duration::from_millis(500);

/// The screen of an agent, and of nothing else: it is begun at the program's first status
/// report, which a shell never sends, from what the pty has said until then.
#[derive(Clone, Default)]
pub(crate) struct Watched(Arc<Mutex<Watching>>);

#[derive(Default)]
enum Watching {
    #[default]
    NotAnAgent,
    Agent(Box<Screen>),
    /// The parser panicked on this output. A draft nobody can read costs less than the pane.
    Broken,
}

impl Watched {
    pub(crate) fn begin(&self, (rows, cols): (u16, u16), so_far: &[u8]) {
        if let Ok(mut w) = self.0.lock() {
            if matches!(*w, Watching::NotAnAgent) {
                *w = Watching::Agent(Box::new(Screen::new(rows, cols)));
                w.with(|s| s.feed(so_far));
            }
        }
    }

    pub(crate) fn feed(&self, bytes: &[u8]) {
        if let Ok(mut w) = self.0.lock() {
            w.with(|s| s.feed(bytes));
        }
    }

    pub(crate) fn resize(&self, rows: u16, cols: u16) {
        if let Ok(mut w) = self.0.lock() {
            w.with(|s| s.resize(rows, cols));
        }
    }

    fn prompt(&self) -> Option<Prompt> {
        self.0.lock().ok()?.with(|s| s.prompt()).flatten()
    }
}

impl Watching {
    /// **A panic in here would end the reader thread, and with it the pane**, over bytes
    /// some program chose.
    fn with<T>(&mut self, f: impl FnOnce(&mut Screen) -> T) -> Option<T> {
        let Watching::Agent(screen) = self else {
            return None;
        };
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(screen)));
        if done.is_err() {
            tracing::warn!("an agent's screen could not be read; its drafts are not shown");
            *self = Watching::Broken;
        }
        done.ok()
    }
}

/// `Ctrl+S`: Claude Code puts the draft away, and brings it back by itself once a line was
/// sent. Codex 0.166.0 and Antigravity 1.6.7 do nothing with it.
const STASH: &[u8] = b"\x13";
/// `Ctrl+E` and `Ctrl+U`: all of the row, for all three. On an empty row it joins the one
/// above.
const CLEAR_ROW: &[u8] = b"\x05\x15";
const DOWN: &[u8] = b"\x1b[B";
/// `Ctrl+J`, a line break that sends nothing.
const BREAK: &[u8] = b"\n";
/// How long an agent gets to redraw its box. It took under 0.1s, and one that ignores the
/// key costs the whole of it.
const REDRAWN: std::time::Duration = std::time::Duration::from_millis(400);

type Put<'a> = dyn FnMut(&[u8]) -> std::io::Result<()> + 'a;

/// What the writer thread knows of the box it types into.
pub(crate) struct Typist {
    pub(crate) screen: Watched,
    pub(crate) status: watch::Receiver<Option<Status>>,
}

impl Typist {
    pub(crate) fn draft(&self) -> Option<Prompt> {
        let menu = matches!(*self.status.borrow(), None | Some(Status::Blocked { .. }));
        self.screen.prompt().filter(|_| !menu)
    }

    /// Wait for the box to show `what`.
    fn shows(&self, within: std::time::Duration, what: impl Fn(&Prompt) -> bool) -> bool {
        let until = std::time::Instant::now() + within;
        loop {
            if self.draft().is_some_and(|p| what(&p)) {
                return true;
            }
            if std::time::Instant::now() >= until {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn emptied(&self) -> bool {
        self.shows(REDRAWN, |p| p.text.is_empty())
    }

    /// Type a line and send it, with the draft that was in the box back in it afterwards.
    ///
    /// **A line typed beside a draft is sent as one with it**, so half a sentence somebody
    /// left at the desk went to the agent. What cannot be set aside, a long paste in
    /// Antigravity, still does.
    pub(crate) fn line(&self, put: &mut Put, text: &[u8]) -> std::io::Result<()> {
        let mut back = None;
        if self.draft().is_some_and(|p| !p.text.is_empty()) {
            put(STASH)?;
            if !self.emptied() {
                back = self.take(put)?;
            }
        }
        put(text)?;
        std::thread::sleep(TYPE_GAP);
        put(b"\r")?;
        if let Some(back) = back {
            // Not into the line itself, should the agent be slow to take it.
            if self.shows(REDRAWN * 5, |p| p.text.is_empty()) {
                draft(put, &back)?;
            } else {
                tracing::warn!("the prompt box did not empty; a draft was not put back");
            }
        }
        Ok(())
    }

    pub(crate) fn take(&self, put: &mut Put) -> std::io::Result<Option<String>> {
        let Some(was) = self.draft().filter(|p| p.whole && !p.text.is_empty()) else {
            return Ok(None);
        };
        for _ in 0..was.below {
            put(DOWN)?;
        }
        // Two for each row: its text, and then the row itself.
        for _ in 0..was.text.len().min(200) * 2 {
            let before = self.draft();
            put(CLEAR_ROW)?;
            self.shows(REDRAWN, |p| Some(p) != before.as_ref());
            if self.draft().is_some_and(|p| p.text.is_empty()) {
                return Ok(Some(was.text));
            }
            if self.draft() == before {
                break;
            }
        }
        tracing::warn!("a draft could not be cleared from the prompt box");
        Ok(None)
    }
}

/// Type a draft, a line at a time: a break inside one write is a paste.
pub(crate) fn draft(put: &mut Put, text: &str) -> std::io::Result<()> {
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            put(BREAK)?;
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        put(line.as_bytes())?;
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    Ok(())
}
