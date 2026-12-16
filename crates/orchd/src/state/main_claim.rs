//! Who holds main and every other tree: claims, parks, and the moves between.

use super::*;

/// Proof that the holder has the one lock every move of main's branch takes.
///
/// Only [`AppState::move_main`] makes one. The runtime's movers of main take it by
/// reference — `carry::move_out` and `move_out_carrying`, `carry::move_back`,
/// `carry::switch_main_to_pr` and `relocate`'s `undo_swap` — so a new path into any
/// of them without the lock does not compile. Every mover lives in `carry` or
/// `relocate`, so those two files are where to look for the next one. **The git
/// functions underneath are not covered**: they live in `orchd-base`, below this
/// type, and are called directly only by the swap and `park_main`, which take the
/// guard themselves. A new caller of those is the one case this cannot catch.
/// Given back on drop.
pub struct MainMove<'a> {
    _held: tokio::sync::MutexGuard<'a, ()>,
}

/// A session that has claimed main and is still starting, until its spawn returns.
///
/// **Marked, not inferred.** "Claimed, with no record yet" was the first reading
/// of this, and it missed a resume: a resume keeps its id, so the stopped record
/// is still there while it starts, and the window stayed open for exactly the
/// sessions most likely to come back into main. A guard the claim hands back is
/// the one thing that knows a start is in progress, and dropping it — the spawn
/// returning, failed or not — is the one thing that ends it.
pub struct StartingInMain<'a> {
    app: &'a AppState,
    session: SessionId,
}

impl std::fmt::Debug for StartingInMain<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("StartingInMain")
            .field(&self.session)
            .finish()
    }
}

impl Drop for StartingInMain<'_> {
    fn drop(&mut self) {
        self.app
            .starting_in_main
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.session);
    }
}

/// Main reserved for a park. See [`AppState::reserve_main_for_park`].
pub struct ParkReservation<'a> {
    app: &'a AppState,
}

impl Drop for ParkReservation<'_> {
    fn drop(&mut self) {
        self.app
            .parking_main
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.app.park_done.notify_waiters();
    }
}

/// Who is in a workspace. See [`AppState::occupancy`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Occupancy {
    /// Sessions that occupy it now ([`occupies`]), oldest first.
    pub live: Vec<SessionId>,
    /// A session auto-resume has not reached yet, which holds its tree as much.
    pub waiting: Option<SessionId>,
}

impl Occupancy {
    /// Whoever a refusal should name: the oldest live session, else the one
    /// coming back.
    pub fn holder(&self) -> Option<SessionId> {
        self.live.first().copied().or(self.waiting)
    }

    pub fn is_empty(&self) -> bool {
        self.live.is_empty() && self.waiting.is_none()
    }
}

/// Whether a session occupies its workspace: its state is live, and its process
/// is not known to be dead.
///
/// **A dead pid does not count, and a missing one does.** The first is §8b: after
/// a crash the in-memory state is exactly what cannot be trusted, and teardown
/// asks this before it deletes a tree. The second is a session the spawn has
/// recorded before its pty exists — `insert_and_spawn` writes `pid: None` first —
/// and treating that as nobody let two presses inside the window both pass.
pub fn occupies(s: &Session) -> bool {
    s.state.is_live() && s.pid.is_none_or(pid_alive)
}

/// Releases a lock taken with [`AppState::try_claim`] when it goes out of scope.
///
/// A guard rather than a release at each exit, because the work these protect has
/// several `?` between the claim and the finish and every one of them would
/// otherwise leak the lock — which, for a once-per-PR lock, means the button never
/// works again until a restart.
///
/// The one guard for every named lock. `api.rs` carried a second copy of this for
/// the post lock, and both released through a spawned task; see
/// [`AppState::locks_held`] for why the release is synchronous now.
pub struct Claim {
    app: Arc<AppState>,
    lock: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Ok(mut held) = self.app.locks_held.lock() {
            held.remove(&self.lock);
        }
    }
}

impl AppState {
    /// Who holds main, for the page: the snapshot's `held_by`.
    ///
    /// The live claimant when there is one, else [`AppState::main_in_use`], which a
    /// move of main's branch asks directly. Never the bare `occupant` field:
    /// `release_main` can lag a session's death, and `switch_main_to_pr` once
    /// trusted the field and gave the opposite answer to `claim_main` for the same
    /// question.
    pub fn main_holder(&self, inner: &Inner) -> Option<SessionId> {
        let recorded = inner
            .workspaces
            .get(MAIN)
            .and_then(|w| w.occupant)
            .filter(|id| inner.sessions.get(id).is_some_and(occupies));
        // The recorded claimant is named first, because it is the one the page has
        // drawn in main; anybody else in main — with `allow_several_in_main` a
        // live session the single field does not name, one coming back, one still
        // starting — is `main_in_use`'s answer.
        recorded.or_else(|| self.main_in_use(inner))
    }

    /// Auto-resume's intent for this session is over: it has been spawned or has
    /// exited, so its own state says whether it is live. See
    /// [`AppState::pending_resume`].
    pub fn resume_settled(&self, id: SessionId) {
        self.pending_resume
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// Reserve main for `park_main`: `None` when anybody is in it, else a guard that
    /// keeps every `claim_main` out until it drops.
    ///
    /// Asked under the state lock, so the check and the reservation are one step
    /// against `claim_main`, which reads the flag under the same lock. A claim
    /// whose session is not inserted yet counts: the claim is written before the
    /// spawn inserts the record.
    pub async fn reserve_main_for_park(&self) -> Option<ParkReservation<'_>> {
        let inner = self.inner.write().await;
        if self.main_in_use(&inner).is_some() {
            return None;
        }
        self.parking_main
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Some(ParkReservation { app: self })
    }

    /// Who is in main, or about to be: the one question every move of main's branch
    /// asks before it moves anything.
    ///
    /// [`AppState::occupancy`] of main, **and a session still starting there**
    /// ([`StartingInMain`]). A spawn into main claims first and is live only once
    /// its environment is built — `mise env`, a few hundred milliseconds — and
    /// only the park counted that window. A press of `handle` or "open in main"
    /// inside it moved main's branch under an agent that was starting, which is the
    /// bug the park's reservation was written for, still open on the other two.
    pub fn main_in_use(&self, inner: &Inner) -> Option<SessionId> {
        self.main_in_use_except(inner, None)
    }

    /// [`AppState::main_in_use`], not counting `except`: what `claim_main` asks,
    /// since a session never holds main against its own claim or resume.
    fn main_in_use_except(&self, inner: &Inner, except: Option<SessionId>) -> Option<SessionId> {
        let occupancy = self.occupancy_in(inner, MAIN);
        let other = |id: &SessionId| Some(*id) != except;
        occupancy
            .live
            .iter()
            .copied()
            .find(other)
            .or(occupancy.waiting.filter(other))
            .or_else(|| self.starting_main(except))
    }

    /// [`AppState::main_in_use`], for a caller not already holding the state.
    pub async fn main_in_use_now(&self) -> Option<SessionId> {
        let inner = self.inner.read().await;
        self.main_in_use(&inner)
    }

    /// Take the lock for moving main's branch, or `None` while another move holds
    /// it. Refused rather than queued at every caller: a second move would run on
    /// the strength of what was read before the first.
    pub fn move_main(&self) -> Option<MainMove<'_>> {
        self.swapping
            .try_lock()
            .ok()
            .map(|held| MainMove { _held: held })
    }

    /// [`AppState::move_main`] for a request: the one refusal every move of main
    /// says when another holds the lock.
    ///
    /// It was four sentences, each written beside its own `try_lock`, and the e2e
    /// flows that wait out a move match on this wording ("a swap is already
    /// running"), so it has one home. The watchers that move main on their own —
    /// a park, a restart — skip rather than refuse, and call `move_main`.
    ///
    /// A [`Refusal::Busy`](crate::model::Refusal), so the route answers 409: the
    /// same request will go through once the move in progress lands.
    pub fn move_main_or_refuse(&self) -> anyhow::Result<MainMove<'_>> {
        self.move_main().ok_or_else(|| {
            crate::model::Refusal::Busy(
                "a swap is already running; it moves main's checkout, so give it a moment \
                 and look at the rail before asking again"
                    .to_string(),
            )
            .into()
        })
    }

    /// Who is in `workspace`, by the daemon's one rule.
    ///
    /// **Every question about occupancy asks this**: refusing a second session,
    /// handing a PR verb to the session already there, what a swap or a move out
    /// of main carries, whether main may be parked or claimed, teardown's "nobody
    /// in it". There were eight answers, and they disagreed: some checked the
    /// process and some did not, and only main's counted a session auto-resume had
    /// not reached — which is how a worktree took a second agent in the resume
    /// stagger, and `orch new` a second one beside its caller.
    pub fn occupancy_in(&self, inner: &Inner, workspace: &str) -> Occupancy {
        let mut live: Vec<&Session> = inner
            .sessions
            .values()
            .filter(|s| s.workspace == workspace && occupies(s))
            .collect();
        // Oldest first, and deterministic, so a refusal names the same session
        // twice running.
        live.sort_by_key(|s| (s.created_at, s.id));
        Occupancy {
            live: live.into_iter().map(|s| s.id).collect(),
            waiting: self.waiting(inner, workspace),
        }
    }

    /// [`AppState::occupancy_in`], for a caller not already holding the state.
    pub async fn occupancy(&self, workspace: &str) -> Occupancy {
        let inner = self.inner.read().await;
        self.occupancy_in(&inner, workspace)
    }

    /// The session in `workspace` that auto-resume has not reached yet.
    ///
    /// See [`AppState::auto_resuming`]: it holds its tree until auto-resume is
    /// done, or a resume that failed would hold it for good.
    fn waiting(&self, inner: &Inner, workspace: &str) -> Option<SessionId> {
        if !self.auto_resuming.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let pending = self
            .pending_resume
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner
            .sessions
            .values()
            .filter(|s| s.workspace == workspace && !s.state.is_live() && pending.contains(&s.id))
            .min_by_key(|s| (s.created_at, s.id))
            .map(|s| s.id)
    }

    /// Take a named lock, or `None` when somebody already holds it.
    ///
    /// The wording of the refusal belongs to the caller, so this answers with an
    /// `Option` rather than an error. Hold the [`Claim`] for as long as the thing
    /// it protects is in flight: it is given back on drop, which is what makes it
    /// safe across the `?`s in between.
    ///
    /// `async` for its callers' sake only; nothing here awaits. The set is its own
    /// `std` mutex (see [`AppState::locks_held`]), so taking and releasing are both
    /// immediate and a claim taken right after a release sees the release.
    pub fn try_claim(self: &Arc<Self>, lock: impl Into<String>) -> Option<Claim> {
        let lock = lock.into();
        let mut held = self.locks_held.lock().ok()?;
        if !held.insert(lock.clone()) {
            return None;
        }
        Some(Claim {
            app: self.clone(),
            lock,
        })
    }

    /// Main is exclusive: one Claude session at a time (§2). There is no queue —
    /// the UI disables "new session in main" and shows which session holds it.
    ///
    /// `allow_several_in_main` turns the refusal off, and only the refusal. The
    /// claim is still recorded, because everything else keyed on it — the swap's
    /// hand-back, `reclaim_main`, the rail's label — is about the tree rather than
    /// about exclusivity.
    pub async fn claim_main(&self, session: SessionId) -> Result<StartingInMain<'_>> {
        let several = self.settings().allow_several_in_main;
        /* **A park in progress is waited out, not refused.** Closing the last
        session in main and opening another straight away is the ordinary way to
        start over, and the close is what starts the park — so refusing made that
        press fail whenever git was slower than the person, which on a CI runner was
        every time (e2e flow 47). The park is a few git commands; the wait is
        bounded, and only a park that hangs turns into a refusal.
        Registered before the flag is read, so a park that ends in between still
        wakes this, and read under the state lock, which is where the park sets it. */
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut inner = loop {
            let done = self.park_done.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            let inner = self.inner.write().await;
            if !self.parking_main.load(std::sync::atomic::Ordering::SeqCst) {
                break inner;
            }
            drop(inner);
            if tokio::time::timeout_at(deadline, done).await.is_err() {
                bail!("main is still going back to its base; try again when it has");
            }
        };
        /* **The recorded claim, and then anybody live in main**, the fallback
        `main_holder` has too. The setting applies on save now, so it can be
        turned off while two sessions share main, and then the claim names only
        the last one to take it. When that one exits the slot reads empty while
        the other is still working, and a third came in with the setting off. The
        swap is not refused by this: it moves the outgoing session out before the
        incoming one claims, and a resume claims under its own id. */
        let held = inner
            .workspaces
            .get(MAIN)
            .and_then(|w| w.occupant)
            .filter(|id| *id != session && inner.sessions.get(id).is_some_and(occupies))
            .or_else(|| self.main_in_use_except(&inner, Some(session)));
        if let Some(holder) = held {
            if holder != session && !several {
                bail!("main is occupied by session {holder}");
            }
        }
        if let Some(w) = inner.workspaces.get_mut(MAIN) {
            w.occupant = Some(session);
        }
        // Marked under the same lock as the claim, so nothing can see one without
        // the other.
        self.starting_in_main
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session);
        Ok(StartingInMain { app: self, session })
    }

    /// A session that has claimed main and is still starting, other than `except`.
    /// Lowest id first, so a refusal names the same one twice running.
    fn starting_main(&self, except: Option<SessionId>) -> Option<SessionId> {
        self.starting_in_main
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .filter(|id| Some(*id) != except)
            .min()
    }

    /// Take main's claim again, for a session that already holds it, if it has been
    /// dropped in the meantime.
    ///
    /// `claim_main` runs before anything is created, so a refusal costs no worktree
    /// and no pty. But a relocation resumes under the *same session id*, so between
    /// that claim and the record being installed the map still describes the *old*
    /// session — and its exit watcher is entitled to settle it, which calls
    /// `release_main`, which keys on the id and so hands back the claim the incoming
    /// session had already taken. Main then holds a live agent with no occupant
    /// recorded, and that is the value `switch_main_to_pr` reads to decide it may
    /// move the checkout under it. Found by driving a two-way swap end to end; it
    /// reproduced about one run in four.
    ///
    /// Only an *empty* slot is filled. A slot held by somebody else is a real
    /// conflict that `claim_main` was supposed to catch, and quietly stealing it
    /// would turn one bug into a worse one.
    pub async fn reclaim_main(&self, session: SessionId) {
        let mut inner = self.inner.write().await;
        if let Some(w) = inner.workspaces.get_mut(MAIN) {
            if w.occupant.is_none() {
                w.occupant = Some(session);
            }
        }
    }

    pub async fn release_main(&self, session: SessionId) {
        let mut inner = self.inner.write().await;
        if let Some(w) = inner.workspaces.get_mut(MAIN) {
            if w.occupant == Some(session) {
                w.occupant = None;
            }
        }
    }
}
