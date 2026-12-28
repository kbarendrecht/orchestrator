//! The review queue being walked through: a few PRs prepared, the rest in line.
//!
//! The counting alone, so [`crate::state`] can hold it. What starts the sessions is
//! [`crate::walk_run`].

use serde::Serialize;

use crate::model::SessionId;

/// How many walkthroughs are open at once, the one you are reading included.
pub const AHEAD: usize = 3;

#[derive(Debug, Default)]
pub struct Walk {
    pub todo: Vec<u64>,
    pub starting: Vec<u64>,
    pub ready: Vec<(u64, SessionId)>,
    /// Why the last start failed, for the button's tooltip.
    pub trouble: Option<String>,
}

/// The walk as the button draws it.
#[derive(Debug, Clone, Default, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts")
)]
pub struct WalkView {
    pub running: bool,
    pub todo: usize,
    pub starting: usize,
    pub ready: usize,
    pub trouble: Option<String>,
}

impl WalkView {
    pub fn of(walk: Option<&Walk>) -> WalkView {
        walk.map_or_else(WalkView::default, |w| WalkView {
            running: true,
            todo: w.todo.len(),
            starting: w.starting.len(),
            ready: w.ready.len(),
            trouble: w.trouble.clone(),
        })
    }
}

impl Walk {
    /// Drop what is no longer up for review.
    pub fn keep(&mut self, reviewable: &[u64]) {
        self.todo.retain(|n| reviewable.contains(n));
    }

    /// The next PR to prepare, when there is room for one.
    pub fn take(&mut self) -> Option<u64> {
        if self.todo.is_empty() || self.starting.len() + self.ready.len() >= AHEAD {
            return None;
        }
        let pr = self.todo.remove(0);
        self.starting.push(pr);
        Some(pr)
    }

    pub fn is_over(&self) -> bool {
        self.todo.is_empty() && self.starting.is_empty() && self.ready.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(todo: &[u64]) -> Walk {
        Walk {
            todo: todo.to_vec(),
            ..Walk::default()
        }
    }

    /// Three are prepared, and the fourth waits for a finish.
    #[test]
    fn the_next_one_waits_for_a_free_place() {
        let mut w = walk(&[1, 2, 3, 4]);
        assert_eq!([w.take(), w.take(), w.take()], [Some(1), Some(2), Some(3)]);
        assert_eq!(w.take(), None, "a start in flight takes a place");

        w.starting.clear();
        w.ready = (1..=3).map(|n| (n, uuid::Uuid::new_v4())).collect();
        assert_eq!(w.take(), None, "and so does a prepared one");

        w.ready.remove(0);
        assert_eq!(w.take(), Some(4));
    }

    /// A PR that merged while it waited is not in the queue any more.
    #[test]
    fn a_pr_that_left_the_queue_is_never_started() {
        let mut w = walk(&[1, 2, 3]);
        w.keep(&[2, 9]);
        assert_eq!(w.take(), Some(2));
        assert_eq!(w.take(), None, "and one that joined was not asked for");
        assert!(!w.is_over(), "2 is still starting");
    }
}
