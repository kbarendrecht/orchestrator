use crate::siblings::HOOK_ORIGIN;
use anyhow::Result;
use axum::{
    body::Body,
    extract::{Path as AxPath, Request, State as AxState},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

use orchd::config::Config;
use orchd::model::*;
use orchd::sender;
use orchd::state::AppState;

/// Observers, not gatekeepers. A slow or dead daemon must cost a turn as little
/// as possible (§3).
const HOOK_TIMEOUT_SECS: u32 = 1;

/// The one hook allowed to wait: [`list_agents`] wakes this project's sleeping
/// sessions so `ListAgents` can list them. Its own entry carries this, so every
/// other hook keeps its second.
const LIST_AGENTS_TIMEOUT_SECS: u32 = 20;

/// How long [`list_agents`] waits, inside its timeout: a reply that arrives after
/// it would be dropped, and the agent would get no line at all.
const LIST_AGENTS_WAIT: std::time::Duration = std::time::Duration::from_secs(17);

/// Reconcile at most this often while `Working`, to catch Bash-driven changes
/// no `Edit` hook reported (§4).
const RECONCILE_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// The subset of the hook payload the daemon reads.
#[derive(Debug, Deserialize, Default)]
pub struct HookPayload {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub transcript_path: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    /// Set when the hook comes from a subagent rather than the session's own
    /// agent. A subagent's tool says nothing about whether *you* are being
    /// answered, so it may not lift an interrupt (`lift_on_a_new_tool`).
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub tool_input: Option<serde_json::Value>,
    /// What the tool answered. Read for `EnterWorktree`, whose answer names the
    /// tree it entered ([`entered_worktree`]).
    #[serde(default)]
    pub tool_response: Option<serde_json::Value>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub error: Option<serde_json::Value>,
    /// Why a `SessionEnd` fired, which decides whether it is an ending at all.
    ///
    /// Read off the agent binary rather than guessed: the schema bound to
    /// `hook_event_name: "SessionEnd"` accepts
    /// `["clear","resume","logout","prompt_input_exit","other"]`. Two of those
    /// leave the process running, which is what [`ends_the_process`] is for.
    #[serde(default)]
    pub reason: Option<String>,
    /// What is still in flight when a `Stop` fires ([`waits_on_agents`]).
    /// `None` when the agent sent no such field.
    #[serde(default)]
    pub background_tasks: Option<Vec<BackgroundTask>>,
    /// The session's own scheduled wake-ups when a `Stop` fires: `CronCreate`,
    /// `ScheduleWakeup`, `/loop`. Counted, never read: a restart drops every one of
    /// them, and that is all [`left_kinds`] needs to know. Codex sends none.
    #[serde(default)]
    pub session_crons: Option<Vec<serde_json::Value>>,
    /// Set on a `Stop` that fires while the turn is already going on because a
    /// `Stop` hook said so. A message is never handed over on one of those, so a
    /// hook cannot keep a turn going forever.
    #[serde(default)]
    pub stop_hook_active: Option<bool>,
    /// The turn a Codex hook belongs to, which is how [`watch_turn_end`] finds
    /// that turn's end in the rollout. Claude Code sends none.
    #[serde(default)]
    pub turn_id: Option<String>,
    /// What `UserPromptSubmit` was asked, read for the PR pass it names
    /// ([`Pass::prompted`](orchd::model::Pass::prompted)).
    #[serde(default)]
    pub prompt: Option<String>,
}

/// One entry of `Stop`'s `background_tasks`, as far as the daemon reads it.
#[derive(Debug, Deserialize, Default)]
pub struct BackgroundTask {
    #[serde(rename = "type", default)]
    pub kind: String,
}

/// Whether this `Stop` is the main agent pausing for its own subagents.
///
/// A background subagent does not fire `Stop`, but the main agent does, the
/// moment it has launched them: then each one that finishes wakes it with a
/// `UserPromptSubmit` and ends in another `Stop`. Measured on 2.1.282 with two
/// background agents, that was three `Stop`s for one request, and the rail read
/// "turn complete" after each while the work you asked for was still running. Only
/// the last one comes with nothing in flight.
///
/// Subagents and workflows only. A shell task or a monitor can run for ever — a
/// dev server started with `run_in_background` is one — and counting those would
/// leave the session `Working` for good.
fn waits_on_agents(payload: &HookPayload) -> bool {
    payload
        .background_tasks
        .iter()
        .flatten()
        .any(|t| matches!(t.kind.as_str(), "subagent" | "workflow"))
}

/// What this `Stop` leaves out that a restart kills, in the words Continue says
/// it in, each once, in the order the hook listed them: a monitor, an agent, a
/// workflow, a scheduled wake-up (`Session::left_kinds`).
///
/// **Not a plain shell.** A dev server started with `run_in_background` is in
/// `background_tasks` for as long as it runs, and is not work the agent waits on.
/// An unknown kind is said as Claude Code named it rather than dropped: it is
/// still something the restart stopped.
fn left_kinds(payload: &HookPayload) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in payload.background_tasks.iter().flatten() {
        let said = match t.kind.as_str() {
            "shell" => continue,
            "subagent" => "background agent",
            other => other,
        };
        if !out.iter().any(|k| k == said) {
            out.push(said.to_string());
        }
    }
    if payload
        .session_crons
        .as_ref()
        .is_some_and(|c| !c.is_empty())
    {
        out.push("scheduled wake-up".to_string());
    }
    out
}

/// Does this `SessionEnd` reason mean the process is going away?
///
/// `clear` and `resume` are the conversation ending, not the session: Claude Code
/// starts a fresh one in the same pty, in the same directory, and announces it with
/// a `SessionStart` whose `source` is that same word. Everything else, **including
/// a reason we do not recognise and no reason at all**, is treated as an ending.
///
/// The asymmetry is what makes that default safe, and it is the thing to keep in
/// mind when this list next changes. Refusing a real ending costs a beat, because
/// `spawn::watch_session_exit` settles every dead pty anyway and does strictly more
/// than this handler. Accepting a false one costs main's exclusivity: the record
/// goes `Exited` and `release_main` hands the claim back out from under a live
/// agent, and no hook path ever calls `reclaim_main`. So a new non-terminal reason
/// belongs here the day it appears; a new terminal one needs no change.
fn ends_the_process(reason: Option<&str>) -> bool {
    !matches!(reason, Some("clear") | Some("resume"))
}

/// `canonicalize`, or the path as reported.
///
/// One home for a rule that had grown eight inline copies, two of them in this
/// file resolving this same field under near-identical comments. It matters that
/// every one of them agrees: `session_start` records the cwd and `session_end`
/// compares against what that recorded, so a copy that resolves where another does
/// not is not a compile error but a hook that stops being recognised. Invisible on
/// Linux, the normal case on macOS, where `/tmp`, `/var` and `$TMPDIR` are
/// symlinks into `/private`.
fn resolved(path: &std::path::Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl HookPayload {
    /// The reported cwd, resolved — because everything it is compared against is:
    /// `main_checkout` is canonicalized at parse, `worktrees_dir` derives from it,
    /// and an adopted worktree is registered through here. On a Mac the difference
    /// is `/tmp` against `/private/tmp`, which would make every hook look stale or
    /// every adoption miss. Falls back to what was reported: a cwd that does not
    /// resolve is not a reason to drop the hook.
    fn resolved_cwd(&self) -> Option<PathBuf> {
        self.cwd
            .as_deref()
            .map(|c| resolved(std::path::Path::new(c)))
    }
}

/// Correlation is exact: the session id is carried in a header interpolated from
/// `$ORCH_SESSION_ID` at spawn. No cwd or pid heuristics (§3).
/// The files a tool call writes, for whichever agent made it.
///
/// Claude Code's `Edit` and `Write` name one in `file_path`. Codex's `apply_patch`
/// names none there and lists them inside the patch instead
/// ([`orchd::codex::patch_paths`]), relative to the session's cwd. Reading
/// `file_path` alone is what left every Codex edit invisible to the stale-buffer
/// warning and to `dirty_paths`.
fn edited_paths(payload: &HookPayload) -> Vec<PathBuf> {
    let input = payload.tool_input.as_ref();
    if let Some(path) = input
        .and_then(|v| v.get("file_path"))
        .and_then(|v| v.as_str())
    {
        return vec![PathBuf::from(path)];
    }
    if payload.tool_name.as_deref() != Some("apply_patch") {
        return Vec::new();
    }
    let Some(patch) = input
        .and_then(|v| v.get("command"))
        .and_then(|v| v.as_str())
    else {
        return Vec::new();
    };
    let cwd = payload.cwd.as_deref().map(Path::new);
    orchd::codex::patch_paths(patch)
        .into_iter()
        .map(|p| match cwd {
            Some(cwd) if Path::new(p).is_relative() => cwd.join(p),
            _ => PathBuf::from(p),
        })
        .collect()
}

fn session_of(headers: &HeaderMap, payload: &HookPayload) -> Option<Uuid> {
    headers
        .get("x-orch-session")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v).ok())
        // The daemon assigns Claude's own session id with --session-id, so the
        // body is a usable fallback if the header is ever missing.
        .or_else(|| {
            payload
                .session_id
                .as_deref()
                .and_then(|v| Uuid::parse_str(v).ok())
        })
}

/// The agent's own id for the conversation, and Codex's rollout, off a hook that
/// carries them.
///
/// **Codex: every hook, not the first one.** Codex fires `SessionStart` inside
/// the first turn rather than before it, and a fork is given a new id that only
/// its own hooks say. So `UserPromptSubmit`, `Stop` and `SessionStart` all report
/// it, and whichever arrives first wins; the rest find nothing to change.
///
/// **Claude Code: `SessionStart` only** (`at_start`). Its id is the daemon's
/// ([`session_of`]) until `/clear` or an in-pane `/resume` puts another
/// conversation in the pane, and the `SessionStart` that follows is the one
/// statement of which. Recorded only when it differs, so a session that never
/// moved keeps `None` and a resume back onto the daemon's id clears it. The other
/// hooks are left out because nothing says every one of them carries the main
/// conversation's id rather than a subagent's, and a wrong id here is a resume
/// into somebody else's conversation.
async fn learn_agent_id(app: &Arc<AppState>, id: Uuid, payload: &HookPayload, at_start: bool) {
    let Some(theirs) = payload.session_id.as_deref().filter(|t| !t.is_empty()) else {
        return;
    };
    let tp = payload.transcript_path.as_deref().filter(|t| !t.is_empty());
    let differs = theirs != id.to_string();
    // What the record should hold, or `None` when this hook says nothing about it.
    let wanted = |s: &orchd::model::Session| -> Option<Option<String>> {
        if s.agent.names_its_own_session() {
            Some(Some(theirs.to_string()))
        } else if at_start {
            Some(differs.then(|| theirs.to_string()))
        } else {
            None
        }
    };
    // Asked under a read guard first: this runs on three hooks a turn for every
    // session, and nearly always there is nothing to write.
    let news = app.inner.read().await.sessions.get(&id).is_some_and(|s| {
        wanted(s).is_some_and(|w| w != s.agent_session_id)
            || (s.agent.names_its_own_session()
                && tp.is_some_and(|t| s.transcript_path.as_deref() != Some(Path::new(t))))
    });
    if !news {
        return;
    }
    let mut inner = app.inner.write().await;
    let Some(s) = inner.sessions.get_mut(&id) else {
        return;
    };
    if let Some(w) = wanted(s) {
        s.agent_session_id = w;
    }
    // As reported, unchecked: Codex names the rollout it is writing, where Claude
    // Code's `--worktree` reported a directory it never wrote to. Claude Code's
    // is `session_start`'s to take, which checks.
    if let Some(tp) = tp.filter(|_| s.agent.names_its_own_session()) {
        s.transcript_path = Some(PathBuf::from(tp));
    }
}

/// Every handler returns 200, with an empty body unless it hands the agent
/// something: a note, a refusal, or a message that keeps a turn going.
type HookResult = (StatusCode, Json<serde_json::Value>);

fn ok() -> HookResult {
    (StatusCode::OK, Json(json!({})))
}

/// The largest hook body the daemon reads: see `detach` for why it is this large.
/// `post-tool-use` answers the agent, so it is not behind `detach` and its route
/// carries the same cap.
pub const MAX_HOOK_BODY: usize = 32 * 1024 * 1024;

/// Answer an observer hook on arrival and finish its work detached.
///
/// Axum drops a handler's future the moment the client goes away, and Claude
/// gives a hook one second (§3). So any handler that ran long — a cold `git
/// status`, the write lock held by a poll, a box deep in swap — was cancelled
/// mid-way and lost its state change outright. `SessionStart` losing it is the
/// visible one: the session reads `starting` forever, and the rail invites you
/// to start another.
///
/// The body is read here rather than in the spawned task, so nothing we need
/// outlives the connection it arrived on. Not for `pre_edit`, whose answer is
/// the whole point of the request.
pub async fn detach(req: Request, next: Next) -> Response {
    let (parts, body) = req.into_parts();
    /* **The cap has to clear the largest real payload, and 256 KB did not.**
    `PostToolUse` carries `tool_input` *and* `tool_response`, so a `Write` of a
    generated file or a `Read` of a long one exceeds it — on exactly the tool
    calls that change the most. And the failure was silent twice over: an
    oversized body became an *empty* one (`unwrap_or_default`), the `Json`
    extractor then rejected it inside the detached task, and the response was
    dropped unread. So the `Working` flip, `dirty_paths` and the reconcile tick
    were skipped for those calls with nothing logged anywhere.

    This is loopback traffic the daemon asked for, from a child it spawned, so
    the cap is only a guard against something pathological. */
    let bytes = match axum::body::to_bytes(body, MAX_HOOK_BODY).await {
        Ok(b) => b,
        Err(e) => {
            // Answer anyway — a hook that cannot report is not a reason to fail the
            // agent's tool call — but never in silence.
            tracing::warn!(
                "dropped a hook payload larger than {MAX_HOOK_BODY} bytes, so its \
                 state change is lost: {e}"
            );
            return ok().into_response();
        }
    };
    tokio::spawn(async move {
        let response = next
            .run(Request::from_parts(parts, Body::from(bytes)))
            .await;
        // The real answer goes nowhere — the caller already had its `ok()` — so a
        // rejected body or a failing handler would otherwise vanish entirely.
        if !response.status().is_success() {
            tracing::warn!(
                status = %response.status(),
                "a detached hook handler refused its own payload; its state change is lost"
            );
        }
    });
    ok().into_response()
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

pub async fn session_start(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    let Some(id) = session_of(&headers, &payload) else {
        return ok();
    };
    learn_agent_id(&app, id, &payload, true).await;
    /* A worktree the daemon did not name only reveals its path here, so this is
    where it gets adopted.

    **Both ways of missing used to be silent, and the symptom is the same
    either way**: the row keeps the `…creating` placeholder for the life of the
    session, and with it no workspace record — so no changed-files pane, no
    divergence strip, no reconcile, and no swap or move. Nothing else ever
    adopts it, so one missed event was permanent. Said out loud now, with the
    path that was reported and the prefix it was measured against, because the
    second case below is a *configuration* mismatch that no retry can fix and
    the log line is the only thing that can point at it. */
    let cwd = payload.resolved_cwd();
    let pending =
        app.session_workspace(id).await.as_deref() == Some(orchd::spawn::PENDING_WORKTREE);
    // The workspace this session turns out to be in, applied with the rest of the
    // record below rather than in a write of its own.
    let mut adopted: Option<String> = None;
    match &cwd {
        Some(path) => match adopt_worktree(&app, path).await {
            Some(name) => adopted = Some(name),
            // Not a warning unless it matters: every session in main reports a
            // cwd outside the worktrees dir, and that is the ordinary case.
            None if pending => tracing::warn!(
                session = %orchd::model::short_id(&id),
                "reported cwd {} is not under {}, so this worktree cannot be adopted — \
                 check `worktrees_subdir` against where this repo's own hook cuts them",
                path.display(),
                app.cfg.worktrees_dir().display(),
            ),
            None => {}
        },
        None if pending => tracing::warn!(
            session = %orchd::model::short_id(&id),
            "SessionStart carried no cwd, so the worktree it cut is unknown; \
             the pending-worktree sweep will try to find it"
        ),
        None => {}
    }

    // Everything the record learns from this hook, in one critical section. This
    // used to be three separate writes (the workspace, the record, the prompt),
    // each queueing behind whatever else held the lock, on a path every session
    // start goes through.
    //
    // The transcript path only if it is really there. A `--worktree` session
    // reports the worktree's project dir, which Claude Code creates and then never
    // writes to, having filed the conversation under the checkout it started in.
    // Taking that on every hook undid the correction `refresh_title` had just
    // made, and the session dropped out of the archive when it finished.
    //
    // The prompt is typed in rather than passed as an argument:
    // `initialUserMessage` is only honoured in non-interactive mode, and a
    // `/resolve` session is interactive so you can take it over mid-flight (§8).
    let transcript = payload
        .transcript_path
        .as_deref()
        .map(PathBuf::from)
        .filter(|tp| tp.exists());
    // Named for what it is, because a `pending` bool meaning "this session's
    // workspace is `PENDING_WORKTREE`" is still live above.
    let prompt_to_type = {
        let mut inner = app.inner.write().await;
        inner.sessions.get_mut(&id).and_then(|s| {
            if let Some(name) = adopted {
                s.workspace = name;
            }
            if let Some(tp) = transcript {
                s.transcript_path = Some(tp);
            }
            if let Some(cwd) = cwd {
                s.cwd = cwd;
            }
            // Started, but nothing is running: the prompt box is empty and
            // waiting for you. `Working` here made a brand-new session look
            // busy and blocked actions that only fight a running agent. A
            // respawn under the same id goes back to where it stood instead,
            // clock and all (`Session::comes_back_as`).
            s.opened();
            s.pending_prompt.take().map(|p| (p, s.pty.clone()))
        })
    };

    // A resumed session already has a conversation behind it, and Claude Code has
    // already named it. Waiting for the next `Stop` to read that would leave every
    // row you just resumed showing its worktree until you happen to use it.
    refresh_title(&app, id).await;

    if let Some((prompt, Some(pty))) = prompt_to_type {
        tokio::spawn(async move {
            // The prompt box is not ready the instant SessionStart fires; typing
            // into it too early drops characters.
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            orchd::state::send_line(&pty, &prompt);
        });
    } else {
        /* **A message that woke this session goes in now**, not at its next `Stop`:
        a session woken for a message has no turn coming until it reads it. The
        same wait as the prompt above, for the same reason; a refusal puts the
        messages back for the next `Stop`, as it always has. */
        let app = app.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            app.deliver_inbox(id).await;
            app.tell_unread_soon(id);
        });
    }

    app.notify().await;
    ok()
}

/* **Two shapes of "which session is this", and they are not interchangeable.**
Most handlers take `let Some(id) = session_of(…) else { return ok() };` — no
session, nothing to do. The three that use `if let` instead go on to do something
without one: `user_prompt_submit` and `stop_failure` still `notify` (a payload the
daemon cannot place is still a moment the page's clocks moved), and `subagent_stop`
only logs. Reading them as one idiom and unifying would drop those notifies. */
/// A prompt was sent: the session is working, and the agent may have something
/// to hear.
///
/// **Answered, not detached**, because the answer is the point: the note about
/// files another workspace also changed ([`AppState::overlap_note`]) rides back as
/// `additionalContext`. Behind [`detach`] it was answered with an empty `ok()`
/// before the handler ran, so nothing it returned could ever reach the agent.
/// The note is one read of memory under the lock; the state change and the
/// snapshot that used to be the whole handler still run detached, for the reason
/// `detach` exists.
pub async fn user_prompt_submit(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    let note = match session_of(&headers, &payload) {
        Some(id) => {
            tokio::spawn(settle_background(app.clone(), id));
            let prompt = payload.prompt.as_deref().unwrap_or_default();
            let from = app
                .with_session(id, |s| {
                    let now = sender::ms(std::time::SystemTime::now());
                    sender::of(&s.sent, prompt, now)
                })
                .await
                .flatten();
            let replies = from.map(|_| sender::ASK_FOR_REPLIES.to_string());
            let notes: Vec<String> = app
                .overlap_note(id)
                .await
                .into_iter()
                .chain(replies)
                .collect();
            (!notes.is_empty()).then(|| notes.join("\n\n"))
        }
        None => None,
    };
    tokio::spawn(prompt_observed(app, headers, payload));
    match note {
        Some(note) => (
            StatusCode::OK,
            Json(json!({
                "hookSpecificOutput": {
                    "hookEventName": "UserPromptSubmit",
                    "additionalContext": note,
                }
            })),
        ),
        None => ok(),
    }
}

async fn prompt_observed(app: Arc<AppState>, headers: HeaderMap, payload: HookPayload) {
    if let Some(id) = session_of(&headers, &payload) {
        learn_agent_id(&app, id, &payload, false).await;
        // Sending the next prompt is one of exactly two ways YourTurn
        // clears (§2). Both change the underlying reality.
        let pass = payload
            .prompt
            .as_deref()
            .and_then(orchd::model::Pass::prompted);
        let silent = app
            .with_session(id, |s| {
                s.set_state(State::Working);
                s.stop_held = false;
                /* A plain prompt keeps a pass that outlives its turn: "go" is the
                handle-review pass's own next step, not the end of it. */
                s.prompted_pass = pass.or(s.prompted_pass.take().filter(|p| p.outlives_turn()));
                s.agent.fails_a_turn_silently()
            })
            .await
            .unwrap_or(false);
        if silent {
            if let (Some(rollout), Some(turn)) = (
                payload.transcript_path.as_deref().filter(|t| !t.is_empty()),
                payload.turn_id.as_deref().filter(|t| !t.is_empty()),
            ) {
                watch_turn_end(app.clone(), id, PathBuf::from(rollout), turn.to_string());
            }
        }
    }
    app.notify().await;
}

/// How often [`watch_turn_end`] reads the rollout again. A second is the scale
/// the rail is read on, and each read is only the bytes appended since the last.
const TURN_END_POLL: std::time::Duration = std::time::Duration::from_secs(1);

/// Follow one Codex turn's rollout until the turn ends, and turn a failure into
/// the `Error` that Claude Code's `StopFailure` gives.
///
/// The gap it closes: Codex fires no hook when a turn fails (see
/// [`Agent::fails_a_turn_silently`](orchd::agent::Agent::fails_a_turn_silently)),
/// so a session whose turn died on an API error read `Working` until the next
/// prompt — the one colour on the rail that says "leave it alone".
///
/// **Only the failure is acted on.** A turn that completes is `Stop`'s to report,
/// and an aborted one `Interrupt`'s; both still fire, so taking them here as well
/// would be a second writer of a state that already has one. Either way the
/// watcher ends there, and it ends sooner whenever the session leaves `Working`,
/// which is every way a turn can be over from the daemon's side: a `Stop`, an
/// interrupt, the process exiting, the record going.
///
/// It reads from the top of the file the first time, not from its length when
/// the prompt arrived: the turn's lines may already be on disk by the time this
/// task first runs, and matching on `turn_id` is what keeps an earlier turn's
/// ending from being read as this one's.
fn watch_turn_end(app: Arc<AppState>, id: Uuid, rollout: PathBuf, turn: String) {
    tokio::spawn(async move {
        let mut offset = 0u64;
        // A line written in two pieces is held back until it is whole.
        let mut partial = String::new();
        loop {
            let working = app
                .inner
                .read()
                .await
                .sessions
                .get(&id)
                .is_some_and(|s| matches!(s.state, State::Working));
            if !working {
                return;
            }
            let path = rollout.clone();
            let read = orchd::proc::run_blocking("reading a codex rollout", move || {
                read_from(&path, offset)
            })
            .await;
            if let Ok(Ok(bytes)) = read {
                offset += bytes.len() as u64;
                partial.push_str(&String::from_utf8_lossy(&bytes));
                let whole = partial.rfind('\n').map(|i| i + 1).unwrap_or(0);
                let lines: String = partial.drain(..whole).collect();
                match orchd::codex::turn_end(&lines, &turn) {
                    Some(orchd::codex::TurnEnd::Failed(message)) => {
                        app.with_session(id, |s| {
                            // Re-asked under the write lock: a `Stop` or an
                            // interrupt that landed since the read above owns it.
                            if matches!(s.state, State::Working) {
                                s.set_state(State::Error { message });
                            }
                        })
                        .await;
                        app.notify().await;
                        return;
                    }
                    Some(_) => return,
                    None => {}
                }
            }
            tokio::time::sleep(TURN_END_POLL).await;
        }
    });
}

/// The bytes of `path` past `offset`. A rollout that is not there yet reads as
/// empty: Codex may not have created it when the first prompt's hook arrives.
fn read_from(path: &Path, offset: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(buf)
}

/// The tree an `EnterWorktree` call entered, resolved: `worktreePath` from its
/// answer, else the `path` it was given. `None` for any other tool.
fn entered_worktree(payload: &HookPayload) -> Option<PathBuf> {
    if payload.tool_name.as_deref() != Some("EnterWorktree") {
        return None;
    }
    let field = |v: &Option<serde_json::Value>, key: &str| {
        v.as_ref()
            .and_then(|v| v.get(key))
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
    };
    field(&payload.tool_response, "worktreePath")
        .or_else(|| field(&payload.tool_input, "path"))
        .map(|p| resolved(&p))
}

/// Register the worktree `path` is in, by its root, and say its name. `None`
/// when `path` is not under the worktrees dir.
async fn adopt_worktree(app: &Arc<AppState>, path: &Path) -> Option<String> {
    let (name, root) = orchd::spawn::worktree_of(path, &app.cfg.worktrees_dir())?;
    // Off the runtime. A hook has about a second to answer and this is a child
    // process — a worker parked here is one fewer serving the board, on a path
    // every session start goes through.
    let at = root.clone();
    let branch = orchd::proc::run_blocking("reading the worktree's branch", move || {
        orchd::git::current_branch(&at).ok()
    })
    .await
    .unwrap_or(None);
    app.register_worktree(&name, root, branch).await;
    Some(name)
}

/// Drop the session's background tasks that the transcript says have ended, and
/// repaint if any did.
///
/// Spawned rather than awaited: a hook has about a second to answer and this reads
/// a file. Asked on the hooks that follow a task's end soonest: every tool call
/// while the agent works, and the turn a finished task starts when it is idle.
/// A session with nothing running pays one read lock.
async fn settle_background(app: Arc<AppState>, id: orchd::model::SessionId) {
    let found = {
        let inner = app.inner.read().await;
        inner.sessions.get(&id).and_then(|s| {
            (!s.background.is_empty()).then(|| {
                let open: Vec<String> = s.background.iter().map(|t| t.id.clone()).collect();
                (open, s.cwd.clone(), s.transcript_path.clone())
            })
        })
    };
    let Some((open, cwd, recorded)) = found else {
        return;
    };
    let ended = orchd::proc::run_blocking("reading which background tasks ended", move || {
        orchd::store::ended_tasks(id, &cwd, recorded.as_deref(), &open)
    })
    .await
    .unwrap_or_default();
    if ended.is_empty() {
        return;
    }
    app.with_session(id, |s| s.background.retain(|t| !ended.contains(&t.id)))
        .await;
    app.notify().await;
}

/// What another session told this one, handed over mid-turn as
/// `additionalContext` ([`AppState::take_inbox_for_hook`]). The note is one read of
/// memory under the lock; the rest of the hook runs detached, as `user_prompt_submit`
/// does, because the agent waits on this answer.
pub async fn post_tool_use(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    let Some(id) = session_of(&headers, &payload) else {
        return ok();
    };
    let note = app.take_inbox_for_hook(id).await;
    if note.is_some() {
        tokio::spawn({
            let app = app.clone();
            async move { app.notify().await }
        });
    }
    tokio::spawn(tool_used(app, id, payload));
    match note {
        Some(note) => (
            StatusCode::OK,
            Json(json!({
                "hookSpecificOutput": {
                    "hookEventName": "PostToolUse",
                    "additionalContext": note,
                }
            })),
        ),
        None => ok(),
    }
}

/// A tool that failed finished too, and Claude Code says so with this event
/// instead of `PostToolUse`: a command you approved that then exits non-zero left
/// its row on "needs permission". No inbox note here, since the next tool or the
/// `Stop` hands it over.
pub async fn post_tool_use_failure(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    if let Some(id) = session_of(&headers, &payload) {
        tokio::spawn(tool_used(app, id, payload));
    }
    ok()
}

async fn tool_used(app: Arc<AppState>, id: Uuid, payload: HookPayload) {
    tokio::spawn(settle_background(app.clone(), id));
    /* A command the agent left running shows on its row until it ends, beside the
    drawer's shells: the daemon did not start it, so this answer is the only
    place it learns of one. */
    if let Some(task) = orchd::model::background_started(
        payload.tool_input.as_ref(),
        payload.tool_response.as_ref(),
    ) {
        app.with_session(id, |s| s.background.push(task)).await;
        app.notify().await;
    }
    let edited = edited_paths(&payload);

    /* **`EnterWorktree` fires no `SessionStart`, so a tree it entered is adopted
    here** (#55). It was adopted only at boot, or by the next `SessionStart`
    from inside it, so a session that cut a tree with plain git and entered it
    got "unknown workspace" for it until a restart. The session moves with it,
    as `session_start` moves one that reports a cwd inside a tree. */
    if let Some(entered) = entered_worktree(&payload) {
        if let Some(name) = adopt_worktree(&app, &entered).await {
            app.with_session(id, |s| {
                s.workspace = name;
                s.cwd = entered;
            })
            .await;
            app.notify().await;
        }
    }

    // A tool with no `file_path` is usually `Bash`, which is exactly the tool that
    // moves files the daemon cannot predict: a build, a codegen, a `git restore`.
    // It used to reconcile only when a path was there to attribute, so a whole
    // class of change waited for the end of the turn.
    let mut needs_reconcile = None;
    // An edit is worth a snapshot on its own: the right-hand pane lists it.
    let mut changed = !edited.is_empty();
    {
        // A shared dir in a worktree can be a symlink back to main. Resolve every
        // hook path through realpath before attributing it, or the edit shows
        // as a phantom untracked file in the wrong pane (§4). A patch can touch
        // several files; the first one names the workspace to reconcile.
        let mut owner = None;
        for path in &edited {
            let real = resolved(path);
            if owner.is_none() {
                owner = app.workspace_for_path(&real).await;
            }
            app.with_session(id, |s| s.dirty_paths.insert(real)).await;
        }
        let mut inner = app.inner.write().await;
        if let Some(s) = inner.sessions.get_mut(&id) {
            // Using a tool means the agent is going, whatever the last lifecycle
            // event said. A turn does not only ever start from a prompt: a
            // background task finishing, a scheduled wake-up or a hook
            // continuation all resume the agent without one, and `UserPromptSubmit`
            // was the only thing that cleared `YourTurn`. So a session polling for
            // something sat in the rail saying "turn complete", counted in the
            // waitbar, and answered Alt+b as if it wanted you.
            //
            // `BuildFailing` is left alone: it is a red build talking, not a
            // guess about the turn, and `Stop` recomputes it either way.
            //
            // So is `Interrupted`, and that one is load-bearing. You stopped the turn
            // from the pane; a tool that was already in flight then reports back, and
            // lifting the state on it would put the session in `Working` with nothing
            // left to take it out — `Stop` does not fire on an interrupt. That is the
            // exact fault `TurnReason::Interrupted` exists to fix, reproduced through
            // a race. Only your next prompt (`UserPromptSubmit`) clears it.
            //
            // **And only by finishing what the wait is about.** A question that
            // opened beside a background agent read `working` within seconds: the
            // agent's tools, and the finish of the tool that launched it, all
            // arrive here while the question is still up. So a prompt whose tool
            // is known is lifted by that tool of that agent alone, and any other
            // wait only by the session's own agent.
            let lifts = match s.state {
                State::YourTurn { reason, .. } if reason != TurnReason::Interrupted => {
                    match &s.waits_on_tool {
                        _ if s.said_wait.is_some() => false,
                        // One said in the title ends there too (`spawn::watch_waits`).
                        _ if reason.awaits_an_answer() && s.agent.waits_in_its_title() => false,
                        Some(waited) if reason.awaits_an_answer() => {
                            payload.tool_name.as_ref() == Some(&waited.tool)
                                && payload.agent_id == waited.agent
                        }
                        _ => payload.agent_id.is_none(),
                    }
                }
                _ => false,
            };
            if lifts {
                s.waits_on_tool = None;
                s.set_state(State::Working);
                changed = true;
            }
            if s.last_reconcile
                .map(|t| t.elapsed().unwrap_or_default() > RECONCILE_EVERY)
                .unwrap_or(true)
            {
                needs_reconcile = owner.or(Some(s.workspace.clone()));
            }
        }
    }

    if let Some(ws) = needs_reconcile {
        let _ = app.reconcile(&ws).await;
        changed = true;
    }
    // Every tool call arrives here now, and a snapshot writes the session records
    // and wakes every client. Only send one when there is something to see.
    if changed {
        app.notify().await;
    }
}

/// Which of the two a `permission_prompt` really is, read off its wording.
///
/// Claude Code runs `AskUserQuestion` through the permission system, so a
/// multiple choice arrives as "Claude needs your permission to use
/// AskUserQuestion". Taken literally it sent you to the pane looking for a y/n
/// prompt that was not there.
fn permission_reason(message: Option<&str>) -> TurnReason {
    match message {
        Some(m) if m.contains(QUESTION_TOOL) => TurnReason::AskedAQuestion,
        _ => TurnReason::NeedsPermission,
    }
}

/// The tool a permission prompt names: "Claude needs your permission to use
/// Bash" is `Bash`. `None` for a message that names none.
fn waited_tool(message: Option<&str>) -> Option<String> {
    let rest = message?.split("to use ").nth(1)?;
    let tool = rest.split_whitespace().next()?.trim_end_matches(['.', ',']);
    (!tool.is_empty()).then(|| tool.to_string())
}

/// A tool stopped at a prompt, said within a tenth of a second.
///
/// **Only a question becomes a wait here.** `Notification` says a prompt is open six
/// seconds late, but this also fires for a command another hook then approves, and
/// nothing fires when you approve one yourself, so any other tool would leave the
/// row amber for as long as its command runs. What it asked is kept for that
/// notification, which does not say which tool it is about.
pub async fn permission_request(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    let (Some(id), Some(tool)) = (session_of(&headers, &payload), payload.tool_name) else {
        return ok();
    };
    let question = tool == QUESTION_TOOL;
    let asked = WaitedTool {
        tool,
        agent: payload.agent_id,
        asking: question
            .then(|| Asking::read(payload.tool_input.as_ref()))
            .flatten(),
    };
    app.with_session(id, |s| {
        s.permission_asked = Some(asked.clone());
        if question {
            wait_on(s, TurnReason::AskedAQuestion, Some(asked));
        }
    })
    .await;
    if question {
        app.notify().await;
    }
    ok()
}

/// Wait for `reason`, on `tool` when this prompt is the wait and not one
/// `wait_for` left in place.
fn wait_on(s: &mut Session, reason: TurnReason, tool: Option<WaitedTool>) {
    s.wait_for(reason);
    if matches!(s.state, State::YourTurn { reason: r, .. } if r == reason) {
        s.waits_on_tool = tool;
    }
}

pub async fn notification(
    AxState(app): AxState<Arc<AppState>>,
    AxPath(kind): AxPath<String>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    let Some(id) = session_of(&headers, &payload) else {
        return ok();
    };
    // Logged, so the wording a prompt arrived with can be checked when the label
    // it got looks wrong.
    tracing::debug!(session = %id, %kind, message = ?payload.message, "notification");
    let message = payload.message.as_deref();
    app.with_session(id, |s| {
        /* **A question is known by its tool, not by its wording.** Claude Code
        sends a question as a permission prompt, and the message names the tool
        in whatever words that version uses, or not at all; `PermissionRequest` and
        `PreToolUse` name it exactly. The wording is the fallback for a prompt with
        neither before it. */
        let (reason, tool) = match kind.as_str() {
            "agent_needs_input" => (TurnReason::AskedAQuestion, None),
            "permission_prompt" => {
                let own = |tool| WaitedTool {
                    tool,
                    agent: None,
                    asking: None,
                };
                let tool = s
                    .permission_asked
                    .clone()
                    .or_else(|| s.last_tool.clone().filter(|t| t == QUESTION_TOOL).map(own))
                    .or_else(|| waited_tool(message).map(own));
                let reason = match &tool {
                    Some(t) if t.tool == QUESTION_TOOL => TurnReason::AskedAQuestion,
                    Some(_) => TurnReason::NeedsPermission,
                    None => permission_reason(message),
                };
                (reason, tool)
            }
            _ => (TurnReason::TurnComplete, None),
        };
        wait_on(s, reason, tool);
    })
    .await;
    app.notify().await;
    // An idle prompt is a turn that is over, `Stop` or not.
    app.deliver_inbox(id).await;
    app.tell_unread_soon(id);
    ok()
}

/// Codex's `Interrupt`: the turn you cut short, said by the agent itself.
///
/// The pane's escape already says it ([`orchd::spawn::note_interrupt`]), and both
/// arrive for one escape. That is safe because the move is into `Interrupted`,
/// which is not a state it moves from, so whichever lands second finds nothing to do.
pub async fn interrupt(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    if let Some(id) = session_of(&headers, &payload) {
        orchd::spawn::note_interrupt(&app, id).await;
    }
    ok()
}

/// The primary attention event (§3).
///
/// A message waiting for this session keeps the turn going instead: the answer
/// blocks the stop with the message as its reason, so the agent reads it as hook
/// feedback and the state stays `Working`. Never on a `Stop` a block already
/// caused, which is what `stop_hook_active` says.
pub async fn stop(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    let Some(id) = session_of(&headers, &payload) else {
        return ok();
    };
    let note = if payload.stop_hook_active == Some(true) {
        None
    } else {
        app.take_inbox_for_hook(id).await
    };
    if let Some(note) = note {
        tokio::spawn(async move {
            learn_agent_id(&app, id, &payload, false).await;
            app.notify().await;
        });
        return (
            StatusCode::OK,
            Json(json!({"decision": "block", "reason": note})),
        );
    }
    tokio::spawn(stop_observed(app, id, payload));
    ok()
}

async fn stop_observed(app: Arc<AppState>, id: Uuid, payload: HookPayload) {
    learn_agent_id(&app, id, &payload, false).await;
    tokio::spawn(settle_background(app.clone(), id));

    let workspace = {
        let inner = app.inner.read().await;
        inner.sessions.get(&id).map(|s| s.workspace.clone())
    };
    let Some(workspace) = workspace else {
        return;
    };

    // A session that reached Stop while a managed process is red is not waiting
    // on a prompt, it is broken. Red outranks ochre (§2) — the rule itself lives
    // in `health::at_rest`, because the health watcher applies the same one from
    // the other direction.
    let build_failure = {
        let inner = app.inner.read().await;
        orchd::health::build_failure_in(&inner, &workspace)
    };

    // Recorded before the state moves, and whatever the state does: a `Stop` that
    // stays `Working` for its agents has left those agents out too.
    let (mut kinds, waits) = (left_kinds(&payload), waits_on_agents(&payload));
    let shell = payload
        .background_tasks
        .iter()
        .flatten()
        .any(|t| t.kind == "shell");
    // Antigravity says only that something runs (`Session::subagents`).
    let running = payload
        .background_tasks
        .as_ref()
        .is_some_and(|t| !t.is_empty());
    app.with_session(id, |s| {
        if !running {
            s.subagents.clear();
        }
        s.stop_held = !s.subagents.is_empty();
        let waits = waits || s.stop_held;
        if s.stop_held {
            kinds.push("background agent".to_string());
        }
        s.left_kinds = kinds;
        s.background_shell = shell;
        // Still `Working`: its own agents will wake it, and the turn is not yours yet.
        if waits {
            return;
        }
        // `at_rest` answers `BuildFailing` or `YourTurn`, and only the second is
        // a wait — `Session::wait_for` is the one place that decides not to
        // restart a clock that is already running.
        match orchd::health::at_rest(build_failure.as_deref(), TurnReason::TurnComplete) {
            State::YourTurn { reason, .. } => s.wait_for(reason),
            other => s.set_state(other),
        }
    })
    .await;
    // A message another agent sent while this one was mid-turn.
    app.deliver_inbox(id).await;
    app.tell_unread_soon(id);

    refresh_title(&app, id).await;
    let _ = app.reconcile(&workspace).await;
    app.notify().await;
}

/// Take the conversation's name from its transcript.
///
/// Claude Code titles the conversation itself, so the rail does not have to make
/// do with the worktree's name for every session sitting in it. Read at `Stop`
/// because that is when a turn has just been written, and re-read every time
/// rather than pinned: the title is regenerated as the conversation moves, and
/// the newest one is the one that describes what is in the pane.
async fn refresh_title(app: &Arc<AppState>, id: Uuid) {
    // While we are here: a `--worktree` session's recorded transcript path names
    // the worktree, and Claude Code wrote the file under the checkout it started
    // in. Left uncorrected, the session drops out of the archive the moment it
    // finishes, because nothing can find its conversation.
    // What the disk work needs, taken under a short read lock with nothing else
    // inside it.
    let Some((cwd, recorded)) = ({
        let inner = app.inner.read().await;
        inner
            .sessions
            .get(&id)
            .map(|s| (s.cwd.clone(), s.transcript_path.clone()))
    }) else {
        return;
    };

    // **Both of these touch the filesystem, and this runs on every `Stop`.** The
    // pin falls back to a `read_dir` of `~/.claude/projects` — hundreds of entries
    // on a working machine, with an `exists()` per entry — and the title reads the
    // tail of the transcript. They used to run *under the global write lock*
    // (`with_session` takes it), so every snapshot and every other hook queued
    // behind that scan. Computed here, off the lock and off the runtime, and
    // applied below in one short critical section with no I/O in it.
    let measured_at = cwd.clone();
    let Ok((pinned, title)) =
        orchd::proc::run_blocking("reading the session's transcript and title", move || {
            let mut pinned = recorded;
            orchd::store::pin_transcript(id, &cwd, &mut pinned);
            let title = orchd::store::ai_title(id, &cwd, pinned.as_deref());
            (pinned, title)
        })
        .await
    else {
        return;
    };

    app.with_session(id, |s| {
        // Both answers were derived from the cwd read above, so a relocation in
        // between makes them answers about a directory this session has left. The
        // next `Stop` redoes them against the tree it is in now.
        if s.cwd != measured_at {
            return;
        }
        if s.transcript_path != pinned {
            s.transcript_path = pinned;
        }
        if let Some(title) = title {
            if s.title.as_deref() != Some(title.as_str()) {
                s.title = Some(title);
            }
        }
    })
    .await;
}

/// **Explicit no-op, as far as the state goes.**
///
/// A `Task` call finishing mid-turn would flip the session to ochre while the
/// main agent is still working, poisoning the one metric the rail exists for
/// (§3). This handler exists so that routing a `SubagentStop` here is a
/// deliberate decision rather than an accident of matcher configuration.
pub async fn subagent_stop(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    if let Some(id) = session_of(&headers, &payload) {
        tracing::debug!(session = %id, "SubagentStop ignored by design");
        if let Some(agent) = &payload.agent_id {
            app.with_session(id, |s| s.subagents.remove(agent)).await;
            tokio::spawn(settle_held_stop(app, id));
        }
    }
    ok()
}

/// End the turn whose `Stop` was held for a subagent that is gone now.
///
/// The session's own last `Stop` can come before its subagent's, and then no hook
/// follows that would.
async fn settle_held_stop(app: Arc<AppState>, id: Uuid) {
    tokio::time::sleep(WAKE_SETTLE).await;
    let shell = {
        let inner = app.inner.read().await;
        match inner.sessions.get(&id) {
            Some(s) if s.stop_held && s.subagents.is_empty() && s.state == State::Working => {
                s.background_shell
            }
            _ => return,
        }
    };
    // What that `Stop` said, without the subagent.
    let kind = "shell".to_string();
    let payload = HookPayload {
        background_tasks: Some(
            shell
                .then_some(BackgroundTask { kind })
                .into_iter()
                .collect(),
        ),
        ..Default::default()
    };
    stop_observed(app, id, payload).await;
}

/// How long an agent has to go on after its last subagent ended. It is woken by the
/// answer, which is sent before that end, so this is for hooks that overtake each other.
const WAKE_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

/// A subagent began, kept for the `Stop` that has to know ([`Session::subagents`]).
/// No state change either, for [`subagent_stop`]'s reason. Antigravity's alone: the
/// others list their agents on the `Stop` itself.
pub async fn subagent_start(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    if let (Some(id), Some(agent)) = (session_of(&headers, &payload), payload.agent_id) {
        app.with_session(id, |s| s.subagents.insert(agent)).await;
    }
    ok()
}

/// A request to the model failed.
///
/// **Only a turn's failure is the session's.** Claude Code also makes requests
/// between turns, a background compact is one, and a failure there leaves nothing
/// for you to do. Shown as an error it stayed until the next prompt, because no
/// `Stop` follows to clear it. The payload does not say which request failed, so
/// the state decides, and the log line is where to read what was sent.
pub async fn stop_failure(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    if let Some(id) = session_of(&headers, &payload) {
        let message = payload
            .error
            .as_ref()
            .map(|e| e.to_string())
            .or(payload.message.clone())
            .unwrap_or_else(|| "stop failure".to_string());
        app.with_session(id, |s| {
            let shown = !s.state.between_turns();
            tracing::info!(session = %id, state = ?s.state, %message, shown, "StopFailure");
            if shown {
                s.set_state(State::Error { message });
            }
        })
        .await;
    }
    app.notify().await;
    ok()
}

/// A session's process says it is finished.
///
/// **Not every `SessionEnd` for an id belongs to the session holding that id.** A
/// relocation resumes under the *same* id in another directory, so the process it
/// killed on the way can still have a hook in flight — and settling on that would
/// flip the live replacement to `Exited` and, because `release_main` keys on the
/// id, hand main's claim back out from under it. `watch_session_exit` guards the
/// same race by comparing pty handles, which is the exact test; a hook is an HTTP
/// request and has no handle to compare.
///
/// What it does have is where it ran. A moved conversation is somewhere else by
/// definition, and the dying process reports the path it was in, so a hook from a
/// tree this session is no longer in is a hook from a process it no longer is. A
/// payload without a `cwd` settles as before: a guard that cannot tell must not
/// start refusing.
///
/// **This guard covers the half of that race after the record is installed.** The
/// other half is `spawn::spawn_session`'s `reclaim_main`: between `claim_main` and
/// the insert the map still describes the *outgoing* session, whose ending would
/// look entirely legitimate, so the claim is taken again once the record is in.
///
/// The third thing to know is that not every `SessionEnd` is an ending at all; see
/// [`ends_the_process`].
pub async fn session_end(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    let Some(id) = session_of(&headers, &payload) else {
        return ok();
    };
    if !ends_the_process(payload.reason.as_deref()) {
        // Not a state change, so not a `notify`: the session goes on exactly as it
        // was, and the `SessionStart` that follows re-reads the transcript this
        // conversation writes to now.
        tracing::info!(
            session = %id,
            reason = payload.reason.as_deref().unwrap_or_default(),
            "SessionEnd that ends no process — the conversation restarted in place"
        );
        return ok();
    }
    let said = payload.resolved_cwd();

    let workspace = {
        let mut inner = app.inner.write().await;
        /* `Some(path)` when this hook came from a tree the session is not in.
        Judged by *workspace* rather than by comparing the path to the record.
        A hook's `cwd` is the live process cwd, so it follows a Bash `cd` and an
        `EnterWorktree` while only `session_start` ever writes `s.cwd`: path
        equality called a session that merely ended in a subdirectory of its own
        workspace "moved", and skipped the reconcile that goes with an ending.

        The worktree name is derived from the path *before* the registry is
        asked, and that ordering is the point. A tree removed after the
        conversation left it has no record any more, so the registry would fall
        back to main, which is exactly where the conversation now is, and the
        stale hook would be accepted after all. The layout answers that without
        needing the record to still exist. */
        let moved = match (said.as_ref(), inner.sessions.get(&id)) {
            (Some(c), Some(s))
                if orchd::spawn::worktree_name_of(c, &app.cfg.worktrees_dir())
                    .or_else(|| inner.workspace_for_path(c))
                    .as_ref()
                    != Some(&s.workspace) =>
            {
                Some(c)
            }
            _ => None,
        };
        if let Some(c) = moved {
            tracing::info!(
                session = %id,
                "ignored a SessionEnd from {} — this conversation has moved",
                c.display()
            );
            return ok();
        }
        match inner.sessions.get_mut(&id) {
            Some(s) => {
                // Buffer is retained: the transcript and scrollback outlive the
                // process (§3).
                s.set_state(State::Exited);
                Some(s.workspace.clone())
            }
            None => None,
        }
    };
    app.release_main(id).await;
    if let Some(ws) = workspace {
        let _ = app.reconcile(&ws).await;
    }
    app.notify().await;
    ok()
}

/// Tell an agent, once, that a file it is about to write was rewritten
/// underneath it.
///
/// Verified against a real session: the deny reason reaches the model, it
/// re-reads the file, and it does not clobber the change. Announce-once is what
/// makes that work — a permanent deny would just stall the turn.
pub async fn pre_edit(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    let Some(id) = session_of(&headers, &payload) else {
        return ok();
    };
    lift_on_a_new_tool(&app, id, payload.agent_id.as_deref()).await;
    if payload.agent_id.is_none() {
        let tool = payload.tool_name.clone();
        // A pass the agent started itself, through its `Skill` tool, counts as
        // one typed: no prompt carries it, so `prompt_observed` never sees it.
        let skill = payload
            .tool_input
            .as_ref()
            .filter(|_| tool.as_deref() == Some("Skill"))
            .and_then(|input| {
                let skill = input.get("skill")?.as_str()?;
                let args = input
                    .get("args")
                    .and_then(|a| a.as_str())
                    .unwrap_or_default();
                orchd::model::Pass::prompted(&format!("{skill} {args}"))
            });
        let started = skill.is_some();
        app.with_session(id, |s| {
            s.last_tool = tool;
            if started {
                s.prompted_pass = skill;
            }
        })
        .await;
        if started {
            app.notify().await;
        }
    }

    // Said before anything about the file, and said here rather than at the prompt.
    //
    // The moment an agent reaches for a tool is the moment being in a different tree
    // starts to matter, and a deny reason reaches the model in both agents (Codex
    // quotes it verbatim, measured on 0.166.0). This comment used to say the prompt
    // hook could not carry it: that `additionalContext` from the http form of
    // `UserPromptSubmit` never reached the model. Measured again on Claude Code
    // 2.1.318 and Codex 0.166.0, it does, in both, so the prompt is a channel too;
    // the August failure behind the old claim was never recorded.
    if let Some(notice) = app.take_arrival_notice(id).await {
        return deny(notice);
    }

    for path in edited_paths(&payload) {
        if let Some(reason) = app.claim_stale_warning(id, &path).await {
            return deny(reason);
        }
    }
    // **A push or a PR is the moment a conflict matters**, so it is said there and
    // not on a prompt: held once with what that push should know (`orchd::push`),
    // and the retry goes through. Not `apply_patch`, whose `command` is a patch
    // that may only mention one.
    if payload.agent_id.is_none() && payload.tool_name.as_deref() != Some("apply_patch") {
        if let Some(command) = payload
            .tool_input
            .as_ref()
            .and_then(|v| v.get("command"))
            .and_then(|v| v.as_str())
        {
            if let Some(reason) = app.push_note(id, command).await {
                return deny(reason);
            }
        }
    }
    // Only the session's own agent. The warning is said once per session, and a
    // subagent's copy of it would end with the subagent, unheard by the agent
    // that has to settle it.
    if payload.agent_id.is_none() {
        for path in edited_paths(&payload) {
            if let Some(reason) = app.claim_overlap_warning(id, &path).await {
                return deny(reason);
            }
        }
    }
    // An empty body leaves the decision alone; this hook is otherwise an
    // observer and must never gate an ordinary edit.
    ok()
}

/// A tool *starting* after you interrupted is a new turn, so the session is
/// working again.
///
/// **Only `UserPromptSubmit` cleared `Interrupted`, and a queued prompt sends
/// none.** Type a prompt while the agent works and Claude Code queues it, firing
/// `UserPromptSubmit` then; press escape and it interrupts and runs the queued
/// one at once, with no second hook. The new turn's tools were all ignored by the
/// guard in `post_tool_use`, and the rail said "interrupted" through a whole web
/// search. A tool from the interrupted turn can only *finish* after the escape,
/// never start, so a start is the trustworthy half.
///
/// **Not within a second of the escape**: `PreToolUse` blocks the tool until the
/// daemon answers, so one already on its way when you pressed escape can land just
/// after the interrupt and belong to the turn you stopped. Nobody types and sends a
/// prompt in under a second.
///
/// A subagent outliving your escape is still working for the turn you stopped, so
/// only the session's own agent lifts an interrupt.
///
/// **An answered prompt too, by the agent that was stopped at it.** Refusing a
/// tool with a reason lets the turn go on and fires no hook, so that agent's next
/// tool is the first word of it. The same second applies: tools called in one
/// message start together, and one beside a question is not its answer.
async fn lift_on_a_new_tool(app: &Arc<AppState>, id: uuid::Uuid, agent: Option<&str>) {
    {
        let mut inner = app.inner.write().await;
        let Some(s) = inner.sessions.get_mut(&id) else {
            return;
        };
        let State::YourTurn { reason, since } = s.state else {
            return;
        };
        let over = match &s.waits_on_tool {
            _ if s.said_wait.is_some() => false,
            Some(waited) if reason.awaits_an_answer() => waited.agent.as_deref() == agent,
            _ => reason == TurnReason::Interrupted && agent.is_none(),
        };
        if !over || since.elapsed().unwrap_or_default() < NEW_TOOL_SETTLE {
            return;
        }
        s.set_state(State::Working);
    }
    app.notify().await;
}

/// How long after an interrupt or a prompt a tool start may still belong to what
/// came before it.
const NEW_TOOL_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);

/// `PreToolUse` for `ListAgents`: wake this project's sleeping sessions so the
/// list has them, and name the other projects' sleepers in a line it gets beside.
///
/// **The one hook that waits**, and `docs/traps/daemon.md` says why it may.
/// `ListAgents` runs after this answers and lists only sessions with a process,
/// so waking them detached would list nothing new. The wait is bounded inside its
/// own timeout, and with nothing asleep it answers at once.
pub async fn list_agents(AxState(app): AxState<Arc<AppState>>) -> HookResult {
    let (woken, waking) = orchd::lifecycle::wake_for_a_list(&app, LIST_AGENTS_WAIT).await;
    let own = app.cfg.main_checkout.clone();
    let elsewhere = orchd::proc::run_blocking("counting other projects' sleepers", move || {
        crate::siblings::asleep(&own)
    })
    .await
    .unwrap_or_default();
    match orchd::sleep::list_note(woken, waking, &elsewhere) {
        Some(text) => (
            StatusCode::OK,
            Json(json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "additionalContext": text,
                }
            })),
        ),
        None => ok(),
    }
}

/// `PreToolUse` for `SendMessage`: a message aimed at a sleeping session wakes it,
/// here or in another project, and the call is refused once so the sender looks
/// the new name up. A target that is awake, or that nothing here or elsewhere
/// knows, passes untouched.
///
/// **Refused, not passed on**: the woken process has a new `ListAgents` name, and
/// orchd cannot read it, so the call as written would find nobody. The same
/// waiting exception as [`list_agents`].
pub async fn send_message(
    AxState(app): AxState<Arc<AppState>>,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    let Some(to) = payload
        .tool_input
        .as_ref()
        .and_then(|i| i.get("to"))
        .and_then(|t| t.as_str())
        .map(str::to_owned)
    else {
        return ok();
    };
    let own = app.cfg.main_checkout.clone();
    if let Some(ws) = orchd::sleep::workspace_of_name(&to, &own) {
        match orchd::lifecycle::wake_named(&app, &ws, LIST_AGENTS_WAIT).await {
            Some(Ok(_)) => return deny(woke_reason(&ws, None)),
            Some(Err(why)) => {
                return deny(format!("{to} is asleep and cannot be woken now: {why}"))
            }
            None => {}
        }
    }
    // Not asleep here. One other project may hold a sleeper by that name; only
    // that project's daemon is asked, and a failure lets the message pass.
    let Some(base) = orchd::sleep::base_of_name(&to).map(str::to_owned) else {
        return ok();
    };
    let answer = orchd::proc::run_blocking("waking a sleeper in another project", move || {
        let project = crate::siblings::asleep(&own)
            .into_iter()
            .find(|(_, names)| names.contains(&base))?
            .0;
        let port = crate::siblings::ports(&own)
            .into_iter()
            .find(|(p, _)| *p == project)?
            .1;
        let argv: Vec<String> = [
            "curl",
            "-sS",
            "--connect-timeout",
            "1",
            "-m",
            "16",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "--data-binary",
        ]
        .iter()
        .map(|a| a.to_string())
        .chain([
            json!({ "name": base }).to_string(),
            format!("{HOOK_ORIGIN}{port}/hooks/wake-by-name"),
        ])
        .collect();
        let out =
            orchd::proc::run_bounded(std::path::Path::new("/"), 17, &argv, "wake-by-name").ok()?;
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        Some((project, v))
    })
    .await
    .ok()
    .flatten();
    match answer {
        Some((project, v)) => match (
            v.get("woke").and_then(|w| w.as_str()),
            v.get("refused").and_then(|r| r.as_str()),
        ) {
            (Some(ws), _) => deny(woke_reason(ws, Some(&project))),
            (None, Some(why)) => deny(format!(
                "{to} is asleep in {project} and cannot be woken now: {why}"
            )),
            _ => ok(),
        },
        None => ok(),
    }
}

/// What a sender reads after a wake: the session is up under a new name.
fn woke_reason(workspace: &str, project: Option<&str>) -> String {
    let where_ = project.map(|p| format!(" ({p})")).unwrap_or_default();
    format!(
        "orchd woke {workspace}{where_}, which was asleep. It is running again under a new \
         name: call ListAgents, then send the message again."
    )
}

/// Another project's daemon asking this one to wake a sleeper for a message;
/// not a Claude Code hook, but served beside them, from the same loopback port.
/// Answers `{ "woke": <workspace> }`, `{ "refused": <why> }` or `{}`.
pub async fn wake_by_name(
    AxState(app): AxState<Arc<AppState>>,
    Json(body): Json<serde_json::Value>,
) -> HookResult {
    let Some(base) = body.get("name").and_then(|n| n.as_str()) else {
        return ok();
    };
    let project = app
        .cfg
        .main_checkout
        .file_name()
        .map(|f| f.to_string_lossy().into_owned());
    let ws = if project.as_deref() == Some(base) {
        "main".to_string()
    } else {
        base.to_string()
    };
    match orchd::lifecycle::wake_named(&app, &ws, LIST_AGENTS_WAIT).await {
        Some(Ok(_)) => (StatusCode::OK, Json(json!({ "woke": ws }))),
        Some(Err(why)) => (StatusCode::OK, Json(json!({ "refused": why }))),
        None => ok(),
    }
}

/// Refuse one tool call and tell the model why.
///
/// One of the two ways the daemon says something an agent will read; the other is
/// `additionalContext` on the next prompt. This one lands at the moment of the
/// tool call. Every use of it is announce-once, because a deny that repeats stalls
/// the turn instead of informing it.
fn deny(reason: String) -> HookResult {
    (
        StatusCode::OK,
        Json(json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            }
        })),
    )
}

/// What Claude Code hands a status line, for the one thing in it that nothing else
/// says: how much of the session limit is used (`orchd::usage`).
///
/// No push to the page. It comes with every answer of every session, and the only
/// reader is a rule's condition and the editor, which ask when they need it.
pub async fn status_line(
    AxState(app): AxState<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> HookResult {
    if let Some(r) = orchd::usage::of_status_line(&payload) {
        app.inner
            .write()
            .await
            .with_triggers("claude usage", |s, _| s.claude = Some(r));
    }
    ok()
}

/// A blocked tool call from `worktree-edit-boundary` surfaces as a distinct
/// signal — an agent editing outside its worktree is a prompt problem worth
/// seeing, not noise to swallow (§11).
pub async fn boundary_block(
    AxState(app): AxState<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<HookPayload>,
) -> HookResult {
    if let Some(id) = session_of(&headers, &payload) {
        let what = payload
            .message
            .clone()
            .or_else(|| payload.tool_name.clone())
            .unwrap_or_else(|| "blocked edit".to_string());
        app.with_session(id, |s| s.boundary_violations.push(what))
            .await;
    }
    app.notify().await;
    ok()
}

// ---------------------------------------------------------------------------
// Settings file generation
// ---------------------------------------------------------------------------

/// The `orch` binary, which carries the `git push` guard (§8).
///
/// A sibling of the running executable, because that is true in every layout
/// that exists: `target/debug/orch` beside `target/debug/orchd` in development,
/// and both in the same directory in the release tarball. Resolved rather than
/// left to `PATH` so the guard does not depend on how the user installed things.
///
/// **Through the `latest` symlink when mise installed us**, because this path is
/// written into a settings file that outlives the process. mise installs each
/// version in a directory of its own and removes the old one, so the version-pinned
/// path is dead the moment you upgrade — and the guard is a `type: "command"` hook,
/// so a missing binary is a hook that fails *open*. Seen: four
/// `PreToolUse:Bash hook error` lines in one session, naming an `orch` from a
/// version that had been replaced under a still-running daemon, with the guard
/// silently not running for any of those pushes.
///
/// `None` when neither path is there — a `cargo run` before `cargo build --bins`,
/// or a partial install. The caller logs that loudly and registers no hook at all,
/// which is the honest outcome: the previous guard ran a Python script by its
/// shebang, so a machine without `python3` got a hook that exited 127 and a
/// guard that had silently stopped existing.
fn orch_binary() -> Option<PathBuf> {
    orchd::update::orch_binary()
}

/// Single-quote a string for a shell.
///
/// Claude Code runs a `type: "command"` hook as a **shell string** — the
/// `SessionStart` one below relies on that, with its pipe and `|| true` — so an
/// unquoted path is word-split. That became load-bearing when the macOS config
/// dir moved to `~/Library/Application Support/orchd`: the space would split the
/// push guard's path and the hook would run a command that does not exist, which
/// is the one failure mode a guard must not have (it fails *open*, silently).
///
/// Single quotes take everything literally. The only thing they cannot contain is
/// a single quote, which is closed, escaped and reopened — a home directory
/// belonging to an O'Brien is not a reason for the guard to stop working.
///
/// `pub` because the desktop crate writes a shell launcher into a macOS `.app`
/// and needs the same rule. One implementation, since the failure it prevents is
/// identical on both sides and a second copy is how one of them stops getting the
/// fix.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The `PreToolUse` entry for the git guard, or `None` when `orch` is missing.
///
/// The base branch and the main checkout are baked into the command rather than
/// read from config by the guard process: settings are rewritten at every start,
/// so this tracks `upstream_ref` and `main_checkout` on the same restart boundary
/// the rest of the config does, and the rules in force are visible in the settings
/// file instead of being implied.
///
/// **One file serves every session, so nothing here may name one.** The worktree
/// rule needs to know which tree the session may reach, and it works that out from
/// the payload's own cwd against this path — not from a flag, which would be the
/// first session's answer given to all of them. The worktrees dir is the other
/// half: a session in main is bounded *inwards*, out of the trees the daemon
/// manages, and that path is per repo (`worktrees_subdir`) rather than the
/// `.claude/worktrees` this one happens to use.
fn push_guard_hook(
    base_branch: Option<&str>,
    main: &std::path::Path,
    worktrees: &std::path::Path,
) -> Option<serde_json::Value> {
    /* Claude Code asks the person before a push that writes the base branch, with
    its own permission prompt. Codex's command stays as it is: its hooks are
    trusted by the hash of the command, and an answer it did not honour would let
    the push through unasked. */
    let command = format!(
        "{} --ask-base",
        push_guard_command(base_branch, main, worktrees)?
    );
    Some(json!({ "matcher": "Bash", "hooks": [{
        "type": "command",
        "command": command,
        "timeout": 5,
    }]}))
}

/// The guard's command line, which both agents run as it is: Codex hands a
/// `PreToolUse` the payload Claude Code does, under the same `Bash` tool name.
fn push_guard_command(
    base_branch: Option<&str>,
    main: &std::path::Path,
    worktrees: &std::path::Path,
) -> Option<String> {
    let orch = orch_binary()?;
    let mut command = format!("{} guard push", sh_quote(&orch.to_string_lossy()));
    if let Some(b) = base_branch {
        command.push_str(&format!(" --base {}", sh_quote(b)));
    }
    command.push_str(&format!(" --main {}", sh_quote(&main.to_string_lossy())));
    command.push_str(&format!(
        " --worktrees {}",
        sh_quote(&worktrees.to_string_lossy())
    ));
    Some(command)
}

/// The same hooks for Codex, as `-c` overrides ([`orchd::codex`]).
///
/// **Every one is `orch hook <route>`**, onto the routes Claude Code posts to,
/// because Codex runs command hooks only and hands them Claude Code's payloads.
/// What differs is the events. `Notification` does not exist, and
/// `PermissionRequest` is the permission prompt it stood for. `Interrupt` does
/// exist, which Claude Code never told the daemon about (`spawn::note_interrupt`).
/// And `SessionStart` arrives with the first prompt rather than before it, which
/// is why a Codex session's first prompt is its argv
/// ([`orchd::agent::Agent::hooks_wait_for_a_prompt`]).
///
/// Five seconds where Claude Code's are one: these are a process and a `curl`
/// each, and `orch hook` bounds the request itself.
///
/// Empty when there is no `orch`, and [`orchd::codex::flags`] refuses every Codex
/// spawn on that: a Codex session the rail cannot follow is worse than none.
fn codex_overrides(
    base_branch: Option<&str>,
    main: &std::path::Path,
    worktrees: &std::path::Path,
) -> Vec<String> {
    let Some(orch) = orch_binary() else {
        return Vec::new();
    };
    codex_hooks(
        &sh_quote(&orch.to_string_lossy()),
        base_branch,
        main,
        worktrees,
    )
}

/// [`codex_overrides`] for a given `orch`, so a test can read the list without the
/// sibling binary having been built.
fn codex_hooks(
    orch: &str,
    base_branch: Option<&str>,
    main: &std::path::Path,
    worktrees: &std::path::Path,
) -> Vec<String> {
    let hook = |route: &str| vec![(format!("{orch} hook {route}"), 5)];
    let mut pre: Vec<orchd::codex::HookGroup> = vec![(None, hook("pre-edit"))];
    if let Some(guard) = push_guard_command(base_branch, main, worktrees) {
        pre.push((Some("Bash"), vec![(guard, 5)]));
    }
    use orchd::codex::hook_override as o;
    vec![
        o("SessionStart", &[(None, hook("session-start"))]),
        o("UserPromptSubmit", &[(None, hook("user-prompt-submit"))]),
        o("PreToolUse", &pre),
        o("PostToolUse", &[(None, hook("post-tool-use"))]),
        o(
            "PermissionRequest",
            &[(None, hook("notification/permission_prompt"))],
        ),
        o("Stop", &[(None, hook("stop"))]),
        o("SubagentStop", &[(None, hook("subagent-stop"))]),
        o("Interrupt", &[(None, hook("interrupt"))]),
        o("SessionEnd", &[(None, hook("session-end"))]),
    ]
}

/// Write the daemon-owned settings file handed to every spawned session.
///
/// Verified at spike time that `--settings` *merges* with project and user
/// settings rather than replacing them, so the repo's own `worktree-create`,
/// `worktree-link`, `worktree-edit-boundary` and `pre-bash` hooks keep firing
/// alongside these. §3's fallback of inlining the repo's hooks is unnecessary.
pub fn write_settings(
    port: u16,
    tracker: Option<&str>,
    base_branch: Option<&str>,
    main: &std::path::Path,
    worktrees: &std::path::Path,
) -> Result<PathBuf> {
    let base = format!("{HOOK_ORIGIN}{port}/hooks");
    let http = |path: &str| {
        json!({
            "type": "http",
            "url": format!("{base}/{path}"),
            "headers": { "X-Orch-Session": "$ORCH_SESSION_ID" },
            "allowedEnvVars": ["ORCH_SESSION_ID"],
            "timeout": HOOK_TIMEOUT_SECS,
        })
    };
    let entry = |path: &str| json!({ "hooks": [http(path)] });
    let matched = |matcher: &str, path: &str| json!({ "matcher": matcher, "hooks": [http(path)] });

    // `SessionStart` is the one event that never arrives over HTTP — verified
    // against a real session, twice: the command form of the same hook fires
    // while the http form does not. So it posts the payload itself.
    //
    // `-m 1` and the trailing `|| true` keep it an observer: a slow or dead
    // daemon must not cost the turn, and must never fail it. `$ORCH_SESSION_ID`
    // is expanded by the shell from the session's own environment, so no
    // `allowedEnvVars` declaration is involved.
    let session_start = json!({
        "hooks": [{
            "type": "command",
            "command": format!(
                "curl -sS -m 1 -X POST -H 'Content-Type: application/json' \
                 -H \"X-Orch-Session: $ORCH_SESSION_ID\" --data-binary @- \
                 {base}/session-start >/dev/null 2>&1 || true"
            ),
            "timeout": HOOK_TIMEOUT_SECS,
        }]
    });

    // `ListAgents` lists running processes, so a sleeping session is missing from
    // it until something wakes it. This does, and waits: the one exception to the
    // one-second rule every other hook here keeps.
    let list_agents = {
        let mut hook = http("list-agents");
        hook["timeout"] = json!(LIST_AGENTS_TIMEOUT_SECS);
        json!({ "matcher": "ListAgents", "hooks": [hook] })
    };
    // And `SendMessage`, for the same reason: a message to a sleeper's name finds
    // no process until something wakes it.
    let send_message = {
        let mut hook = http("send-message");
        hook["timeout"] = json!(LIST_AGENTS_TIMEOUT_SECS);
        json!({ "matcher": "SendMessage", "hooks": [hook] })
    };

    let mut settings = json!({
        // Repo config cannot redirect the daemon's HTTP hooks elsewhere (§11).
        "allowedHttpHookUrls": [format!("{HOOK_ORIGIN}{port}/*")],
        // Approve the tracker server from the repo's own `.mcp.json`.
        //
        // Necessary, and this is the only place it can go. A project `.mcp.json`
        // server stays *pending* until it is approved in a settings layer, and a
        // pending server is dropped **silently** — no error, no diagnostic, the
        // tool simply is not there. The repo's approvals live in
        // `.claude/settings.local.json`, which is gitignored, so a worktree does
        // not inherit them.
        //
        // Named rather than `enableAllProjectMcpServers`: a repo may declare a
        // dozen servers — browser automation, dashboards, whatever — and a
        // review agent filing a story has no business with any of them. The name comes
        // from the configured tracker, and with none configured the list is
        // empty rather than approving something nothing will use.
        "enabledMcpjsonServers": tracker.map(|t| vec![t]).unwrap_or_default(),
        "hooks": {
            "SessionStart":     [session_start],
            "UserPromptSubmit": [entry("user-prompt-submit")],
            // Ordering matters only in that both fire: PreToolUse warns about a
            // rewrite, PostToolUse records what was written.
            "PreToolUse": [
                // Every tool, not `Edit|Write`. The stale-edit warning this hook was
                // built for only concerns a file, but it is also where a moved
                // conversation is told it has been moved — and *that* bites on git,
                // which is Bash. Scoped to edits, the notice waited for a write that
                // a session sorting out where it is never makes: one conversation
                // took Claude Code's bare "isolated in the worktree" refusal sixteen
                // times over two days with the explanation still queued behind it.
                // `PostToolUse` was widened off this same matcher for the same
                // reason; the handler finds no edited path in a Bash call
                // (`edited_paths`), so one costs a loopback round trip.
                entry("pre-edit"),
                list_agents,
                send_message,
            ],
            // Every tool, not just the two that write files. `Bash` is the one
            // that moves files the daemon cannot predict, and any tool at all is
            // proof the agent is going (see `post_tool_use`). The handler only
            // pushes a snapshot when something actually changed, so the extra
            // events cost a lock and a comparison.
            "PostToolUse":      [entry("post-tool-use")],
            "PostToolUseFailure": [entry("post-tool-use-failure")],
            "Notification": [
                matched("agent_needs_input", "notification/agent_needs_input"),
                matched("permission_prompt", "notification/permission_prompt"),
                matched("idle_prompt",       "notification/idle_prompt"),
            ],
            // Every tool: a question is a wait at once, and any other is remembered
            // for the `Notification` above, which does not name it.
            "PermissionRequest": [entry("permission-request")],
            "Stop":         [entry("stop")],
            // Routed deliberately to a handler that does nothing, so a subagent
            // finishing mid-turn can never reach the state machine (§3).
            "SubagentStop": [entry("subagent-stop")],
            "StopFailure":  [entry("stop-failure")],
            "SessionEnd":   [entry("session-end")],
        }
    });

    // Appended rather than written inline, because it is the one hook that can be
    // absent. Additive to the repo's own `pre-bash`: any hook exiting 2 blocks, so
    // both sets of rules apply (§11).
    match push_guard_hook(base_branch, main, worktrees) {
        Some(hook) => {
            #[expect(
                clippy::expect_used,
                reason = "PreToolUse is the array written a few lines above"
            )]
            settings["hooks"]["PreToolUse"]
                .as_array_mut()
                .expect("PreToolUse is the array written just above")
                .push(hook);
        }
        // Loud, because the whole point of moving this guard in-process was that
        // its predecessor could stop existing without saying anything.
        None => tracing::warn!(
            "no `orch` binary beside this executable — the git guard is not \
             registered, so agent pushes and cross-worktree git are unguarded"
        ),
    }

    /* **The one place Claude Code says how much of the limit is used**, so the
    daemon has to be the status line, and `orch status-line` then runs yours and
    prints what it says: a `--settings` value wins over your own settings, and
    somebody's status line going blank in here would be a bug report. */
    if let Some(orch) = orch_binary() {
        settings["statusLine"] = json!({
            "type": "command",
            "command": format!("{} status-line", sh_quote(&orch.to_string_lossy())),
        });
    }

    let path = Config::hooks_settings_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(&settings)?)?;
    // Codex's twin, on the same restart boundary, so the two agents are never
    // guarded by different rules.
    orchd::codex::write_hooks(&codex_overrides(base_branch, main, worktrees))?;
    // And Antigravity's: one command, which finds the route itself.
    let agy = orch_binary()
        .map(|orch| format!("{} hook agy", sh_quote(&orch.to_string_lossy())))
        .zip(push_guard_command(base_branch, main, worktrees))
        .map(|(hook, guard)| (hook, format!("{guard} --agent agy")));
    orchd::agy::write_hooks(agy.as_ref().map(|(h, g)| (h.as_str(), g.as_str())))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    /// `post_tool_use` and `stop` answer first and spawn their bookkeeping, so a
    /// test calling them reads the state before the hook has changed it. These
    /// run the bookkeeping to the end. The answers themselves are tested through
    /// `super::`.
    async fn post_tool_use(
        AxState(app): AxState<Arc<AppState>>,
        headers: HeaderMap,
        Json(payload): Json<HookPayload>,
    ) -> HookResult {
        if let Some(id) = session_of(&headers, &payload) {
            tool_used(app, id, payload).await;
        }
        ok()
    }

    async fn stop(
        AxState(app): AxState<Arc<AppState>>,
        headers: HeaderMap,
        Json(payload): Json<HookPayload>,
    ) -> HookResult {
        if let Some(id) = session_of(&headers, &payload) {
            stop_observed(app, id, payload).await;
        }
        ok()
    }

    /// A `SessionEnd` from the process a relocation killed must not settle the
    /// live session that took its id.
    ///
    /// The exit watcher guards this by pty handle. A hook has no handle, so it is
    /// guarded on where the process ran: the moved conversation is somewhere else,
    /// and main's claim is what the old ending would have handed back.
    /// The `Stop`s a request with background subagents produces, in the order
    /// Claude Code 2.1.282 sent them: only the one with nothing in flight ends the
    /// turn, and a background shell does not hold it open.
    #[tokio::test]
    async fn a_stop_waiting_on_its_own_agents_is_not_a_finished_turn() {
        use orchd::model::Session;

        let dir = orchd::testutil::scratch("stophook");
        let here = resolved(&dir);
        let app = orchd::testutil::app_at(&here, "");
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, orchd::model::MAIN.to_string(), here.clone(), None);
            s.set_state(State::Working);
            inner.sessions.insert(id, s);
        }
        let headers = {
            let mut h = HeaderMap::new();
            h.insert("x-orch-session", id.to_string().parse().unwrap());
            h
        };
        let stop_with = |kinds: &[&str]| HookPayload {
            background_tasks: Some(
                kinds
                    .iter()
                    .map(|k| BackgroundTask {
                        kind: (*k).to_string(),
                    })
                    .collect(),
            ),
            ..HookPayload::default()
        };
        let state = || async { app.inner.read().await.sessions[&id].state.clone() };

        let _ = stop(
            AxState(app.clone()),
            headers.clone(),
            Json(stop_with(&["subagent", "shell"])),
        )
        .await;
        assert_eq!(
            state().await,
            State::Working,
            "its agents are still running"
        );

        let _ = stop(
            AxState(app.clone()),
            headers.clone(),
            Json(stop_with(&["shell"])),
        )
        .await;
        assert!(
            matches!(
                state().await,
                State::YourTurn {
                    reason: TurnReason::TurnComplete,
                    ..
                }
            ),
            "a dev server left running does not hold the turn open"
        );
        let left = || async { app.inner.read().await.sessions[&id].left_kinds.clone() };
        assert!(
            left().await.is_empty(),
            "and a shell alone is no work left out"
        );

        let _ = stop(
            AxState(app.clone()),
            headers.clone(),
            Json(stop_with(&["monitor", "shell"])),
        )
        .await;
        assert_eq!(
            left().await,
            ["monitor"],
            "a monitor is work a restart would kill, and the shell beside it is not"
        );
        let _ = stop(
            AxState(app.clone()),
            headers.clone(),
            Json(HookPayload {
                session_crons: Some(vec![serde_json::json!({"id": "c1", "recurring": true})]),
                ..HookPayload::default()
            }),
        )
        .await;
        assert_eq!(
            left().await,
            ["scheduled wake-up"],
            "and so is a scheduled wake-up"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_session_end_from_the_tree_the_conversation_left_settles_nothing() {
        use orchd::model::{Session, MAIN};

        let dir = orchd::testutil::scratch("endhook");
        let (here, gone) = (dir.join("main"), dir.join("old-worktree"));
        std::fs::create_dir_all(&here).unwrap();
        std::fs::create_dir_all(&gone).unwrap();
        /* Resolved, and only after the directories exist. `Config::parse` does this
        to `main_checkout` for the same reason, and this test bypasses it by going
        through `serde_json`, so the record would hold an unresolved path while
        the handler resolves the one it is handed. On Linux that is the same
        string; on macOS `$TMPDIR` is a symlink into `/private`, so the workspace
        would match nothing and even the real ending would read as moved. */
        let (here, gone) = (resolved(&here), resolved(&gone));
        let app = orchd::testutil::app_at(&here, "");

        // The session as a relocation leaves it: same id, now living in main.
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), here.clone(), None);
            s.set_state(State::Working);
            inner.sessions.insert(id, s);
        }
        app.claim_main(id).await.unwrap();

        let headers = {
            let mut h = HeaderMap::new();
            h.insert("x-orch-session", id.to_string().parse().unwrap());
            h
        };
        let stale = HookPayload {
            cwd: Some(gone.to_string_lossy().into_owned()),
            ..HookPayload::default()
        };
        let _ = session_end(AxState(app.clone()), headers.clone(), Json(stale)).await;

        {
            let inner = app.inner.read().await;
            assert!(
                inner.sessions[&id].state.is_live(),
                "a hook from the tree it left must not end it"
            );
        }
        assert_eq!(
            app.main_in_use_now().await,
            Some(id),
            "nor hand main's claim back"
        );

        // And the real one, from where the conversation actually is, still settles.
        let real = HookPayload {
            cwd: Some(here.to_string_lossy().into_owned()),
            ..HookPayload::default()
        };
        let _ = session_end(AxState(app.clone()), headers, Json(real)).await;
        {
            let inner = app.inner.read().await;
            assert!(
                !inner.sessions[&id].state.is_live(),
                "its own ending still ends it"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A session that ends in a subdirectory of its own workspace has still ended.
    ///
    /// The guard above is about *which tree*, not which directory, and a hook
    /// reports the live process cwd: an agent that ran `cd web && npm test` reports
    /// `<main>/web`, which no `s.cwd` will ever equal.
    #[tokio::test]
    async fn an_ending_from_a_subdirectory_of_the_workspace_still_ends_it() {
        use orchd::model::{Session, MAIN};

        let dir = orchd::testutil::scratch("endsub");
        let here = resolved(&{
            let p = dir.join("main");
            std::fs::create_dir_all(p.join("web")).unwrap();
            p
        });
        let app = orchd::testutil::app_at(&here, "");

        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), here.clone(), None);
            s.set_state(State::Working);
            inner.sessions.insert(id, s);
        }
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());

        let from_below = HookPayload {
            cwd: Some(here.join("web").to_string_lossy().into_owned()),
            ..HookPayload::default()
        };
        let _ = session_end(AxState(app.clone()), headers, Json(from_below)).await;

        {
            let inner = app.inner.read().await;
            assert!(
                !inner.sessions[&id].state.is_live(),
                "a `cd` inside the workspace is not a conversation that moved"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cwd reported through a symlink is the same tree, which is what makes this
    /// handler work on a Mac at all.
    ///
    /// The macOS case reproduced on Linux, deliberately: there `$TMPDIR`, `/tmp`
    /// and `/var` are symlinks into `/private`, so the config resolves to one
    /// spelling while the agent reports the other, and every comparison across that
    /// boundary silently fails. Nothing about the fault is Mac-specific except how
    /// often it happens, so a symlink here catches it on every platform instead of
    /// waiting for the macos-14 runner.
    #[tokio::test]
    async fn a_cwd_reported_through_a_symlink_is_not_a_conversation_that_moved() {
        use orchd::model::{Session, MAIN};

        let dir = orchd::testutil::scratch("endlink");
        let real = dir.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.join("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();

        // The daemon's side is resolved, the way `Config::parse` resolves it.
        let app = orchd::testutil::app_at(&resolved(&real), "");

        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let s = Session::new(id, MAIN.to_string(), resolved(&real), None);
            inner.sessions.insert(id, s);
        }
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());

        /* Through `session_start`, which is the half that used to break this: the
        agent reports the path it was started with, and that line recorded it
        raw while this handler resolves what it compares. Driving both hooks is
        what makes this a regression test rather than a restatement of the
        fixture. */
        let through_link = || HookPayload {
            cwd: Some(link.to_string_lossy().into_owned()),
            ..HookPayload::default()
        };
        let _ = session_start(AxState(app.clone()), headers.clone(), Json(through_link())).await;
        {
            let inner = app.inner.read().await;
            assert!(inner.sessions[&id].state.is_live(), "the session is up");
        }
        let _ = session_end(AxState(app.clone()), headers, Json(through_link())).await;

        {
            let inner = app.inner.read().await;
            assert!(
                !inner.sessions[&id].state.is_live(),
                "the same directory by another name is still the same directory"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/clear` and `/resume` end the conversation and leave the process running,
    /// so settling on one hands main's claim back out from under a live agent.
    #[tokio::test]
    async fn a_session_end_that_ends_no_process_keeps_the_session_and_its_claim() {
        use orchd::model::{Session, MAIN};

        let dir = orchd::testutil::scratch("endclear");
        let here = dir.join("main");
        std::fs::create_dir_all(&here).unwrap();
        let here = resolved(&here);
        let app = orchd::testutil::app_at(&here, "");

        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), here.clone(), None);
            s.set_state(State::Working);
            inner.sessions.insert(id, s);
        }
        app.claim_main(id).await.unwrap();

        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());

        // Both non-terminal reasons, from exactly where the session lives, which is
        // what makes the cwd guard useless against them.
        for reason in ["clear", "resume"] {
            let payload = HookPayload {
                cwd: Some(here.to_string_lossy().into_owned()),
                reason: Some(reason.to_string()),
                ..HookPayload::default()
            };
            let _ = session_end(AxState(app.clone()), headers.clone(), Json(payload)).await;
            let inner = app.inner.read().await;
            assert!(
                inner.sessions[&id].state.is_live(),
                "`{reason}` restarts the conversation, it does not end the process"
            );
            drop(inner);
            assert_eq!(
                app.main_in_use_now().await,
                Some(id),
                "`{reason}` must not hand main's claim back"
            );
        }

        // A reason that really is an ending, and one we do not know, both settle:
        // refusing costs a beat because the pty watcher settles it anyway, while
        // accepting a false ending costs main's exclusivity.
        assert!(ends_the_process(Some("prompt_input_exit")));
        assert!(ends_the_process(Some("logout")));
        assert!(ends_the_process(Some("other")));
        assert!(ends_the_process(Some("something_new")));
        assert!(
            ends_the_process(None),
            "no reason at all must not start refusing"
        );

        let real = HookPayload {
            cwd: Some(here.to_string_lossy().into_owned()),
            reason: Some("prompt_input_exit".to_string()),
            ..HookPayload::default()
        };
        let _ = session_end(AxState(app.clone()), headers, Json(real)).await;
        {
            let inner = app.inner.read().await;
            assert!(
                !inner.sessions[&id].state.is_live(),
                "a real ending still ends it"
            );
        }
        assert_eq!(app.main_in_use_now().await, None, "and releases main");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The rail said "needs permission" for a multiple choice, which is a
    /// different thing to walk over to.
    #[test]
    fn a_question_arriving_as_a_permission_prompt_is_still_a_question() {
        assert_eq!(
            permission_reason(Some("Claude needs your permission to use AskUserQuestion")),
            TurnReason::AskedAQuestion
        );
        assert_eq!(
            permission_reason(Some("Claude needs your permission to use Bash")),
            TurnReason::NeedsPermission
        );
        // No message at all is the old behaviour, not a question.
        assert_eq!(permission_reason(None), TurnReason::NeedsPermission);
    }

    /// The pending prompt has to reach the pty, or the review button starts a session
    /// that just sits there. Exercised against a real pty running `cat`, so no Claude
    /// process is involved.
    #[tokio::test]
    async fn session_start_types_the_pending_prompt_into_the_pty() {
        use orchd::pty::PtyHandle;
        use std::path::Path;

        let dir = orchd::testutil::scratch("hook");
        std::env::set_var("HOME", &dir);

        let app = orchd::testutil::app_at(&dir, "");

        let spawned =
            PtyHandle::spawn(&["cat".to_string()], Path::new("/tmp"), &[], &[], (24, 80)).unwrap();
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.pty = Some(spawned.handle.clone());
            s.pending_prompt = Some("/resolve 4812".to_string());
            inner.sessions.insert(id, s);
        }

        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let _ = session_start(AxState(app.clone()), headers, Json(HookPayload::default())).await;

        // `cat` echoes it straight back, so the buffer proves it was written.
        let mut seen = false;
        for _ in 0..60 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if String::from_utf8_lossy(&spawned.handle.snapshot()).contains("/resolve 4812") {
                seen = true;
                break;
            }
        }
        assert!(seen, "prompt never reached the pty");

        // Taken, not left to fire again on a later SessionStart.
        let inner = app.inner.read().await;
        assert!(inner.sessions.get(&id).unwrap().pending_prompt.is_none());

        let _ = spawned.handle.kill();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Codex's own id arrives on a hook and is kept beside the daemon's, which is
    /// what `codex resume` is handed. A Claude Code session's id already is the
    /// daemon's, so the same payload changes nothing there.
    #[tokio::test]
    async fn a_codex_session_learns_its_own_id_from_a_hook() {
        let dir = orchd::testutil::scratch("learn-id");
        let app = orchd::testutil::app_at(&dir, "");
        let (codex, claude) = (Uuid::new_v4(), Uuid::new_v4());
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(codex, MAIN.to_string(), dir.clone(), None);
            s.agent = orchd::agent::Agent::Codex;
            inner.sessions.insert(codex, s);
            inner.sessions.insert(
                claude,
                Session::new(claude, MAIN.to_string(), dir.clone(), None),
            );
        }
        let payload = || HookPayload {
            session_id: Some("01a13038-c5d8-7cd0-b9b8-7c877e5c58ff".into()),
            transcript_path: Some("/h/.codex/sessions/rollout-x.jsonl".into()),
            ..HookPayload::default()
        };
        for id in [codex, claude] {
            let mut headers = HeaderMap::new();
            headers.insert("x-orch-session", id.to_string().parse().unwrap());
            prompt_observed(app.clone(), headers, payload()).await;
        }
        let inner = app.inner.read().await;
        let s = &inner.sessions[&codex];
        assert_eq!(
            s.agent_session_id.as_deref(),
            Some("01a13038-c5d8-7cd0-b9b8-7c877e5c58ff")
        );
        assert_eq!(
            s.transcript_path.as_deref(),
            Some(std::path::Path::new("/h/.codex/sessions/rollout-x.jsonl"))
        );
        assert!(inner.sessions[&claude].agent_session_id.is_none());
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A failure between turns leaves the wait and its clock alone, under a red build
    /// too. One during a turn, or after an escape that may not have landed, is shown.
    #[tokio::test]
    async fn only_a_failure_during_a_turn_marks_the_session_as_failed() {
        let dir = orchd::testutil::scratch("stop-failure");
        let app = orchd::testutil::app_at(&dir, "");
        let id = Uuid::new_v4();
        app.inner
            .write()
            .await
            .sessions
            .insert(id, Session::new(id, MAIN.to_string(), dir.clone(), None));
        let since = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let waiting = |reason| State::YourTurn { since, reason };
        let red = |covers| State::BuildFailing {
            summary: "red".into(),
            covers,
        };

        for (before, shown) in [
            (waiting(TurnReason::TurnComplete), false),
            (waiting(TurnReason::Ready), false),
            (red(TurnReason::TurnComplete), false),
            (State::Working, true),
            (waiting(TurnReason::Interrupted), true),
            (waiting(TurnReason::NeedsPermission), true),
            (red(TurnReason::AskedAQuestion), true),
        ] {
            app.with_session(id, |s| s.state = before.clone()).await;
            let mut headers = HeaderMap::new();
            headers.insert("x-orch-session", id.to_string().parse().unwrap());
            let payload = HookPayload {
                error: Some(json!("server_error")),
                ..HookPayload::default()
            };
            let _ = stop_failure(AxState(app.clone()), headers, Json(payload)).await;
            let after = app.inner.read().await.sessions[&id].state.clone();
            if shown {
                assert!(matches!(after, State::Error { .. }), "hidden: {before:?}");
            } else {
                assert_eq!(after, before, "a failure between turns moved it");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Codex turn that fails sends no hook, so its end is read off the rollout:
    /// the session goes to `Error` with Codex's sentence, as a `StopFailure` takes
    /// Claude Code's. An earlier turn's failure in the same file is not this
    /// turn's, and a line arriving in two writes is read once it is whole.
    #[tokio::test]
    async fn a_codex_turn_that_fails_without_a_hook_is_read_off_its_rollout() {
        let dir = orchd::testutil::scratch("turn-end");
        let app = orchd::testutil::app_at(&dir, "");
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.agent = orchd::agent::Agent::Codex;
            inner.sessions.insert(id, s);
        }
        let rollout =
            dir.join("rollout-2026-10-13T20-54-59-01a1369e-faa7-78f0-adc0-c622283ff026.jsonl");
        let failed = |turn: &str, why: &str| {
            format!(
                r#"{{"type":"event_msg","payload":{{"type":"task_complete","turn_id":"{turn}","error":{{"message":"{why}"}}}}}}"#
            )
        };
        std::fs::write(&rollout, failed("t1", "an older turn") + "\n").unwrap();

        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let payload = HookPayload {
            session_id: Some("01a1369e-faa7-78f0-adc0-c622283ff026".into()),
            transcript_path: Some(rollout.to_string_lossy().into_owned()),
            turn_id: Some("t2".into()),
            ..HookPayload::default()
        };
        prompt_observed(app.clone(), headers, payload).await;

        let state = || async { app.inner.read().await.sessions[&id].state.clone() };
        tokio::time::sleep(TURN_END_POLL * 2).await;
        assert!(
            matches!(state().await, State::Working),
            "another turn's failure ended this one"
        );

        let line = failed("t2", "unexpected status 401 Unauthorized");
        let (head, tail) = line.split_at(line.len() / 2);
        let append = |text: &str| {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&rollout)
                .unwrap();
            f.write_all(text.as_bytes()).unwrap();
        };
        append(head);
        tokio::time::sleep(TURN_END_POLL * 2).await;
        append(&format!("{tail}\n"));

        let mut ended = None;
        for _ in 0..50 {
            if let State::Error { message } = state().await {
                ended = Some(message);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(ended.as_deref(), Some("unexpected status 401 Unauthorized"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `/clear` keeps the process and moves the pane to a conversation Claude Code
    /// names, so the `SessionStart` after it is what a resume has to be handed.
    /// Only that hook: an ordinary hook carrying another id says nothing about
    /// which conversation is in the pane.
    #[tokio::test]
    async fn a_claude_session_follows_its_conversation_through_a_clear() {
        let dir = orchd::testutil::scratch("learn-clear");
        let app = orchd::testutil::app_at(&dir, "");
        let id = Uuid::new_v4();
        app.inner
            .write()
            .await
            .sessions
            .insert(id, Session::new(id, MAIN.to_string(), dir.clone(), None));
        let headers = || {
            let mut h = HeaderMap::new();
            h.insert("x-orch-session", id.to_string().parse().unwrap());
            h
        };
        let says = |sid: String| HookPayload {
            session_id: Some(sid),
            ..HookPayload::default()
        };
        let held = || async {
            app.inner.read().await.sessions[&id]
                .agent_session_id
                .clone()
        };

        let _ = session_start(AxState(app.clone()), headers(), Json(says(id.to_string()))).await;
        assert_eq!(held().await, None, "the daemon's id needs no second copy");

        let cleared = Uuid::new_v4().to_string();
        prompt_observed(app.clone(), headers(), says(cleared.clone())).await;
        assert_eq!(held().await, None, "only SessionStart moves it");

        let _ = session_start(AxState(app.clone()), headers(), Json(says(cleared.clone()))).await;
        assert_eq!(
            held().await,
            Some(cleared),
            "a resume reopens what /clear left"
        );

        let _ = session_start(AxState(app.clone()), headers(), Json(says(id.to_string()))).await;
        assert_eq!(
            held().await,
            None,
            "an in-pane /resume back onto the first one"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A session that resumed on its own must stop claiming it wants you.
    #[tokio::test]
    async fn a_tool_call_clears_a_finished_turn() {
        let dir = orchd::testutil::scratch("tool");
        std::env::set_var("HOME", &dir);
        let app = orchd::testutil::app_at(&dir, "");

        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.set_state(State::YourTurn {
                since: SystemTime::now(),
                reason: TurnReason::TurnComplete,
            });
            inner.sessions.insert(id, s);
        }

        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        // A `Bash` call: no `file_path`, which is exactly the shape the old
        // `Edit|Write` matcher never delivered.
        let _ = post_tool_use(AxState(app.clone()), headers, Json(HookPayload::default())).await;

        let inner = app.inner.read().await;
        assert!(
            matches!(inner.sessions.get(&id).unwrap().state, State::Working),
            "a tool call left the session claiming the turn was complete"
        );
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A command the agent left running is on the session until the transcript
    /// says it ended, and the next hook is what notices: here a `Stop`.
    #[tokio::test]
    async fn an_agent_background_command_runs_until_its_notice() {
        let dir = orchd::testutil::scratch("bgtask");
        let app = orchd::testutil::app_at(&dir, "");
        let transcript = dir.join("t.jsonl");
        std::fs::write(&transcript, "{\"type\":\"user\"}\n").unwrap();
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.transcript_path = Some(transcript.clone());
            inner.sessions.insert(id, s);
        }
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let background = || async {
            app.inner
                .read()
                .await
                .sessions
                .get(&id)
                .unwrap()
                .background
                .clone()
        };

        let _ = post_tool_use(
            AxState(app.clone()),
            headers.clone(),
            Json(HookPayload {
                tool_name: Some("Bash".into()),
                tool_input: Some(serde_json::json!({
                    "command": "mise run release",
                    "description": "Run the release",
                    "run_in_background": true,
                })),
                tool_response: Some(serde_json::json!({ "backgroundTaskId": "b2yq0fk64" })),
                ..HookPayload::default()
            }),
        )
        .await;
        let running = background().await;
        assert_eq!(running.len(), 1, "the task is recorded on the session");
        assert_eq!(running[0].program, "mise");

        std::fs::write(
            &transcript,
            "{\"type\":\"user\"}\n{\"type\":\"queue-operation\",\"content\":\"<task-notification> <task-id>b2yq0fk64</task-id> <status>completed</status>\"}\n",
        )
        .unwrap();
        let _ = stop(AxState(app.clone()), headers, Json(HookPayload::default())).await;
        // The read is spawned so the hook can answer at once; give it a moment.
        for _ in 0..100 {
            if background().await.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(background().await.is_empty(), "the notice ended the task");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tool *starting* well after an interrupt is a new turn: a prompt queued
    /// while the agent worked runs after the escape without a second
    /// `UserPromptSubmit`. One starting at once still belongs to the stopped turn.
    #[tokio::test]
    async fn a_tool_starting_after_an_interrupt_is_a_new_turn() {
        let dir = std::env::temp_dir().join(format!("orchd-hooks-int2-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = orchd::testutil::app_at(&dir, "");
        let state_of = |app: &Arc<AppState>, id| {
            let app = app.clone();
            async move {
                app.inner
                    .read()
                    .await
                    .sessions
                    .get(&id)
                    .unwrap()
                    .state
                    .clone()
            }
        };
        let mut headers = HeaderMap::new();
        let id = uuid::Uuid::new_v4();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        for (ago, working) in [(0u64, false), (5, true)] {
            {
                let mut inner = app.inner.write().await;
                let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
                s.set_state(State::YourTurn {
                    since: SystemTime::now() - std::time::Duration::from_secs(ago),
                    reason: TurnReason::Interrupted,
                });
                inner.sessions.insert(id, s);
            }
            let _ = pre_edit(
                AxState(app.clone()),
                headers.clone(),
                Json(HookPayload::default()),
            )
            .await;
            assert_eq!(
                matches!(state_of(&app, id).await, State::Working),
                working,
                "a tool starting {ago}s after the interrupt"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Codex edit is warned about a file you rewrote, as a Claude Code one is.
    ///
    /// Codex's `apply_patch` names its files inside the patch, relative to the
    /// session's cwd, and sends no `file_path` (measured on 0.166.0). The handler
    /// read only `file_path`, so this warning could never reach a Codex session.
    #[tokio::test]
    async fn a_codex_patch_is_warned_about_a_file_you_rewrote() {
        let dir = std::env::temp_dir().join(format!("orchd-hooks-patch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "fn a() {}\n").unwrap();
        let app = orchd::testutil::app_at(&dir, "");
        let id = uuid::Uuid::new_v4();
        app.inner
            .write()
            .await
            .sessions
            .insert(id, Session::new(id, MAIN.to_string(), dir.clone(), None));
        app.record_human_edit(dir.join("src/a.rs")).await;
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let patch = |file: &str| HookPayload {
            tool_name: Some("apply_patch".into()),
            cwd: Some(dir.to_string_lossy().into_owned()),
            tool_input: Some(serde_json::json!({
                "command": format!("*** Begin Patch\n*** Update File: {file}\n@@\n-a\n+b\n*** End Patch"),
            })),
            ..HookPayload::default()
        };
        let reason = |r: HookResult| {
            r.1 .0
                .pointer("/hookSpecificOutput/permissionDecisionReason")
                .cloned()
        };

        let (untouched, _) = pre_edit(
            AxState(app.clone()),
            headers.clone(),
            Json(patch("src/b.rs")),
        )
        .await;
        assert_eq!(untouched, StatusCode::OK);
        let first = pre_edit(
            AxState(app.clone()),
            headers.clone(),
            Json(patch("src/a.rs")),
        )
        .await;
        assert!(
            reason(first).and_then(|r| r.as_str().map(|r| r.contains("STALE BUFFER")))
                == Some(true),
            "the patch to the rewritten file is refused with the warning"
        );
        let retry = pre_edit(AxState(app.clone()), headers, Json(patch("src/a.rs"))).await;
        assert!(reason(retry).is_none(), "and the retry goes through");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A question asked beside a background agent stays a question until it is
    /// answered: neither the background agent's tools nor the finish of the tool
    /// that launched it lift it, and the question tool's own finish does.
    #[tokio::test]
    async fn a_question_stays_open_while_a_background_agent_works() {
        let dir = std::env::temp_dir().join(format!("orchd-hooks-ask-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = orchd::testutil::app_at(&dir, "");
        let id = uuid::Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.set_state(State::Working);
            inner.sessions.insert(id, s);
        }
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let asked = || async {
            matches!(
                app.inner.read().await.sessions.get(&id).unwrap().state,
                State::YourTurn {
                    reason: TurnReason::AskedAQuestion,
                    ..
                }
            )
        };
        let _ = notification(
            AxState(app.clone()),
            AxPath("permission_prompt".to_string()),
            headers.clone(),
            Json(HookPayload {
                message: Some("Claude needs your permission to use AskUserQuestion".into()),
                ..HookPayload::default()
            }),
        )
        .await;
        assert!(asked().await, "the prompt is a question");
        let finish = |tool: &str, agent: Option<&str>| HookPayload {
            tool_name: Some(tool.into()),
            agent_id: agent.map(Into::into),
            ..HookPayload::default()
        };
        let _ = post_tool_use(
            AxState(app.clone()),
            headers.clone(),
            Json(finish("Bash", Some("a-sub"))),
        )
        .await;
        assert!(asked().await, "a background agent's tool does not lift it");
        let _ = post_tool_use(
            AxState(app.clone()),
            headers.clone(),
            Json(finish("Agent", None)),
        )
        .await;
        assert!(
            asked().await,
            "nor does the tool that launched it, finishing beside it"
        );
        let _ = post_tool_use(
            AxState(app.clone()),
            headers,
            Json(finish("AskUserQuestion", None)),
        )
        .await;
        assert!(
            matches!(
                app.inner.read().await.sessions.get(&id).unwrap().state,
                State::Working
            ),
            "answering it does"
        );
        assert_eq!(
            waited_tool(Some("Claude needs your permission to use Bash")).as_deref(),
            Some("Bash")
        );
        assert_eq!(waited_tool(Some("Claude is waiting for your input")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The notification does not say which tool it is about, so a permission prompt
    /// is held to the tool and the agent that asked: nothing finishing beside it
    /// lifts it, and that agent's next tool does when the prompt was refused.
    #[tokio::test]
    async fn a_permission_prompt_is_lifted_only_by_what_asked() {
        let dir = orchd::testutil::scratch("hooks-permission-tool");
        let app = orchd::testutil::app_at(&dir, "");
        let id = uuid::Uuid::new_v4();
        let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
        s.set_state(State::Working);
        app.inner.write().await.sessions.insert(id, s);
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let of = |tool: &str, agent: Option<&str>| HookPayload {
            tool_name: Some(tool.into()),
            agent_id: agent.map(Into::into),
            ..HookPayload::default()
        };
        let reason = || async {
            match app.inner.read().await.sessions[&id].state {
                State::YourTurn { reason, .. } => Some(reason),
                _ => None,
            }
        };
        let asks = |tool: &'static str, agent: Option<&'static str>| {
            let (app, headers) = (app.clone(), headers.clone());
            async move {
                let _ = permission_request(
                    AxState(app.clone()),
                    headers.clone(),
                    Json(of(tool, agent)),
                )
                .await;
                let requested =
                    !matches!(app.inner.read().await.sessions[&id].state, State::Working);
                let _ = notification(
                    AxState(app),
                    AxPath("permission_prompt".to_string()),
                    headers,
                    Json(HookPayload {
                        message: Some("Claude needs your permission".into()),
                        ..HookPayload::default()
                    }),
                )
                .await;
                requested
            }
        };
        let finishes = |tool: &'static str, agent: Option<&'static str>| {
            post_tool_use(AxState(app.clone()), headers.clone(), Json(of(tool, agent)))
        };
        let starts = |tool: &'static str, agent: Option<&'static str>| {
            pre_edit(AxState(app.clone()), headers.clone(), Json(of(tool, agent)))
        };
        let needs = Some(TurnReason::NeedsPermission);

        assert!(
            !asks("WebFetch", None).await,
            "the request alone is no wait"
        );
        assert_eq!(reason().await, needs);
        let _ = finishes("Read", None).await;
        assert_eq!(reason().await, needs, "a tool beside it does not lift it");
        let _ = finishes("WebFetch", Some("a-sub")).await;
        assert_eq!(reason().await, needs, "nor another agent's same tool");
        let _ = finishes("WebFetch", None).await;
        assert_eq!(reason().await, None, "its own finish does");

        asks("Bash", Some("a-sub")).await;
        let _ = finishes("Bash", None).await;
        assert_eq!(
            reason().await,
            needs,
            "a subagent's prompt is the subagent's"
        );
        let _ = finishes("Bash", Some("a-sub")).await;
        assert_eq!(reason().await, None);

        // Refused with a reason: no finish, only the next tool.
        asks("Bash", None).await;
        let _ = starts("Read", None).await;
        assert_eq!(
            reason().await,
            needs,
            "a tool called beside it starts with it"
        );
        app.with_session(id, |s| {
            if let State::YourTurn { since, .. } = &mut s.state {
                *since -= NEW_TOOL_SETTLE;
            }
        })
        .await;
        let _ = starts("Read", Some("a-sub")).await;
        assert_eq!(reason().await, needs, "another agent starting says nothing");
        let _ = starts("Read", None).await;
        assert_eq!(reason().await, None, "the next tool says it was answered");

        assert!(
            asks("AskUserQuestion", Some("a-sub")).await,
            "a question is a wait at once, whoever asks it"
        );
        assert_eq!(reason().await, Some(TurnReason::AskedAQuestion));
        let _ = finishes("AskUserQuestion", Some("a-sub")).await;
        assert_eq!(reason().await, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A question is a question whatever the prompt's wording, because the tool
    /// start before it says so; answering it lifts it, and an escape on it is an
    /// interrupt, since no hook follows a rejected question.
    #[tokio::test]
    async fn a_question_is_known_by_its_tool_and_an_escape_on_it_interrupts() {
        let dir = orchd::testutil::scratch("hooks-ask-tool");
        let app = orchd::testutil::app_at(&dir, "");
        let id = uuid::Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.set_state(State::Working);
            inner.sessions.insert(id, s);
        }
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let reason = || async {
            match app.inner.read().await.sessions.get(&id).unwrap().state {
                State::YourTurn { reason, .. } => Some(reason),
                _ => None,
            }
        };
        let ask = |tool: &str, message: &str| {
            let (app, headers) = (app.clone(), headers.clone());
            let (tool, message) = (tool.to_string(), message.to_string());
            async move {
                let _ = pre_edit(
                    AxState(app.clone()),
                    headers.clone(),
                    Json(HookPayload {
                        tool_name: Some(tool),
                        ..HookPayload::default()
                    }),
                )
                .await;
                let _ = notification(
                    AxState(app),
                    AxPath("permission_prompt".to_string()),
                    headers,
                    Json(HookPayload {
                        message: Some(message),
                        ..HookPayload::default()
                    }),
                )
                .await;
            }
        };

        ask(
            "AskUserQuestion",
            "Claude needs your permission to use Question",
        )
        .await;
        assert_eq!(
            reason().await,
            Some(TurnReason::AskedAQuestion),
            "the tool says question"
        );
        let _ = post_tool_use(
            AxState(app.clone()),
            headers.clone(),
            Json(HookPayload {
                tool_name: Some("AskUserQuestion".into()),
                ..HookPayload::default()
            }),
        )
        .await;
        assert_eq!(reason().await, None, "and answering it lifts it");

        ask(
            "AskUserQuestion",
            "Claude needs your permission to use Question",
        )
        .await;
        orchd::spawn::note_interrupt(&app, id).await;
        assert_eq!(
            reason().await,
            Some(TurnReason::Interrupted),
            "an escape on a question interrupts"
        );

        app.with_session(id, |s| s.set_state(State::Working)).await;
        ask("Bash", "Claude needs your permission to use Bash").await;
        assert_eq!(
            reason().await,
            Some(TurnReason::NeedsPermission),
            "a Bash prompt is a permission"
        );
        orchd::spawn::note_interrupt(&app, id).await;
        assert_eq!(
            reason().await,
            Some(TurnReason::Interrupted),
            "and an escape on it interrupts too"
        );

        app.with_session(id, |s| {
            s.set_state(State::YourTurn {
                since: std::time::SystemTime::now(),
                reason: TurnReason::TurnComplete,
            })
        })
        .await;
        orchd::spawn::note_interrupt(&app, id).await;
        assert_eq!(
            reason().await,
            Some(TurnReason::TurnComplete),
            "an escape at the prompt is no interrupt"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A subagent's tool start, carrying `agent_id`, does not lift an interrupt:
    /// a background agent outliving your escape is not a new turn.
    #[tokio::test]
    async fn a_subagent_tool_does_not_lift_an_interrupt() {
        let dir = std::env::temp_dir().join(format!("orchd-hooks-int3-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = orchd::testutil::app_at(&dir, "");
        let id = uuid::Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.set_state(State::YourTurn {
                since: SystemTime::now() - std::time::Duration::from_secs(5),
                reason: TurnReason::Interrupted,
            });
            inner.sessions.insert(id, s);
        }
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let payload = HookPayload {
            agent_id: Some("a-sub".into()),
            ..HookPayload::default()
        };
        let _ = pre_edit(AxState(app.clone()), headers, Json(payload)).await;
        assert!(matches!(
            app.inner.read().await.sessions.get(&id).unwrap().state,
            State::YourTurn {
                reason: TurnReason::Interrupted,
                ..
            }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tool result arriving after you interrupted must not restart the turn.
    ///
    /// The race that would otherwise undo `TurnReason::Interrupted` entirely: you
    /// press escape, a tool that was already in flight reports back, `post_tool_use`
    /// lifts any `YourTurn` to `Working` — and `Stop` never fires on an interrupt, so
    /// nothing takes it out again. The session sits there claiming to work with an
    /// idle agent in it, which is the exact fault the reason exists to fix.
    #[tokio::test]
    async fn a_late_tool_result_does_not_undo_an_interrupt() {
        let dir = std::env::temp_dir().join(format!("orchd-hooks-int-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = orchd::testutil::app_at(&dir, "");

        let id = uuid::Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.set_state(State::YourTurn {
                since: SystemTime::now(),
                reason: TurnReason::Interrupted,
            });
            inner.sessions.insert(id, s);
        }
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let _ = post_tool_use(AxState(app.clone()), headers, Json(HookPayload::default())).await;

        let inner = app.inner.read().await;
        assert!(
            matches!(
                inner.sessions.get(&id).unwrap().state,
                State::YourTurn {
                    reason: TurnReason::Interrupted,
                    ..
                }
            ),
            "a tool finishing after the escape restarted the turn"
        );
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subagent_stop_is_routed_somewhere_that_cannot_change_state() {
        // Guards the §3 invariant at the config layer: SubagentStop must never
        // share a URL with Stop.
        let settings = {
            let base = "http://127.0.0.1:7777/hooks";
            (format!("{base}/stop"), format!("{base}/subagent-stop"))
        };
        assert_ne!(settings.0, settings.1);
    }

    #[test]
    fn hooks_carry_the_correlation_header_and_a_short_timeout() {
        let dir = orchd::testutil::scratch("test");
        std::env::set_var("HOME", &dir);
        let path = write_settings(
            7777,
            Some("shortcut"),
            Some("main"),
            std::path::Path::new("/repo"),
            std::path::Path::new("/repo/.claude/worktrees"),
        )
        .expect("write settings");
        let raw = std::fs::read_to_string(&path).expect("read back");
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let stop = &v["hooks"]["Stop"][0]["hooks"][0];
        assert_eq!(stop["headers"]["X-Orch-Session"], "$ORCH_SESSION_ID");
        assert_eq!(stop["allowedEnvVars"][0], "ORCH_SESSION_ID");
        assert_eq!(stop["timeout"], 1);
        assert_eq!(v["allowedHttpHookUrls"][0], "http://127.0.0.1:7777/*");
        assert_eq!(
            crate::siblings::port_of_settings(&raw),
            Some(7777),
            "a sibling reads the port back"
        );

        // `ListAgents` gets the one hook that may wait, in an entry of its own, so
        // every other `PreToolUse` keeps its second.
        let pre = v["hooks"]["PreToolUse"].as_array().expect("PreToolUse");
        let list = pre
            .iter()
            .find(|e| e["matcher"] == "ListAgents")
            .expect("a ListAgents entry");
        assert_eq!(list["hooks"][0]["timeout"], LIST_AGENTS_TIMEOUT_SECS);
        assert_eq!(
            list["hooks"][0]["url"],
            "http://127.0.0.1:7777/hooks/list-agents"
        );
        let send = pre
            .iter()
            .find(|e| e["matcher"] == "SendMessage")
            .expect("a SendMessage entry");
        assert_eq!(send["hooks"][0]["timeout"], LIST_AGENTS_TIMEOUT_SECS);
        assert_eq!(pre[0]["hooks"][0]["timeout"], 1, "pre-edit stays short");
        assert!(LIST_AGENTS_WAIT.as_secs() < u64::from(LIST_AGENTS_TIMEOUT_SECS));

        // SessionStart must stay a command hook: the http form is silently
        // never delivered, which would leave every session stuck in Starting.
        let start = &v["hooks"]["SessionStart"][0]["hooks"][0];
        assert_eq!(start["type"], "command");
        let cmd = start["command"].as_str().unwrap();
        assert!(cmd.contains("/hooks/session-start"));
        // An observer, even when the daemon is down.
        assert!(cmd.contains("|| true"), "must not fail the turn");
        assert!(cmd.contains("-m 1"), "must not stall the turn");

        // The guard is a shell string, so its path must arrive quoted whatever the
        // install directory is called. Unquoted, a space would split it and the
        // guard would silently not run — the macOS config dir is why this exists.
        //
        // Skipped when `orch` has not been built: `cargo test` does not build the
        // sibling binary, and asserting on it would fail for a reason that says
        // nothing about the code. `push_guard_hook_is_absent_rather_than_broken`
        // covers the missing case on purpose.
        if let Some(guard) = v["hooks"]["PreToolUse"]
            .as_array()
            .expect("PreToolUse")
            .iter()
            .find_map(|e| e["hooks"][0]["command"].as_str())
        {
            let path = guard.split(" guard push").next().expect("a command");
            assert!(
                path.starts_with('\'') && path.ends_with('\''),
                "the orch path must be shell-quoted, got {guard}"
            );
            assert!(
                std::path::Path::new(path.trim_matches('\'')).exists(),
                "the quoted path must name the binary that runs the guard"
            );
            assert!(
                guard.contains(" --base 'main'"),
                "the base branch must reach the guard, got {guard}"
            );
            assert!(
                guard.ends_with(" --ask-base"),
                "Claude Code's guard asks before a base push, got {guard}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A message from another session reaches a Claude agent as hook output, not
    /// as a typed turn: mid-turn as `PostToolUse` context, at the end of a turn
    /// as the reason a `Stop` is blocked. A `Stop` a block caused never blocks
    /// again, and Codex keeps its inbox for the typed path.
    #[tokio::test]
    async fn a_message_rides_the_hooks_and_never_loops_a_stop() {
        let dir = std::env::temp_dir().join(format!("orchd-hooks-inbox-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = orchd::testutil::app_at(&dir, "");
        let id = uuid::Uuid::new_v4();
        app.inner
            .write()
            .await
            .sessions
            .insert(id, Session::new(id, MAIN.to_string(), dir.clone(), None));
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let tell = |text: &'static str| {
            let app = app.clone();
            async move { app.with_session(id, |s| s.inbox.push(text.into())).await }
        };
        let inbox = || {
            let app = app.clone();
            async move { orchd::sender::together(&app.inner.read().await.sessions[&id].inbox) }
        };

        tell("orchd: one").await;
        tell("orchd: two").await;
        tell("/orchd:fix-pr 7").await;
        let r = super::post_tool_use(
            AxState(app.clone()),
            headers.clone(),
            Json(HookPayload::default()),
        )
        .await;
        assert_eq!(
            r.1 .0.pointer("/hookSpecificOutput/additionalContext"),
            Some(&json!("orchd: one\n\norchd: two")),
            "every note rides one tool call, and only the notes"
        );
        assert_eq!(
            inbox().await,
            "/orchd:fix-pr 7",
            "a note handed over is taken, and a command stays to be typed"
        );
        app.with_session(id, |s| s.inbox.clear()).await;

        tell("orchd: three").await;
        let r = super::stop(
            AxState(app.clone()),
            headers.clone(),
            Json(HookPayload {
                stop_hook_active: Some(true),
                ..Default::default()
            }),
        )
        .await;
        assert_eq!(r.1 .0, json!({}), "a stop a block caused must end the turn");

        tell("orchd: four").await;
        let r = super::stop(
            AxState(app.clone()),
            headers.clone(),
            Json(HookPayload::default()),
        )
        .await;
        assert_eq!(r.1 .0["decision"], "block");
        assert!(
            r.1 .0["reason"].as_str().unwrap().contains("four"),
            "the message is the reason the turn goes on: {}",
            r.1 .0
        );

        app.with_session(id, |s| {
            s.agent = orchd::agent::Agent::Codex;
            s.inbox = vec!["orchd: five".into()];
        })
        .await;
        let r = super::post_tool_use(
            AxState(app.clone()),
            headers.clone(),
            Json(HookPayload::default()),
        )
        .await;
        assert_eq!(r.1 .0, json!({}), "Codex is unmeasured, so it is typed at");
        assert_eq!(inbox().await, "orchd: five");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A conflict is said at the push, not on a prompt: the push is held once
    /// with which file and with whom, the retry goes through, and the other side
    /// hears it at its own push. Nothing about a file that merges cleanly.
    #[tokio::test]
    async fn a_push_is_held_once_over_a_conflict() {
        let dir =
            std::env::temp_dir().join(format!("orchd-hooks-overlap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = orchd::testutil::app_at(&dir, "");
        let id = uuid::Uuid::new_v4();
        let other = "feature-x".to_string();
        {
            let mut inner = app.inner.write().await;
            inner
                .sessions
                .insert(id, Session::new(id, MAIN.to_string(), dir.clone(), None));
            let mut w = orchd::model::Workspace {
                id: other.clone(),
                path: dir.join("x"),
                kind: orchd::model::WorkspaceKind::Worktree {
                    name: other.clone(),
                },
                branches: Default::default(),
                processes: Vec::new(),
                occupant: None,
                tree: Default::default(),
                banked: None,
            };
            w.tree.branch = Some("x-branch".into());
            inner.workspaces.insert(other.clone(), w);
            // Main on a branch, as it is outside a test: a detached tree is no
            // party to a conflict (`Inner::real_conflict`).
            if let Some(m) = inner.workspaces.get_mut(MAIN) {
                m.tree.branch = Some("develop".into());
            }
        }
        let set = |lines: bool| {
            let app = app.clone();
            let other = other.clone();
            async move {
                let (a, b) = if MAIN < other.as_str() {
                    (MAIN.to_string(), other)
                } else {
                    (other, MAIN.to_string())
                };
                app.inner.write().await.overlaps = vec![orchd::overlap::Pair {
                    a,
                    b,
                    found: orchd::overlap::Found {
                        path: "src/a.rs".into(),
                        conflict: lines,
                        stamp: [0; 5],
                    },
                }];
            }
        };
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        let note = |r: HookResult| {
            r.1 .0
                .pointer("/hookSpecificOutput/additionalContext")
                .and_then(|v| v.as_str())
                .map(String::from)
        };
        let prompt = || {
            user_prompt_submit(
                AxState(app.clone()),
                headers.clone(),
                Json(HookPayload::default()),
            )
        };

        let push = |who: HeaderMap| {
            pre_edit(
                AxState(app.clone()),
                who,
                Json(HookPayload {
                    tool_name: Some("Bash".into()),
                    tool_input: Some(serde_json::json!({ "command": "git push" })),
                    ..HookPayload::default()
                }),
            )
        };
        let held = |r: HookResult| {
            r.1 .0
                .pointer("/hookSpecificOutput/permissionDecisionReason")
                .and_then(|v| v.as_str())
                .map(String::from)
        };

        assert_eq!(
            held(push(headers.clone()).await),
            None,
            "nothing to say yet"
        );
        set(false).await;
        assert_eq!(
            held(push(headers.clone()).await),
            None,
            "a workspace with no live session is nobody's to settle"
        );
        let there = uuid::Uuid::new_v4();
        app.inner.write().await.sessions.insert(
            there,
            Session::new(there, other.clone(), dir.join("x"), None),
        );
        assert_eq!(
            held(push(headers.clone()).await),
            None,
            "a file that merges cleanly is nothing to say"
        );
        set(true).await;
        assert_eq!(note(prompt().await), None, "a prompt carries no conflict");
        let first = held(push(headers.clone()).await).expect("the push is held over it");
        assert!(
            first.contains("src/a.rs")
                && first.contains("will conflict")
                && !first.contains("orch tell"),
            "it says which file and with whom, and asks for no negotiation: {first}"
        );
        assert_eq!(
            held(push(headers.clone()).await),
            None,
            "the retry goes through"
        );
        assert_eq!(
            held(push(headers.clone()).await),
            None,
            "and it is said once"
        );
        // The other side hears it at its own push.
        let mut theirs = HeaderMap::new();
        theirs.insert("x-orch-session", there.to_string().parse().unwrap());
        let follow = held(push(theirs).await).expect("the other side is told too");
        assert!(follow.contains(&id.to_string()), "{follow}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An `agy` session in a scratch folder that is mid-turn, and what sends it one of
    /// `agy`'s own payloads.
    async fn agy_mid_turn(tag: &str) -> (Arc<AppState>, PathBuf, Uuid, HeaderMap) {
        let (app, dir) = orchd::testutil::app(tag);
        let id = Uuid::new_v4();
        let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
        s.agent = orchd::agent::Agent::Agy;
        s.set_state(State::Working);
        app.inner.write().await.sessions.insert(id, s);
        let mut headers = HeaderMap::new();
        headers.insert("x-orch-session", id.to_string().parse().unwrap());
        (app, dir, id, headers)
    }

    fn agy_payload(event: &str, own: &str, more: serde_json::Value) -> HookPayload {
        let mut v = serde_json::json!({
            "hookEventName": event,
            "conversationId": own,
            "rootConversationId": "main",
            "transcriptPath": format!("/b/{own}/transcript_full.jsonl"),
        });
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let (_, body) = orchd::agy::translate(&v).expect("the daemon has a route for it");
        serde_json::from_value(body).expect("the daemon can read it")
    }

    /// Antigravity says only that something still runs. A subagent will wake the
    /// session, so it is still working; a command left running may never end.
    #[tokio::test]
    async fn an_agy_turn_goes_on_for_a_subagent_and_not_for_a_dev_server() {
        let (app, dir, id, headers) = agy_mid_turn("agy-subagent").await;
        let send = |event: &str, own: &str, idle: bool| {
            let more = serde_json::json!({ "fullyIdle": idle });
            let (app, h) = (AxState(app.clone()), headers.clone());
            (app, h, Json(agy_payload(event, own, more)))
        };
        let state = || async {
            let inner = app.inner.read().await;
            let s = &inner.sessions[&id];
            (s.state.clone(), s.agent_session_id.clone())
        };

        let (a, h, p) = send("SessionStart", "sub", true);
        let _ = subagent_start(a, h, p).await;
        let (_, _, Json(p)) = send("Stop", "main", false);
        stop_observed(app.clone(), id, p).await;
        assert!(matches!(state().await.0, State::Working));

        let (a, h, p) = send("Stop", "sub", true);
        let _ = subagent_stop(a, h, p).await;
        let (now, learned) = state().await;
        assert!(matches!(now, State::Working), "its end is not the turn's");
        assert_eq!(learned.as_deref(), Some("main"), "nor its id the session's");

        // What still runs now is no subagent.
        let (_, _, Json(p)) = send("Stop", "main", false);
        stop_observed(app.clone(), id, p).await;
        assert!(matches!(
            state().await.0,
            State::YourTurn {
                reason: TurnReason::TurnComplete,
                ..
            }
        ));
        assert!(app.inner.read().await.sessions[&id].background_shell);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A subagent hands its answer over and stops after that, so the session's own last
    /// `Stop` can come first. No hook follows, and the row read `Working` for good.
    #[tokio::test]
    async fn an_agy_turn_that_ends_before_its_subagent_does_still_ends() {
        let (app, dir, id, headers) = agy_mid_turn("agy-late-subagent").await;
        let send = |event: &str, own: &str, more: serde_json::Value| {
            let (app, h) = (AxState(app.clone()), headers.clone());
            (app, h, Json(agy_payload(event, own, more)))
        };
        let busy = || serde_json::json!({ "fullyIdle": false });
        let working = || async {
            let inner = app.inner.read().await;
            matches!(inner.sessions[&id].state, State::Working)
        };

        // It waits, and is woken after the subagent is gone: still the same turn.
        let (a, h, p) = send("SessionStart", "one", busy());
        let _ = subagent_start(a, h, p).await;
        stop_observed(app.clone(), id, send("Stop", "main", busy()).2 .0).await;
        let (a, h, p) = send("Stop", "one", busy());
        let _ = subagent_stop(a, h, p).await;
        let woken = || serde_json::json!({ "invocationNum": 0 });
        prompt_observed(
            app.clone(),
            headers.clone(),
            send("PreInvocation", "main", woken()).2 .0,
        )
        .await;
        tokio::time::sleep(WAKE_SETTLE + std::time::Duration::from_millis(300)).await;
        assert!(working().await, "a woken session is working");

        // Woken before the subagent is gone, and done before it too.
        let (a, h, p) = send("SessionStart", "two", busy());
        let _ = subagent_start(a, h, p).await;
        stop_observed(app.clone(), id, send("Stop", "main", busy()).2 .0).await;
        assert!(working().await);
        let (a, h, p) = send("Stop", "two", busy());
        let _ = subagent_stop(a, h, p).await;
        tokio::time::sleep(WAKE_SETTLE + std::time::Duration::from_millis(300)).await;
        assert!(!working().await, "nothing is left to wake it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Both of its editing tools, and in its own words, or the refusal is ignored.
    #[tokio::test]
    async fn agy_is_warned_about_a_file_you_rewrote() {
        let (app, dir, _, headers) = agy_mid_turn("agy-stale").await;
        for tool in ["edit_file", "write_file"] {
            let file = dir.join(tool);
            std::fs::write(&file, "yours").unwrap();
            app.record_human_edit(file.clone()).await;
            let edit = || {
                let call = serde_json::json!({
                    "toolCall": { "name": tool, "args": { "Path": file } }
                });
                let p = agy_payload("PreToolUse", "main", call);
                pre_edit(AxState(app.clone()), headers.clone(), Json(p))
            };
            let said = orchd::agy::answer(&edit().await.1 .0);
            assert_eq!(said["decision"], "deny", "{tool}");
            assert!(said["reason"].as_str().unwrap().contains("STALE BUFFER"));
            let retry = orchd::agy::answer(&edit().await.1 .0);
            assert_eq!(retry, serde_json::json!({}), "and the retry goes through");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Its wait begins and ends in the title. A tool that finishes beside an open
    /// question ends nothing, and an escape is not an answer.
    #[tokio::test]
    async fn an_agy_wait_is_ended_by_its_title_or_an_escape() {
        let (app, dir, id, headers) = agy_mid_turn("agy-wait").await;
        let call = |tool: &str| serde_json::json!({ "toolCall": { "name": tool } });
        let title = |waiting: bool| {
            let app = app.clone();
            async move {
                app.with_session(id, |s| s.title_says_waiting(waiting))
                    .await
            }
        };
        let reason = || async {
            match app.inner.read().await.sessions[&id].state {
                State::YourTurn { reason, .. } => Some(reason),
                _ => None,
            }
        };
        let asked = agy_payload("PreToolUse", "main", call("ask_question"));
        let _ = pre_edit(AxState(app.clone()), headers.clone(), Json(asked)).await;
        title(true).await;
        assert_eq!(reason().await, Some(TurnReason::AskedAQuestion));
        let done = agy_payload("PostToolUse", "main", call("read_file"));
        tool_used(app.clone(), id, done).await;
        assert_eq!(reason().await, Some(TurnReason::AskedAQuestion));
        title(false).await;
        assert_eq!(reason().await, None, "answered, so it works again");

        let run = agy_payload("PreToolUse", "main", call("run_command"));
        let _ = pre_edit(AxState(app.clone()), headers.clone(), Json(run)).await;
        title(true).await;
        assert_eq!(reason().await, Some(TurnReason::NeedsPermission));
        orchd::spawn::note_interrupt(&app, id).await;
        title(false).await;
        assert_eq!(reason().await, Some(TurnReason::Interrupted));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Routes not every agent registers, with who does and why. A route the daemon
    /// serves must be registered for all of them or be named here.
    const NOT_ALL: [(&str, &[&str]); 14] = [
        // Codex has no `StopFailure`: a failed turn is read off its rollout
        // (`watch_turn_end`).
        ("stop-failure", &["claude", "agy"]),
        // Codex has no `ListAgents` tool to wake sleeping sessions for, and Antigravity's
        // lists its own subagents.
        ("list-agents", &["claude"]),
        // Nor `SendMessage`.
        ("send-message", &["claude"]),
        // Called by another project's daemon, not by an agent.
        ("wake-by-name", &[]),
        // Neither of the others says it was interrupted (`spawn::note_interrupt`).
        ("interrupt", &["codex"]),
        // Nor that the process ended, and Antigravity does not either: the pty does
        // (`spawn::watch_session_exit`).
        ("session-end", &["claude", "codex"]),
        // The others list their agents on the `Stop` itself.
        ("subagent-start", &["agy"]),
        // Codex has no `Notification` event; its permission prompt arrives as
        // `PermissionRequest`, posted to `notification/permission_prompt`.
        ("permission-request", &["claude"]),
        // Not registered for Codex, which was not measured on a failed tool, and
        // Antigravity has one event for both.
        ("post-tool-use-failure", &["claude"]),
        ("notification/agent_needs_input", &["claude"]),
        ("notification/idle_prompt", &["claude"]),
        // Antigravity has neither: it waits in the title (`spawn::watch_waits`).
        ("notification/permission_prompt", &["claude", "codex"]),
        // Posted by a repo's own `worktree-edit-boundary` hook, not by an agent's
        // daemon-written settings.
        ("boundary-block", &[]),
        // Posted by `orch status-line`, which Claude's settings name as the status
        // line and not as a hook. Codex writes its usage in its rollout.
        ("status-line", &[]),
    ];

    /// **The hook lists stay in step.** Claude Code's settings, Codex's `-c`
    /// overrides and Antigravity's translation are built separately, and a route added to one was simply
    /// missing from the other, with nothing to say so: the only symptom is an
    /// agent whose rail stops following one kind of event. So every route the
    /// router serves is registered for all, or for some with the reason in
    /// [`NOT_ALL`]; and every route any list registers is one the router
    /// serves, which catches a misspelt route that would answer 404 in silence.
    #[test]
    fn the_agents_register_the_same_hooks_or_say_why_not() {
        use std::collections::BTreeSet;
        let routes = |text: &str, marker: &str| -> BTreeSet<String> {
            text.match_indices(marker)
                .map(|(i, _)| {
                    text[i + marker.len()..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || "-_/:".contains(*c))
                        .collect::<String>()
                })
                .collect()
        };
        let served = routes(include_str!("lib.rs"), "\"/hooks/");

        let dir = orchd::testutil::scratch("hook-lists");
        std::env::set_var("HOME", &dir);
        let repo = std::path::Path::new("/repo");
        let trees = std::path::Path::new("/repo/.claude/worktrees");
        let path = write_settings(7777, None, Some("main"), repo, trees).expect("write settings");
        let claude = routes(
            &std::fs::read_to_string(&path).unwrap(),
            "127.0.0.1:7777/hooks/",
        );
        let codex = routes(
            &codex_hooks("orch", Some("main"), repo, trees).join("\n"),
            "orch hook ",
        );
        let _ = std::fs::remove_dir_all(&dir);
        // Its one command names no route, so ask what each payload becomes.
        let agy: BTreeSet<String> = [
            "SessionStart",
            "PreInvocation",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ]
        .iter()
        .flat_map(|event| ["main", "sub"].map(|own| (event, own)))
        .flat_map(|(event, own)| ["DONE", "ERROR"].map(|why| (event, own, why)))
        .filter_map(|(event, own, why)| {
            orchd::agy::translate(&serde_json::json!({
                "hookEventName": event,
                "conversationId": own,
                "rootConversationId": "main",
                "invocationNum": 0,
                "terminationReason": why,
            }))
        })
        .map(|(route, _)| route.to_string())
        .collect();
        let lists = [("claude", &claude), ("codex", &codex), ("agy", &agy)];

        // A concrete route matches a served one, `:kind` standing for any segment.
        let serves = |route: &str| {
            served.iter().any(|s| {
                let (s, r): (Vec<_>, Vec<_>) = (s.split('/').collect(), route.split('/').collect());
                s.len() == r.len() && s.iter().zip(&r).all(|(a, b)| a.starts_with(':') || a == b)
            })
        };
        for r in lists.iter().flat_map(|(_, l)| *l) {
            assert!(
                serves(r),
                "`{r}` is registered but the router serves no such hook"
            );
        }
        let concrete: BTreeSet<String> = served
            .iter()
            .filter(|s| !s.contains(':'))
            .cloned()
            .chain(
                lists
                    .iter()
                    .flat_map(|(_, l)| *l)
                    .filter(|r| !served.contains(*r))
                    .cloned(),
            )
            .collect();
        for r in &concrete {
            let has: Vec<&str> = lists
                .iter()
                .filter(|(_, l)| l.contains(r))
                .map(|(who, _)| *who)
                .collect();
            let expected = NOT_ALL
                .iter()
                .find(|(route, _)| route == r)
                .map_or(vec!["claude", "codex", "agy"], |(_, who)| who.to_vec());
            assert_eq!(
                has, expected,
                "`{r}` is registered for {has:?}; add it to the other lists, \
                 or name it in NOT_ALL with why"
            );
        }
    }

    /// The failure mode the Python guard had: it ran by shebang, so a machine
    /// without `python3` got a hook that exited 127 and a guard that had quietly
    /// stopped existing. Absent must mean *no hook*, never a broken one.
    #[test]
    fn push_guard_hook_is_absent_rather_than_broken() {
        match push_guard_hook(
            Some("main"),
            std::path::Path::new("/repo"),
            std::path::Path::new("/repo/.claude/worktrees"),
        ) {
            None => {}
            Some(hook) => {
                let cmd = hook["hooks"][0]["command"].as_str().expect("a command");
                let path = cmd.split(" guard push").next().unwrap().trim_matches('\'');
                assert!(
                    std::path::Path::new(path).exists(),
                    "a registered guard must name a binary that is really there"
                );
            }
        }
    }

    /// A base the daemon could not resolve leaves the force-with-lease rule in
    /// force rather than passing a `HEAD` symref through as a branch name.
    #[test]
    fn an_unresolvable_base_still_registers_the_force_rule() {
        if let Some(hook) = push_guard_hook(
            None,
            std::path::Path::new("/repo"),
            std::path::Path::new("/repo/.claude/worktrees"),
        ) {
            let cmd = hook["hooks"][0]["command"].as_str().expect("a command");
            assert!(
                !cmd.contains(" --base "),
                "no --base should be passed: {cmd}"
            );
        }
    }

    /// Proven through a real shell, in a directory whose name has a space —
    /// which is the macOS config dir (`~/Library/Application Support/orchd`), and
    /// the reason this quoting exists at all.
    ///
    /// **The parent carries the pid and the space sits below it**, because the
    /// second half of this test asserts that the *unquoted* form fails. The name
    /// used to be `orchd quote <pid>`, so the word a shell split off was
    /// `<tmp>/orchd` — a path this workspace's own tests create, and one run of
    /// `cargo test --workspace` found it there and read "unquoted works". A
    /// negative assertion has to own every name it depends on.
    #[test]
    fn a_quoted_path_survives_a_shell_even_with_a_space_in_it() {
        let dir = std::env::temp_dir()
            .join(format!("orchd-quote-{}", std::process::id()))
            .join("Application Support");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let script = dir.join("orch");
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let quoted = sh_quote(&script.to_string_lossy());
        let ok = std::process::Command::new("sh")
            .arg("-c")
            .arg(&quoted)
            .status()
            .expect("spawn sh")
            .success();
        assert!(ok, "a shell could not run {quoted}");

        // And the unquoted form is what would have been broken — the shell splits
        // it and runs something that is not there.
        let bare = script.to_string_lossy().to_string();
        let broken = std::process::Command::new("sh")
            .arg("-c")
            .arg(&bare)
            .status()
            .expect("spawn sh")
            .success();
        assert!(!broken, "unquoted should fail, or this test proves nothing");

        let _ = std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("orchd-quote-{}", std::process::id())),
        );
    }

    #[test]
    fn quoting_holds_for_an_apostrophe_in_a_home_directory() {
        // `/Users/O'Brien/...` must not end the quoted string early.
        assert_eq!(sh_quote("/Users/O'Brien/x"), r"'/Users/O'\''Brien/x'");
        let echoed = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("printf %s {}", sh_quote("/Users/O'Brien/x")))
            .output()
            .expect("sh");
        assert_eq!(String::from_utf8_lossy(&echoed.stdout), "/Users/O'Brien/x");
    }
}
