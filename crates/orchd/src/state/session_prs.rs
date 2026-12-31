//! What each session knows of its PRs: credited on a poll, ended, asked about.

use super::*;

/// How many ended PRs to carry. Ten is more than the open list ever shows and far
/// more than have worktrees still on disk.
const ENDED_MAX: usize = 10;

impl Inner {
    /// Record what became of a PR the poll has stopped reporting.
    ///
    /// **Replaces rather than appends on a repeat**, because a PR can end twice:
    /// closed, reopened, merged. The last answer is the true one, and two rows for
    /// one number would be the rail arguing with itself.
    ///
    /// Capped at [`ENDED_MAX`], newest first. The cap is what stops a long-lived
    /// daemon on a busy repo from carrying every PR it ever saw; the rail only
    /// ever draws the handful whose worktrees are still here.
    pub fn remember_ended(&mut self, ended: crate::forge::EndedPr) {
        // The sessions keep it past the ten this list holds, and past a restart.
        for s in self.sessions.values_mut() {
            for p in s.prs.iter_mut().filter(|p| p.number == ended.number) {
                p.outcome = Some(ended.outcome);
                // A PR the session only knew by number, from a record older than
                // the list: the answer names it.
                if p.title.is_empty() {
                    p.title.clone_from(&ended.title);
                }
                if p.url.is_empty() {
                    p.url.clone_from(&ended.url);
                }
            }
        }
        self.prs_ended.retain(|p| p.number != ended.number);
        self.prs_ended.insert(0, ended);
        self.prs_ended.truncate(ENDED_MAX);
    }

    /// Write each session's open PR onto it, matched by branch.
    ///
    /// By the session's own branch rather than its workspace, because the
    /// workspace is what a swap or a reap changes and the branch is what the
    /// conversation was about. A head the checkout cannot vouch for
    /// (`foreign_heads`) is skipped: a fork's PR on a same-named branch is not
    /// this session's. Called after every successful poll; the notify that
    /// follows the poll writes the records.
    ///
    /// Every branch the session held, not only the one it started on, so an agent
    /// that opens a second PR gets it on its record: each is appended to
    /// `Session::prs` once and refreshed while open. `Session::pr` stays the last
    /// one seen, for the archive row.
    pub fn note_session_prs(&mut self) {
        for s in self.sessions.values_mut() {
            // A record from before the list knew only `pr`: that one is the start
            // of it, named once the poll or `session_prs_to_ask` answers for it.
            if s.prs.is_empty() {
                if let Some(n) = s.pr.filter(|n| !s.prs_unlinked.contains(n)) {
                    s.prs.push(crate::model::SessionPr {
                        number: n,
                        title: String::new(),
                        url: String::new(),
                        outcome: None,
                    });
                }
            }
            let heads: Vec<&str> = s
                .branch
                .iter()
                .chain(s.branches.iter())
                .map(String::as_str)
                .collect();
            if heads.is_empty() {
                continue;
            }
            let mut found: Vec<&crate::forge::Pr> = self
                .prs
                .iter()
                .filter(|p| {
                    heads.contains(&p.head_ref.as_str())
                        && !self.foreign_heads.contains_key(&p.number)
                        && !s.prs_unlinked.contains(&p.number)
                })
                .collect();
            // Opened order is number order on one repo.
            found.sort_by_key(|p| p.number);
            for p in &found {
                match s.prs.iter_mut().find(|k| k.number == p.number) {
                    Some(k) => {
                        k.title.clone_from(&p.title);
                        k.url.clone_from(&p.url);
                        // Open in the poll again, so a reopened PR is open again.
                        k.outcome = None;
                    }
                    None => s.prs.push(crate::model::SessionPr {
                        number: p.number,
                        title: p.title.clone(),
                        url: p.url.clone(),
                        outcome: None,
                    }),
                }
            }
            /* A PR added by hand is on no branch the session held, so the match
            above never names it: refreshed by number instead, from the same poll. */
            for k in s.prs.iter_mut() {
                if let Some(p) = self.prs.iter().find(|p| p.number == k.number) {
                    k.title.clone_from(&p.title);
                    k.url.clone_from(&p.url);
                    k.outcome = None;
                }
            }
            // Number order is opened order on one repo, and the poll finds them one
            // at a time rather than oldest first.
            s.prs.sort_by_key(|k| k.number);
            if let Some(p) = found.last() {
                s.pr = Some(p.number);
            }
        }
    }

    /// Add PRs to a session by number, take some off, or clear them all: the
    /// app's PR menu and `orch pr`. The list afterwards, in number order.
    ///
    /// **Taking one off is remembered** (`Session::prs_unlinked`), because the
    /// poll links every PR on a branch the session held and would put it straight
    /// back. Adding takes a number off that list again. An added PR is named from
    /// the poll when it is open; one the poll does not hold is named by
    /// `session_prs_to_ask` on the next poll, the way an older record's is.
    pub fn edit_session_prs(
        &mut self,
        id: crate::model::SessionId,
        add: &[u64],
        remove: &[u64],
        clear: bool,
    ) -> anyhow::Result<Vec<crate::model::SessionPr>> {
        if add.iter().chain(remove).any(|n| *n == 0) {
            anyhow::bail!("a PR number starts at 1");
        }
        let open = &self.prs;
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or_else(|| no_such_session(id))?;
        let gone: Vec<u64> = if clear {
            s.prs.iter().map(|p| p.number).collect()
        } else {
            remove.to_vec()
        };
        for n in gone {
            s.prs.retain(|p| p.number != n);
            if !s.prs_unlinked.contains(&n) {
                s.prs_unlinked.push(n);
            }
            if s.pr == Some(n) {
                s.pr = None;
            }
        }
        for &n in add {
            s.prs_unlinked.retain(|k| *k != n);
            if s.prs.iter().any(|p| p.number == n) {
                continue;
            }
            let polled = open.iter().find(|p| p.number == n);
            s.prs.push(crate::model::SessionPr {
                number: n,
                title: polled.map(|p| p.title.clone()).unwrap_or_default(),
                url: polled.map(|p| p.url.clone()).unwrap_or_default(),
                outcome: None,
            });
        }
        s.prs.sort_by_key(|p| p.number);
        // `pr` is the last one seen, for the archive row: the newest still linked.
        if s.pr.is_none() {
            s.pr = s.prs.last().map(|p| p.number);
        }
        Ok(s.prs.clone())
    }

    /// Live sessions' PRs that are neither in the poll nor known to have ended.
    ///
    /// **The PRs that ended while the daemon was down.** `outcomes_to_ask` only
    /// sees a PR leave the open list between two polls of one run, and the ended
    /// list is memory, so after a restart a merged PR was simply gone from its
    /// session. The caller asks each number once per run (`asked`), so a PR the
    /// forge will not answer for costs one request, not one per poll.
    pub fn session_prs_to_ask(
        &self,
        fresh: &[crate::forge::Pr],
        asked: &mut HashSet<u64>,
    ) -> Vec<u64> {
        let mut out = Vec::new();
        for s in self.sessions.values().filter(|s| s.state.is_live()) {
            for p in s.prs.iter().filter(|p| p.outcome.is_none()) {
                if !fresh.iter().any(|f| f.number == p.number) && asked.insert(p.number) {
                    out.push(p.number);
                }
            }
        }
        out
    }

    /// Branches of live sessions with no PR known on them, to ask the forge about.
    ///
    /// **A PR that opened and ended between two runs left no number to ask
    /// about**, only the branch it was on. Each branch is asked once per run
    /// (`asked`); one with an open PR in the poll needs no question.
    pub fn session_heads_to_ask(
        &self,
        fresh: &[crate::forge::Pr],
        asked: &mut HashSet<String>,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for s in self.sessions.values().filter(|s| s.state.is_live()) {
            for b in s.branch.iter().chain(s.branches.iter()) {
                if fresh.iter().any(|p| &p.head_ref == b) {
                    continue;
                }
                if asked.insert(b.clone()) {
                    out.push(b.clone());
                }
            }
        }
        out
    }

    /// An ended PR found by its branch: onto every session that held the branch,
    /// in number order, and into the ended list like any other.
    pub fn note_ended_on_head(&mut self, ended: crate::forge::EndedPr) {
        for s in self.sessions.values_mut() {
            let held = (s.branch.as_deref() == Some(ended.head_ref.as_str())
                || s.branches.contains(&ended.head_ref))
                && !s.prs_unlinked.contains(&ended.number);
            if held && !s.prs.iter().any(|p| p.number == ended.number) {
                let at = s.prs.partition_point(|p| p.number < ended.number);
                s.prs.insert(
                    at,
                    crate::model::SessionPr {
                        number: ended.number,
                        title: ended.title.clone(),
                        url: ended.url.clone(),
                        outcome: Some(ended.outcome),
                    },
                );
            }
        }
        self.remember_ended(ended);
    }

    /// A PR merged: every live session whose workspace shares a file with the
    /// workspace that held its branch is told to rebase, through its inbox.
    /// Returns those sessions, for the caller to deliver to once the lock is gone.
    ///
    /// **This is where the CI conflict happens**, not when the two trees first
    /// collided: the second PR is now behind a base that already has the other
    /// half. Said once, at the merge, while the files are still listed: the
    /// overlap goes the next time either side reconciles.
    pub fn tell_overlaps_merged(
        &mut self,
        ended: &crate::forge::EndedPr,
        base: &str,
    ) -> Vec<SessionId> {
        let Some(merged) = self
            .workspaces
            .values()
            .find(|w| {
                w.branches.contains(&ended.head_ref)
                    || w.tree.branch.as_deref() == Some(ended.head_ref.as_str())
            })
            .map(|w| w.id.clone())
        else {
            return Vec::new();
        };
        let mut told = Vec::new();
        /* **A branch stacked on it moves onto the base**, which is a restack with
        an exact cut rather than a "rebase now" to work out: queued here and done
        off this lock (`AppState::restack_after_merge`), so it is not in the note
        below either. */
        let uppers: Vec<crate::model::MergedUnder> = self
            .stacks
            .iter()
            .filter_map(|((a, b), st)| {
                let (lower, upper) = if st.lower_is_a { (a, b) } else { (b, a) };
                (lower == &merged).then(|| crate::model::MergedUnder {
                    upper: upper.clone(),
                    number: ended.number,
                    stack: st.clone(),
                })
            })
            .collect();
        let queued: std::collections::HashSet<String> =
            uppers.iter().map(|m| m.upper.clone()).collect();
        self.merged_under.extend(uppers);
        let others: Vec<String> = self
            .overlaps
            .iter()
            // A file that merges cleanly is not a reason to stop and rebase.
            .filter(|p| p.involves(&merged) && self.real_conflict(p))
            .map(|p| p.other(&merged).to_string())
            .filter(|ws| !queued.contains(ws))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        for ws in others {
            let files: Vec<String> = self
                .overlaps
                .iter()
                .filter(|p| p.involves(&merged) && p.other(&merged) == ws && self.real_conflict(p))
                .map(|p| format!("- {}", p.found.path))
                .collect();
            for s in self
                .sessions
                .values_mut()
                .filter(|s| s.workspace == ws && s.state.is_live())
            {
                s.inbox.push(
                    format!(
                    "orchd: PR #{} ({}) just merged, and it changed files you changed too:\n{}\n\
                     Rebase onto {base} now, before you build further on the old base, and \
                     settle the conflicts in your own tree.",
                    ended.number,
                    ended.title,
                    files.join("\n")
                )
                    .into(),
                );
                told.push(s.id);
            }
        }
        told
    }

    /// Tell the session handling a PR's review that new feedback came in, from the
    /// poll's fresh list against the one it replaces. Answers who was told, for
    /// [`AppState::deliver_inbox`] once the lock is dropped.
    ///
    /// **New means more waiting on you than the last poll saw**: a new thread, or a
    /// reviewer answering one you replied to, both raise `awaiting_you`; a review
    /// with only a body shows as `changes_requested` turning on. A pass fetches the
    /// threads once at its start, so without this a comment that lands while you
    /// answer its questions is missed, and its draft goes out without it.
    ///
    /// Only the poll's PRs, which are your own (`author:@me`), so a pass over
    /// somebody else's PR hears nothing. A PR new to the list has nothing to
    /// compare against and tells nobody: no pass was handling what nobody saw.
    pub fn tell_handlers_new_reviews(&mut self, fresh: &[crate::forge::Pr]) -> Vec<SessionId> {
        let mut told = Vec::new();
        for now in fresh {
            let Some(before) = self.pr(now.number) else {
                continue;
            };
            let more = now.awaiting_you > before.awaiting_you;
            let objected = now.changes_requested && !before.changes_requested;
            if !more && !objected {
                continue;
            }
            let on = self.session_on(&now.head_ref, now.number);
            let Some(id) = self.handler_of(now.number, on) else {
                continue;
            };
            let what = if more {
                let n = now.awaiting_you - before.awaiting_you;
                format!(
                    "{n} more thread{} waiting on you",
                    if n == 1 { "" } else { "s" }
                )
            } else {
                "a review requesting changes".to_string()
            };
            if let Some(s) = self.sessions.get_mut(&id) {
                s.inbox.push(
                    format!(
                    "{DAEMON_NOTE}new review feedback on PR #{} ({}): {what}. Fetch the threads \
                     again and fold the new ones into this pass; a draft you already showed is \
                     shown again with them before you ask for the go.",
                    now.number, now.title
                )
                    .into(),
                );
                told.push(id);
            }
        }
        told
    }

    /// Forget an ended PR, for the one case that un-ends: a reopened number
    /// coming back in the poll. Without this the row would keep saying `closed`
    /// about a PR that is open again, and the open list and the ended list would
    /// both claim it.
    pub fn forget_ended(&mut self, number: u64) {
        self.prs_ended.retain(|p| p.number != number);
        self.pending_outcome.retain(|(n, _)| *n != number);
    }

    /// Which vanished PRs are still worth asking about, and queue the new ones.
    ///
    /// Called with the poll's fresh list. A PR that left it joins the queue; one
    /// that came back leaves it, open and ended both. What is returned is every
    /// queued number whose head branch a workspace still holds — the bound on this
    /// whole mechanism, since a PR with no worktree left has no row to tell.
    pub fn outcomes_to_ask(&mut self, fresh: &[crate::forge::Pr]) -> Vec<u64> {
        for p in fresh {
            self.forget_ended(p.number);
        }
        let gone: Vec<(u64, String)> = self
            .prs
            .iter()
            .filter(|p| !fresh.iter().any(|f| f.number == p.number))
            .map(|p| (p.number, p.head_ref.clone()))
            .collect();
        for entry in gone {
            if !self.pending_outcome.iter().any(|(n, _)| *n == entry.0) {
                self.pending_outcome.push(entry);
            }
        }
        // The worktree is what makes this worth a request. Dropped here rather than
        // when the worktree goes, because this is the one place that walks the list.
        let held = |branch: &String| {
            self.workspaces
                .values()
                .any(|w| w.branches.contains(branch))
        };
        self.pending_outcome.retain(|(_, head)| held(head));
        self.pending_outcome.iter().map(|(n, _)| *n).collect()
    }
}
