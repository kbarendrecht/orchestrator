//! Stacks: which branch sits on which, how far each has moved, and the overlaps
//! that decide it.

use super::*;

/// How far a branch is toward merging, for deciding which side of a conflict
/// goes first ([`Inner::progress`]).
///
/// **The PR that is further along goes first**, because it is the one closer to
/// landing, and the other side adapting after it is the least work in total:
/// one rebase, once, against a branch that has stopped moving. Measured in what
/// the poll already knows: no PR, a draft, an open one, one with CI green and no
/// open threads, and one GitHub says can merge now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub score: u8,
    pub pr: Option<u64>,
    /// The words for it, as the notes say them: "#41 can merge now".
    pub says: String,
}

impl Progress {
    pub fn of(pr: Option<&crate::forge::Pr>) -> Self {
        let Some(p) = pr else {
            return Progress {
                score: 0,
                pr: None,
                says: "has no PR yet".into(),
            };
        };
        let n = p.number;
        let (score, says) = if p.is_draft {
            (1, format!("#{n} is a draft"))
        } else if p.merge_state == "CLEAN" {
            (5, format!("#{n} can merge now"))
        } else if p.checks == crate::forge::Checks::Passing
            && !p.changes_requested
            && p.unresolved == 0
        {
            (
                4,
                format!("#{n} is open, with CI green and no open threads"),
            )
        } else if p.checks == crate::forge::Checks::Passing {
            (3, format!("#{n} is open, with CI green"))
        } else {
            (2, format!("#{n} is open"))
        };
        Progress {
            score,
            pr: Some(n),
            says,
        }
    }

    /// Whether `a` goes before `b`, or `None` when nothing tells them apart.
    /// Two PRs at the same stage: the older one, which has waited longest.
    pub fn ahead(a: &Progress, b: &Progress) -> Option<bool> {
        if a.score != b.score {
            return Some(a.score > b.score);
        }
        match (a.pr, b.pr) {
            (Some(x), Some(y)) if x != y => Some(x < y),
            _ => None,
        }
    }
}

/// Two branch names in order, the key a stack's direction is kept under.
pub(super) fn sorted_pair(x: &str, y: &str) -> (String, String) {
    if x < y {
        (x.to_string(), y.to_string())
    } else {
        (y.to_string(), x.to_string())
    }
}

/// What a tree measured when it was merged with upstream: behind, ahead, the
/// added and deleted line totals, and how many files changed. The merge is asked
/// again only when one of them moves, because a reconcile runs every few seconds.
pub type UpstreamStamp = [u32; 5];

fn upstream_stamp(t: &crate::model::Tree) -> UpstreamStamp {
    let sum = |f: fn(&crate::model::DiffFile) -> u32| t.changed.iter().map(f).sum::<u32>();
    [
        t.divergence.0,
        t.divergence.1,
        sum(|f| f.added),
        sum(|f| f.deleted),
        t.changed_total,
    ]
}

impl Inner {
    /// How far `workspace`'s branch is toward merging, from its PR in the poll.
    pub fn progress(&self, workspace: &str) -> Progress {
        let branch = self
            .workspaces
            .get(workspace)
            .and_then(|w| w.tree.branch.as_deref());
        let pr = branch.and_then(|b| {
            self.prs
                .iter()
                .find(|p| p.head_ref == b && !self.foreign_heads.contains_key(&p.number))
        });
        Progress::of(pr)
    }

    /// The open PRs built on another open one, the upper first.
    pub fn stacked_prs(&self) -> Vec<(u64, u64)> {
        let pr = |ws: &str| self.progress(ws).pr;
        self.stacks
            .iter()
            .filter_map(|((a, b), st)| {
                let (lower, upper) = if st.lower_is_a { (a, b) } else { (b, a) };
                Some((pr(upper)?, pr(lower)?))
            })
            .collect()
    }

    /// Every branch built on `workspace`, through each stack it is the lower
    /// half of and theirs in turn, nearest first: a branch always comes after
    /// the one it is built on.
    ///
    /// **Members only, by the rule lowers already follow** ([`Self::counts_as_lower`]:
    /// somebody works in it, or its branch has an open PR). An idle tree that only
    /// carries a branch's commits is no stack, and "Rebase the stack" rebased and
    /// force-pushed such trees, or refused the whole button over a dirty one.
    pub fn uppers_of(&self, workspace: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut level = vec![workspace.to_string()];
        while !level.is_empty() {
            let mut next = Vec::new();
            for ((a, b), st) in &self.stacks {
                let (lower, upper) = if st.lower_is_a { (a, b) } else { (b, a) };
                if level.contains(lower)
                    && upper != workspace
                    && !found.contains(upper)
                    && self.counts_as_lower(upper)
                {
                    found.push(upper.clone());
                    next.push(upper.clone());
                }
            }
            next.sort();
            level = next;
        }
        found
    }

    /// The branch at the bottom of the stack `workspace` is in: itself when it
    /// is built on nothing.
    pub fn stack_bottom(&self, workspace: &str) -> String {
        let mut at = workspace.to_string();
        let mut seen = HashSet::new();
        while let Some((lower, _)) = self.stacked_on(&at) {
            if !seen.insert(at.clone()) {
                break;
            }
            at = lower;
        }
        at
    }

    /// Where `workspace` sits in its stack: 1 for a base with a branch on it that
    /// `live` accepts, one more per branch under it, at most 3, 0 for none.
    pub fn stack_level(&self, workspace: &str, live: impl Fn(&str) -> bool) -> u8 {
        let mut depth = 1u8;
        let mut at = workspace.to_string();
        let mut seen = HashSet::new();
        while let Some((lower, _)) = self.stacked_on(&at) {
            if !seen.insert(at.clone()) || depth >= 3 {
                break;
            }
            depth += 1;
            at = lower;
        }
        if depth > 1 || self.uppers_of(workspace).iter().any(|u| live(u)) {
            depth
        } else {
            0
        }
    }

    /// Every branch `workspace` is built on, through each stack it is the upper
    /// half of and theirs in turn.
    fn lowers_of(&self, workspace: &str) -> HashSet<String> {
        let mut found = HashSet::new();
        let mut next = vec![workspace.to_string()];
        while let Some(ws) = next.pop() {
            for ((a, b), st) in &self.stacks {
                let (lower, upper) = if st.lower_is_a { (a, b) } else { (b, a) };
                if upper == &ws && found.insert(lower.clone()) {
                    next.push(lower.clone());
                }
            }
        }
        found
    }

    /// Whether the overlap `p` is a conflict the two sides have to settle.
    ///
    /// **Not within a stack**, which is a restack. **And not on a file of a
    /// branch both are built on**: two branches stacked on one lower branch
    /// carry its files, and when that branch moves on, the two hold different
    /// versions of them. Measured: three sessions on one lower branch showed 12
    /// and 24 conflicting files, every one of them the lower branch's. That is
    /// two stale copies, which a restack of each fixes, not a dispute between
    /// the two.
    pub fn real_conflict(&self, p: &crate::overlap::Pair) -> bool {
        if !p.found.conflict || self.stacked(p) {
            return false;
        }
        /* **Not with a detached checkout**: it has no branch, so it opens no PR
        and has no merge to fail. A QA checkout of a story was told it conflicted
        with another session's PR, about work it will never merge. */
        let on_branch = |id: &str| {
            self.workspaces
                .get(id)
                .and_then(|w| w.tree.branch.as_deref())
                .is_some_and(|b| b != "HEAD")
        };
        if !on_branch(&p.a) || !on_branch(&p.b) {
            return false;
        }
        let (la, lb) = (self.lowers_of(&p.a), self.lowers_of(&p.b));
        !la.intersection(&lb).any(|l| {
            self.workspaces
                .get(l)
                .is_some_and(|w| w.tree.changed.iter().any(|f| f.path == p.found.path))
        })
    }

    /// How many files git cannot merge between `upper` and the branch it is
    /// stacked on, `lower`: what a restack onto it would stop on, or, with
    /// nothing new under it, what an older copy of the lower branch disagrees on.
    pub fn stack_conflicts(&self, upper: &str, lower: &str) -> u32 {
        let n = self
            .overlaps
            .iter()
            .filter(|p| p.found.conflict && p.involves(upper) && p.other(upper) == lower)
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// Whether `lower` is under `upper` by fact: containment showed it, and it is
    /// remembered by branch (`stack_dirs`, which only a proved direction enters).
    /// Otherwise the direction is a guess from the branches' ages: the daemon's
    /// own restack refuses to act on that, and what it tells an agent or a person
    /// says "probably".
    pub fn direction_proved(&self, lower: &str, upper: &str) -> bool {
        let branch = |id: &str| self.workspaces.get(id).and_then(|w| w.tree.branch.clone());
        let (Some(lb), Some(ub)) = (branch(lower), branch(upper)) else {
            return false;
        };
        let pair = sorted_pair(&lb, &ub);
        self.stack_dirs
            .as_ref()
            .and_then(|d| d.get(&pair))
            .is_some_and(|l| *l == lb)
    }

    /// Whether the overlap `p` is between two branches of one stack, which is a
    /// restack rather than a conflict to settle.
    pub fn stacked(&self, p: &crate::overlap::Pair) -> bool {
        self.stacks.contains_key(&(p.a.clone(), p.b.clone()))
    }

    /// The stack `workspace` sits on top of, as the lower workspace and the stack.
    /// On a branch built on two (on one that is itself built on another), the
    /// nearer one: the lower branch with the most commits.
    ///
    /// **Only among lower branches somebody is working in, or that are in
    /// review.** Idle worktrees carry the same commits (the tree a branch was first
    /// written in, an old copy of it), and one of those was picked as "nearer" and
    /// then dropped by the snapshot's live check: the row showed no stack although
    /// a live one was there, on all three sessions it was reported on. A branch
    /// with an open PR is the other exception: its session is often closed while
    /// it waits for review, and that is when the merge order matters most.
    pub fn stacked_on(&self, workspace: &str) -> Option<(String, &crate::overlap::Stack)> {
        self.stacks
            .iter()
            .filter_map(|((a, b), s)| {
                let (lower, upper) = if s.lower_is_a { (a, b) } else { (b, a) };
                (upper == workspace && self.counts_as_lower(lower)).then(|| (lower.clone(), s))
            })
            .max_by_key(|(_, s)| s.lower_commits)
    }

    /// Whether `workspace` can be the branch a stack is shown on: somebody works
    /// in it, or its branch has an open PR. See [`Self::stacked_on`].
    pub fn counts_as_lower(&self, workspace: &str) -> bool {
        self.has_live_session(workspace)
            || self
                .workspaces
                .get(workspace)
                .and_then(|w| w.tree.branch.as_deref())
                .is_some_and(|b| {
                    self.prs
                        .iter()
                        .any(|p| p.head_ref == b && !self.foreign_heads.contains_key(&p.number))
                })
    }
}

impl AppState {
    /// Where `workspace`'s changes meet every other workspace's, rebuilt from the
    /// lists the reconcile just measured.
    ///
    /// Each pair is ordered by id and compared in that order, so the line stamps
    /// mean the same thing whichever side refreshed. Git runs on a blocking
    /// thread, bounded by [`crate::overlap::LINE_BUDGET`] per refresh.
    pub async fn refresh_overlaps(&self, workspace: &str) {
        if self.inner.read().await.stack_dirs.is_none() {
            let loaded = orchd_base::proc::run_blocking(
                "reading the stack directions",
                crate::store::load_stack_directions,
            )
            .await
            .unwrap_or_default();
            let mut inner = self.inner.write().await;
            if inner.stack_dirs.is_none() {
                inner.stack_dirs = Some(
                    loaded
                        .into_iter()
                        .map(|d| ((d.branches[0].clone(), d.branches[1].clone()), d.lower))
                        .collect(),
                );
            }
        }
        type Tree = (String, PathBuf, Option<String>, Vec<crate::model::DiffFile>);
        let upstream = self.cfg.upstream_ref.clone();
        let (me, others, known, known_stacks, upstream_ask, not_stacked) = {
            let inner = self.inner.read().await;
            let Some(w) = inner.workspaces.get(workspace) else {
                return;
            };
            /* **Against upstream: only behind, only live, only when it moved.** A
            branch that has every upstream commit merges into it by definition, and
            a tree nobody works in has nobody to tell. **Live includes the base of a
            stack somebody works higher up in**: a base in review often has no
            session, and it is the one branch whose conflict with upstream decides
            what the whole stack does (`crate::push`). */
            let stamp = upstream_stamp(&w.tree);
            let upstream_ask = (w.tree.divergence.0 > 0
                && !w.tree.changed.is_empty()
                && (inner.has_live_session(workspace)
                    || inner
                        .uppers_of(workspace)
                        .iter()
                        .any(|u| inner.has_live_session(u))))
            .then(|| match inner.upstream_conflicts.get(workspace) {
                Some((s, known)) if *s == stamp => Err(known.clone()),
                _ => Ok(stamp),
            });
            let tree = |w: &crate::model::Workspace| -> Tree {
                (
                    w.id.clone(),
                    w.path.clone(),
                    w.tree.base.clone(),
                    w.tree.changed.clone(),
                )
            };
            let others: Vec<Tree> = inner
                .workspaces
                .values()
                .filter(|o| o.id != workspace && o.tree.measured && !o.tree.changed.is_empty())
                .map(tree)
                .collect();
            let known: Vec<crate::overlap::Pair> = inner
                .overlaps
                .iter()
                .filter(|p| p.involves(workspace))
                .cloned()
                .collect();
            let mut known_stacks: HashMap<(String, String), crate::overlap::Stack> = inner
                .stacks
                .iter()
                .filter(|((a, b), _)| a == workspace || b == workspace)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            /* A pair with no stack in memory, but a direction remembered from
            before a restart: handed in as a `before` that carries only that, so
            `stack_of` reads the stack the right way up when git cannot say. */
            let branch_of = |id: &str| inner.workspaces.get(id).and_then(|w| w.tree.branch.clone());
            if let (Some(dirs), Some(mine)) = (inner.stack_dirs.as_ref(), branch_of(workspace)) {
                for o in &others {
                    let Some(theirs) = branch_of(&o.0) else {
                        continue;
                    };
                    let key = if workspace < o.0.as_str() {
                        (workspace.to_string(), o.0.clone())
                    } else {
                        (o.0.clone(), workspace.to_string())
                    };
                    if known_stacks.contains_key(&key) {
                        continue;
                    }
                    let pair = sorted_pair(&mine, &theirs);
                    let Some(lower) = dirs.get(&pair) else {
                        continue;
                    };
                    let lower_ws = if *lower == mine {
                        workspace.to_string()
                    } else {
                        o.0.clone()
                    };
                    known_stacks.insert(
                        key.clone(),
                        crate::overlap::Stack {
                            lower_is_a: lower_ws == key.0,
                            behind: 0,
                            lower_tip: String::new(),
                            anchor: String::new(),
                            lower_commits: 0,
                        },
                    );
                }
            }
            let not_stacked: HashMap<(String, String), [String; 2]> = inner
                .not_stacked
                .iter()
                .filter(|((a, b), _)| a == workspace || b == workspace)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            (
                tree(w),
                others,
                known,
                known_stacks,
                upstream_ask,
                not_stacked,
            )
        };
        let upstream_unchanged = matches!(upstream_ask, Some(Err(_)));
        let upstream_skipped = upstream_ask.is_none();
        let upstream_tree = me.1.clone();
        let upstream_for = upstream.clone();
        let upstream_found: Option<(UpstreamStamp, Vec<String>)> = match upstream_ask {
            None | Some(Err(_)) => None,
            Some(Ok(stamp)) => orchd_base::proc::run_blocking("merging with upstream", move || {
                crate::overlap::upstream_conflicts(&upstream_tree, &upstream_for)
            })
            .await
            .ok()
            .flatten()
            .map(|files| (stamp, files)),
        };
        let (fresh, stacks, asked) = if me.3.is_empty() {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            /* **Two at a time across the daemon** (#74). The poll's sweep is four
            wide, but a reconcile also runs from every hook and every moved HEAD, and
            each one asks git about every pair its tree shares a file with. With a
            dozen agents committing, that was git enough to make a worktree cut ten
            times slower. A closed semaphore is a daemon shutting down: go on. */
            let _gate = self.comparing.acquire().await;
            orchd_base::proc::run_blocking("comparing changed files", move || {
                let mut budget = crate::overlap::LINE_BUDGET;
                let mut pairs = Vec::new();
                let mut stacks = Vec::new();
                // The pairs asked this time and found not to be a stack, with what
                // they were asked at: see `Inner::not_stacked`.
                let mut asked: Vec<((String, String), [String; 2])> = Vec::new();
                let head = |p: &Path| {
                    orchd_base::git::git(p, &["rev-parse", "HEAD"])
                        .map(|h| h.trim().to_string())
                        .unwrap_or_default()
                };
                for other in &others {
                    let (a, b) = if me.0 < other.0 {
                        (&me, other)
                    } else {
                        (other, &me)
                    };
                    let base = a.2.as_deref().filter(|_| a.2 == b.2);
                    let before: Vec<crate::overlap::Found> = known
                        .iter()
                        .filter(|p| p.a == a.0 && p.b == b.0)
                        .map(|p| p.found.clone())
                        .collect();
                    let found =
                        crate::overlap::compare(&a.1, &a.3, &b.1, &b.3, base, &before, &mut budget);
                    /* Whether the pair is a stack, asked only of a pair that shares
                    files, and asked again only when what they share moved: it is
                    five git calls, and a reconcile runs every few seconds. */
                    let key = (a.0.clone(), b.0.clone());
                    if !found.is_empty() {
                        /* **And again when the lower head moved**, which the shared
                        files cannot be trusted to say: a commit that rewrites a line
                        keeps the counts, and "behind" stayed 0 under a lower branch
                        two commits ahead. One `rev-parse` per known stack. */
                        let moved = |st: &crate::overlap::Stack| {
                            let lower = if st.lower_is_a { &a.1 } else { &b.1 };
                            orchd_base::git::git(lower, &["rev-parse", "HEAD"])
                                .map_or(true, |h| h.trim() != st.lower_tip)
                        };
                        /* `proved`: one head contains the other right now, so
                        the direction is a fact rather than a guess from what it
                        was or how old the branches are. Only a proved direction
                        is remembered, and only a remembered one lets orchd
                        restack by itself (`restack_when_safe`). */
                        let (stack, proved) = match known_stacks.get(&key) {
                            Some(s) if found == before && !moved(s) => (Some(s.clone()), false),
                            prev => {
                                let (ha, hb) = (head(&a.1), head(&b.1));
                                let at = [ha.clone(), hb.clone()];
                                /* Not a stack at these two heads, so not one now: see
                                `Inner::not_stacked` for why the upstream is not in
                                it. A head git could not read never matches. */
                                let unchanged = prev.is_none()
                                    && at.iter().all(|h| !h.is_empty())
                                    && not_stacked.get(&key) == Some(&at);
                                let s = if unchanged {
                                    None
                                } else {
                                    crate::overlap::stack_of(&a.1, &b.1, &upstream, prev)
                                };
                                if s.is_none() {
                                    asked.push((key.clone(), at));
                                }
                                let within = |x: &str, y: &str| {
                                    orchd_base::git::git(
                                        &a.1,
                                        &["merge-base", "--is-ancestor", x, y],
                                    )
                                    .is_ok()
                                };
                                let proved = s.as_ref().is_some_and(|st| {
                                    if st.lower_is_a {
                                        within(&ha, &hb)
                                    } else {
                                        within(&hb, &ha)
                                    }
                                });
                                (s, proved)
                            }
                        };
                        if let Some(s) = stack {
                            stacks.push((key, s, proved));
                        }
                    }
                    for found in found {
                        pairs.push(crate::overlap::Pair {
                            a: a.0.clone(),
                            b: b.0.clone(),
                            found,
                        });
                    }
                }
                (pairs, stacks, asked)
            })
            .await
            .unwrap_or_default()
        };
        let mut inner = self.inner.write().await;
        inner.overlaps.retain(|p| !p.involves(workspace));
        inner.overlaps.extend(fresh);
        inner
            .stacks
            .retain(|(a, b), _| a != workspace && b != workspace);
        // Like the stacks: this refresh's answer for its own pairs replaces the last.
        inner
            .not_stacked
            .retain(|(a, b), _| a != workspace && b != workspace);
        inner.not_stacked.extend(asked);
        // Remember each proved direction by its branches, for after a restart.
        let mut learned = false;
        for ((a, b), st, _) in stacks.iter().filter(|(_, _, proved)| *proved) {
            let branch = |id: &str| inner.workspaces.get(id).and_then(|w| w.tree.branch.clone());
            let (Some(ba), Some(bb)) = (branch(a), branch(b)) else {
                continue;
            };
            let lower = if st.lower_is_a {
                ba.clone()
            } else {
                bb.clone()
            };
            let dirs = inner.stack_dirs.get_or_insert_with(HashMap::new);
            if dirs.insert(sorted_pair(&ba, &bb), lower.clone()).as_ref() != Some(&lower) {
                learned = true;
            }
        }
        inner
            .stacks
            .extend(stacks.into_iter().map(|(key, st, _)| (key, st)));
        if learned {
            let all: Vec<crate::store::StackDirection> = inner
                .stack_dirs
                .iter()
                .flatten()
                .map(|((x, y), lower)| crate::store::StackDirection {
                    branches: [x.clone(), y.clone()],
                    lower: lower.clone(),
                })
                .collect();
            tokio::task::spawn_blocking(move || {
                if let Err(e) = crate::store::save_stack_directions(&all) {
                    tracing::warn!("could not keep the stack directions: {e:#}");
                }
            });
        }
        match upstream_found {
            Some(found) => {
                inner
                    .upstream_conflicts
                    .insert(workspace.to_string(), found);
            }
            // Asked and unchanged keeps the answer; not asked (up to date, nobody
            // in it) drops it; asked and failed keeps the last one rather than
            // calling a conflict gone because git could not answer.
            None if upstream_unchanged => {}
            None if upstream_skipped => {
                inner.upstream_conflicts.remove(workspace);
            }
            None => {}
        }
        inner
            .overlaps
            .sort_by(|x, y| (&x.found.path, &x.a, &x.b).cmp(&(&y.found.path, &y.a, &y.b)));
        /* **No note from here.** A note sent from the refresh went out as a turn
        on every refresh, to a session the check wrongly found stacked on four
        branches: about 1,500 in an hour. What a stack needs is said at the
        agent's next push now (`crate::push`). */
        drop(inner);
        self.restack_when_safe(workspace).await;
    }
}
