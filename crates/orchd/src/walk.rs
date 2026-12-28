//! The review queue being walked through: a few PRs prepared, the rest in line.
//!
//! The counting alone, so [`crate::state`] can hold it. What starts the sessions is
//! [`crate::walk_run`].

use serde::Serialize;

use crate::model::SessionId;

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
    /// Waiting for a place, without those in `starting`.
    pub todo: usize,
    /// The PRs whose rows spin: those starting, and those with a place that wait for
    /// the poll or for the start before them. So the press shows on its rows at once.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number[]"))]
    pub starting: Vec<u64>,
    pub ready: usize,
    pub trouble: Option<String>,
}

impl WalkView {
    /// `most` is how many are open at once, the one you are reading included.
    pub fn of(walk: Option<&Walk>, most: usize) -> WalkView {
        walk.map_or_else(WalkView::default, |w| {
            let next = w.todo.iter().take(w.free(most));
            let starting: Vec<u64> = w.starting.iter().chain(next).copied().collect();
            WalkView {
                running: true,
                todo: w.starting.len() + w.todo.len() - starting.len(),
                starting,
                ready: w.ready.len(),
                trouble: w.trouble.clone(),
            }
        })
    }
}

impl Walk {
    /// Drop what is no longer up for review.
    pub fn keep(&mut self, reviewable: &[u64]) {
        self.todo.retain(|n| reviewable.contains(n));
    }

    /// How many more may start now.
    fn free(&self, most: usize) -> usize {
        most.max(1)
            .saturating_sub(self.starting.len() + self.ready.len())
    }

    /// The next PR to prepare, when there is room for one.
    pub fn take(&mut self, most: usize) -> Option<u64> {
        if self.todo.is_empty() || self.free(most) == 0 {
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
        assert_eq!(
            [w.take(3), w.take(3), w.take(3)],
            [Some(1), Some(2), Some(3)]
        );
        assert_eq!(w.take(3), None, "a start in flight takes a place");

        w.starting.clear();
        w.ready = (1..=3).map(|n| (n, uuid::Uuid::new_v4())).collect();
        assert_eq!(w.take(3), None, "and so does a prepared one");

        assert_eq!(w.take(4), Some(4), "unless more may be open");
        w.todo = vec![5];
        w.starting.clear();
        w.ready.remove(0);
        assert_eq!(w.take(2), None, "and fewer means waiting longer");
        assert_eq!(w.take(3), Some(5));

        assert_eq!(walk(&[1]).take(0), Some(1), "one is always open");
    }

    /// The press shows before the first start: the three that go first are named, and a
    /// start under way takes its own place in that list rather than a second one.
    #[test]
    fn the_view_names_what_starts_next_from_the_press_on() {
        let mut w = walk(&[1, 2, 3, 4, 5]);
        let v = WalkView::of(Some(&w), 3);
        assert_eq!((v.starting, v.todo), (vec![1, 2, 3], 2));

        w.take(3);
        let v = WalkView::of(Some(&w), 3);
        assert_eq!((v.starting, v.todo), (vec![1, 2, 3], 2));

        w.starting.clear();
        w.ready = (1..=3).map(|n| (n, uuid::Uuid::new_v4())).collect();
        w.todo = vec![4, 5];
        let v = WalkView::of(Some(&w), 3);
        assert_eq!(
            (v.starting, v.todo, v.ready),
            (vec![], 2, 3),
            "no place is free"
        );
    }

    /// A PR that merged while it waited is not in the queue any more.
    #[test]
    fn a_pr_that_left_the_queue_is_never_started() {
        let mut w = walk(&[1, 2, 3]);
        w.keep(&[2, 9]);
        assert_eq!(w.take(3), Some(2));
        assert_eq!(w.take(3), None, "and one that joined was not asked for");
        assert!(!w.is_over(), "2 is still starting");
    }
}
