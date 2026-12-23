//! What you have staged for a session's agent, and what one Send hands it.
//!
//! The channel Refine and Preview share (`docs/refine-preview.md`). The page stages
//! items — an answer, a comment — and **nothing reaches the agent until Send**:
//! staging is free to change its mind, and an agent woken per keystroke would
//! spend a turn on every one. Send turns everything staged into sent, and the
//! agent's `orch wait` takes the sent items and empties them out.
//!
//! **A file per session, not a field on the record.** A resume rebuilds the
//! session record from `spawn::Carried` and drops whatever is not named there,
//! and the record is written on a coalescing timer that can lose the last second.
//! What you staged is work you typed, so it lives in its own file under the
//! config dir, written on every change, and keyed by the session id a resume keeps.
//! The in-memory copy is `Inner::queues`, changed only through `Inner::with_queue`.
//!
//! Gated by `refine_preview` in the config; with it off the routes refuse and
//! nothing here is ever created.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::model::SessionId;

/// The longest text one item may carry.
///
/// The items arrive as the output of one tool call, so the bound is on what an
/// agent is handed at once rather than on what fits in a pty write. An answer or
/// a comment is a few sentences; a megabyte pasted into a note is a mistake, and
/// it would be read back into the context on every turn after.
pub const MAX_TEXT: usize = 8 * 1024;

/// The most items a queue holds at once, staged and sent together. A refine round
/// is a handful of questions; this is a bound on a runaway, not a design limit.
pub const MAX_ITEMS: usize = 200;

/// Where an item has got to. There is no "delivered": an item the agent has
/// taken is removed, because the agent's own context is its record from then on.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "QueueItemState")
)]
pub enum ItemState {
    /// On the page, waiting for Send. The page may still remove it.
    Staged,
    /// Sent, and waiting for the agent's next `orch wait`.
    Sent,
}

/// One thing you want the agent to read.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "QueueItem")
)]
pub struct Item {
    pub id: Uuid,
    /// Which part of the page made it: `refine`, `preview`, `start`. Free text the
    /// daemon only checks for shape, so a new source is a page change and no more.
    pub source: String,
    /// What it is about, in the source's own terms: a question id, an element.
    #[serde(default, rename = "ref")]
    pub reference: String,
    pub text: String,
    pub state: ItemState,
    /// When it was staged, in milliseconds since the epoch.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub at_ms: u64,
}

/// A session's queue, oldest item first.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Queue {
    #[serde(default)]
    pub items: Vec<Item>,
}

/// What the snapshot says about a queue: counts, never the items, because the
/// snapshot is built per hook and the items are only wanted on the page that
/// shows them.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "QueueCounts")
)]
pub struct Counts {
    pub staged: usize,
    pub sent: usize,
    /// Whether the agent is inside `orch wait` right now. The rail needs this to
    /// tell "waiting for you" from "finished its turn", which a `Stop` alone
    /// cannot: Claude Code ends the turn while the wait runs in the background.
    pub waiting: bool,
}

/// Why an item was refused. The words go back to the page as they are.
pub fn check(source: &str, text: &str) -> Result<(), String> {
    if source.is_empty()
        || source.len() > 32
        || !source
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!(
            "an item source is a short lowercase word, like `refine`, not {source:?}"
        ));
    }
    if text.trim().is_empty() {
        return Err("an item with no words".into());
    }
    if text.len() > MAX_TEXT {
        return Err(format!(
            "an item of {} bytes: one item carries at most {MAX_TEXT}",
            text.len()
        ));
    }
    Ok(())
}

impl Queue {
    /// Stage an item, or send it at once when `now` is set.
    ///
    /// `now` is for what must not wait for Send: starting a skill while the agent
    /// sits in `orch wait`, where typing into its terminal is refused because it is
    /// mid-turn.
    pub fn add(
        &mut self,
        source: &str,
        reference: &str,
        text: &str,
        now: bool,
        at_ms: u64,
    ) -> Result<Item, String> {
        check(source, text)?;
        if self.items.len() >= MAX_ITEMS {
            return Err(format!(
                "the queue already holds {MAX_ITEMS} items; send or remove some first"
            ));
        }
        let item = Item {
            id: Uuid::new_v4(),
            source: source.to_string(),
            reference: reference.to_string(),
            text: text.to_string(),
            state: if now {
                ItemState::Sent
            } else {
                ItemState::Staged
            },
            at_ms,
        };
        self.items.push(item.clone());
        Ok(item)
    }

    /// Take back a staged item. A sent one is refused: it is the agent's now, and
    /// pulling it from under a wait that may already be reading it would make what
    /// the agent saw and what the page shows disagree.
    pub fn remove(&mut self, id: Uuid) -> Result<(), String> {
        match self.items.iter().position(|i| i.id == id) {
            None => Err(format!("no item {id} in this queue")),
            Some(at) if self.items[at].state == ItemState::Sent => {
                Err(format!("item {id} is already sent"))
            }
            Some(at) => {
                self.items.remove(at);
                Ok(())
            }
        }
    }

    /// Send everything staged. Returns how many items that was.
    pub fn send(&mut self) -> usize {
        let mut n = 0;
        for i in self
            .items
            .iter_mut()
            .filter(|i| i.state == ItemState::Staged)
        {
            i.state = ItemState::Sent;
            n += 1;
        }
        n
    }

    /// Hand the sent items to the agent and forget them. Staged items stay.
    pub fn take_sent(&mut self) -> Vec<Item> {
        let (sent, staged): (Vec<Item>, Vec<Item>) = std::mem::take(&mut self.items)
            .into_iter()
            .partition(|i| i.state == ItemState::Sent);
        self.items = staged;
        sent
    }

    /// The newest item the agent has been sent and has not taken.
    pub fn last_sent(&self) -> Option<Uuid> {
        self.items
            .iter()
            .rev()
            .find(|i| i.state == ItemState::Sent)
            .map(|i| i.id)
    }

    pub fn counts(&self, waiting: bool) -> Counts {
        let sent = self
            .items
            .iter()
            .filter(|i| i.state == ItemState::Sent)
            .count();
        Counts {
            staged: self.items.len() - sent,
            sent,
            waiting,
        }
    }
}

/// The directory every queue file lives in.
fn dir() -> Result<PathBuf> {
    Ok(crate::config::Config::config_dir()?.join("queue"))
}

fn path_in(dir: &Path, id: SessionId) -> PathBuf {
    dir.join(format!("{id}.json"))
}

/// Write one session's queue, or remove its file once the queue is empty.
///
/// Synchronous, and called under the global write lock, on the same terms as the
/// `with_*` store writes: the file is a few hundred bytes, and writing it where it
/// changed is what keeps two quick changes in order.
pub fn save(id: SessionId, queue: &Queue) -> Result<()> {
    let path = path_in(&dir()?, id);
    if queue.items.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("removing {}", path.display()))
            }
            _ => Ok(()),
        };
    }
    let bytes = serde_json::to_vec_pretty(queue)?;
    orchd_base::atomic::write(&path, &bytes)
}

/// Read the queues of the sessions that exist. A file that will not parse is set
/// aside rather than read as empty, so a fix can still recover what was typed.
///
/// **Reads only.** The sweep of gone sessions' files is [`prune`], called once at
/// the daemon's boot: `restore_sessions` also runs in tests, where every app shares
/// one config dir, and a sweep there deleted the queues of the tests beside it.
pub fn load_all(known: &HashSet<SessionId>) -> HashMap<SessionId, Queue> {
    match dir() {
        Ok(d) => load_from(&d, known),
        Err(e) => {
            tracing::warn!("no config dir for the queues: {e:#}");
            HashMap::new()
        }
    }
}

/// Delete the queue files of sessions that are gone.
///
/// A queue outlives nothing but its session, and a session's removal does not
/// reach in here — there are several ways a session goes — so a file whose session
/// is gone is cleared at the next start instead. Only `<uuid>.json` names are
/// touched; anything else in the directory is not this writer's.
pub fn prune(known: &HashSet<SessionId>) {
    if let Ok(d) = dir() {
        prune_in(&d, known, "queue");
    }
}

/// The sweep both stores share: remove each `<session id>.json` in `dir` whose
/// session is not in `known`, and nothing else.
pub(crate) fn prune_in(dir: &Path, known: &HashSet<SessionId>, what: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let gone = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<SessionId>().ok())
            .filter(|_| path.extension().is_some_and(|e| e == "json"))
            .is_some_and(|id| !known.contains(&id));
        if gone {
            if let Err(e) = std::fs::remove_file(&path) {
                tracing::warn!(
                    "could not remove the {what} of a gone session ({}): {e}",
                    path.display()
                );
            }
        }
    }
}

fn load_from(dir: &Path, known: &HashSet<SessionId>) -> HashMap<SessionId, Queue> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<SessionId>().ok())
            .filter(|_| path.extension().is_some_and(|e| e == "json"))
        else {
            continue;
        };
        if !known.contains(&id) {
            continue;
        }
        match std::fs::read(&path)
            .map_err(anyhow::Error::from)
            .and_then(|b| serde_json::from_slice::<Queue>(&b).map_err(anyhow::Error::from))
        {
            Ok(mut q) if !q.items.is_empty() => {
                // The names these sources had before, for an answer staged by an
                // older build.
                for item in &mut q.items {
                    match item.source.as_str() {
                        "grill" => item.source = "refine".into(),
                        "grill-note" => item.source = "refine-note".into(),
                        _ => {}
                    }
                }
                out.insert(id, q);
            }
            Ok(_) => {}
            Err(e) => orchd_base::atomic::set_aside(&path, &e),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q() -> Queue {
        Queue::default()
    }

    #[test]
    fn nothing_staged_is_sent_until_send() {
        let mut queue = q();
        queue
            .add("refine", "q1", "In the daemon", false, 1)
            .unwrap();
        queue
            .add("preview", "#save", "say what it saves", false, 2)
            .unwrap();
        assert!(
            queue.take_sent().is_empty(),
            "a wait before Send took staged items"
        );
        assert_eq!(queue.counts(false).staged, 2);

        assert_eq!(queue.send(), 2);
        let got = queue.take_sent();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].reference, "q1", "the agent gets them oldest first");
        assert!(queue.items.is_empty(), "taken items stay behind");
    }

    #[test]
    fn a_start_is_sent_without_send_and_leaves_staged_items_alone() {
        let mut queue = q();
        queue.add("refine", "q1", "staged", false, 1).unwrap();
        queue
            .add(
                "start",
                "preview",
                "/orchd:preview the settings page",
                true,
                2,
            )
            .unwrap();
        let got = queue.take_sent();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].source, "start");
        assert_eq!(
            queue.counts(false).staged,
            1,
            "the staged answer was swept along"
        );
    }

    #[test]
    fn a_sent_item_cannot_be_taken_back() {
        let mut queue = q();
        let a = queue.add("refine", "q1", "yes", false, 1).unwrap();
        let b = queue.add("refine", "q2", "no", false, 2).unwrap();
        queue.remove(b.id).unwrap();
        queue.send();
        assert!(
            queue.remove(a.id).is_err(),
            "a sent item was pulled from the agent"
        );
        assert!(queue.remove(Uuid::new_v4()).is_err());
    }

    #[test]
    fn an_item_has_to_have_a_shape() {
        let mut queue = q();
        for (source, text) in [("", "x"), ("Refine", "x"), ("a b", "x"), ("refine", "  ")] {
            assert!(
                queue.add(source, "", text, false, 0).is_err(),
                "{source:?} / {text:?} was let in"
            );
        }
        let long = "x".repeat(MAX_TEXT + 1);
        assert!(queue.add("refine", "", &long, false, 0).is_err());
        for n in 0..MAX_ITEMS {
            queue.add("refine", "", &n.to_string(), false, 0).unwrap();
        }
        assert!(queue.add("refine", "", "one more", false, 0).is_err());
    }

    #[test]
    fn an_answer_staged_under_the_old_name_is_still_an_answer() {
        let dir = std::env::temp_dir().join(format!("orchd-queue-old-{}", Uuid::new_v4()));
        let id = Uuid::new_v4();
        let mut queue = q();
        queue.add("grill", "q1", "yes", false, 1).unwrap();
        queue.add("grill-note", "q2", "why?", false, 1).unwrap();
        orchd_base::atomic::write(&path_in(&dir, id), &serde_json::to_vec(&queue).unwrap())
            .unwrap();
        let loaded = load_from(&dir, &HashSet::from([id]));
        let sources: Vec<_> = loaded[&id]
            .items
            .iter()
            .map(|i| i.source.as_str())
            .collect();
        assert_eq!(sources, ["refine", "refine-note"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_queue_file_survives_and_a_gone_session_loses_its_own() {
        let dir = std::env::temp_dir().join(format!("orchd-queue-{}", Uuid::new_v4()));
        let (kept, gone) = (Uuid::new_v4(), Uuid::new_v4());
        let mut queue = q();
        queue
            .add("refine", "q1", "In the daemon", false, 7)
            .unwrap();
        for id in [kept, gone] {
            orchd_base::atomic::write(&path_in(&dir, id), &serde_json::to_vec(&queue).unwrap())
                .unwrap();
        }
        // Not a queue: the sweep must leave anything it did not write alone.
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();

        let loaded = load_from(&dir, &HashSet::from([kept]));
        assert_eq!(loaded.get(&kept), Some(&queue));
        assert!(!loaded.contains_key(&gone));
        assert!(
            path_in(&dir, gone).exists(),
            "a load deleted a file: only the boot sweep may"
        );
        prune_in(&dir, &HashSet::from([kept]), "queue");
        assert!(
            !path_in(&dir, gone).exists(),
            "a gone session's queue was kept"
        );
        assert!(
            path_in(&dir, kept).exists(),
            "the sweep took a live session's queue"
        );
        assert!(
            dir.join("notes.txt").exists(),
            "a file the sweep does not own went"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_queue_file_that_will_not_parse_is_set_aside_not_emptied() {
        let dir = std::env::temp_dir().join(format!("orchd-queue-{}", Uuid::new_v4()));
        let id = Uuid::new_v4();
        orchd_base::atomic::write(&path_in(&dir, id), b"{ not json").unwrap();
        let loaded = load_from(&dir, &HashSet::from([id]));
        assert!(loaded.is_empty());
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            left.iter()
                .any(|n| n.starts_with(&id.to_string()) && n != &format!("{id}.json")),
            "the unreadable file was not kept anywhere: {left:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
