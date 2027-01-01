use anyhow::Context;
use axum::{
    extract::{Path, Query, State},
    http::{Request, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

use crate::forge::Forge;
use crate::lifecycle::{self, refuse_if_occupied};
use crate::model::*;
use crate::sender;
use crate::spawn;
use crate::state::AppState;
use crate::worktree;

pub struct ApiError(pub(crate) anyhow::Error);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // Errors are shown verbatim in the rail: a refused `git worktree remove`
        // is information, not noise to swallow.
        //
        // The status is the *kind*, and the body is unchanged either way — the SPA
        // and `orch` both read `error`, and a refusal that changed its sentence to
        // gain a code would be a worse trade than the one it fixes.
        let status = self
            .0
            .chain()
            .find_map(|e| e.downcast_ref::<Refusal>())
            .map_or(StatusCode::BAD_REQUEST, |r| match r {
                // The kinds are the daemon's; the codes are this layer's, which is
                // why the mapping is here and the enum is in `model`.
                Refusal::Missing(_) => StatusCode::NOT_FOUND,
                Refusal::Busy(_) => StatusCode::CONFLICT,
            });
        // A refusal with a way out carries the gate beside the sentence, so the
        // page can ask rather than only say.
        if let Some(s) = self
            .0
            .chain()
            .find_map(|e| e.downcast_ref::<crate::model::Settleable>())
        {
            let body = json!({ "error": format!("{:#}", self.0), "gate": s.gate });
            return (StatusCode::CONFLICT, Json(body)).into_response();
        }
        (status, Json(json!({ "error": format!("{:#}", self.0) }))).into_response()
    }
}

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(e.into())
    }
}

pub(crate) type ApiResult<T> = Result<Json<T>, ApiError>;

/// `bail!` for a handler: refuse the request with this message.
///
/// The same thing as `return Err(ApiError(anyhow::anyhow!(..)))`, which was
/// spelled out at forty-odd sites over three lines each. The rest of the crate
/// says `bail!`; this is the handler-shaped one.
macro_rules! refuse {
    ($($arg:tt)*) => {
        return Err(ApiError(anyhow::anyhow!($($arg)*)))
    };
}
// Usable from the modules that were split out of here, which keep the handler
// vocabulary: a `macro_rules!` is textually scoped, so a sibling module cannot see
// one without this.
pub(crate) use refuse;

/// `refuse!` for a resource somebody else is holding: the same sentence, answered
/// `409` rather than `400`.
///
/// **"Try again when the agent stops" and "the daemon will never accept this" are
/// different answers**, and a script could not tell them apart — every refusal was
/// a `400` and the only signal was English. Every site that uses this is a
/// *temporary* no: a session mid-turn, a stopped rebase, a question already open.
macro_rules! refuse_busy {
    ($($arg:tt)*) => {
        return Err(ApiError(
            crate::model::Refusal::Busy(format!($($arg)*)).into(),
        ))
    };
}
// Re-exported like `refuse` above, so a sibling route module can refuse the same
// way. `bank` is the first to need it.
pub(crate) use refuse_busy;

// ---------------------------------------------------------------------------
// Guards (§12)
// ---------------------------------------------------------------------------

pub fn host_allowed(host: &str, port: u16) -> bool {
    let expected = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    expected.iter().any(|e| e == host)
}

fn origin_allowed(origin: &str, port: u16, host_origin: Option<&str>) -> bool {
    let expected = [
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
    ];
    // The page is served by the host, on the host's port, so every call a child
    // daemon receives is cross-origin. **One exact string**, handed in on the
    // child's argv by the process that spawned it and never read from the config
    // file — a widening a config could spell is a widening somebody else can spell.
    // Absent for a daemon nobody hosts, which is a browser tab on this port.
    expected.iter().any(|e| e == origin) || host_origin == Some(origin)
}

/// Whether a request gets past the Origin check.
///
/// Extracted from [`guard`] because it is the policy, not the plumbing, and it
/// now has four ways to pass — a matrix worth pinning in a test rather than
/// re-deriving from an `axum` handler.
///
/// A **present** Origin must be ours; the three remaining arms are all about the
/// header being absent entirely, which no browser page can arrange:
///
/// - a hook, which comes from a `claude` subprocess and is a write-only observer
///   that can never trigger a spawn, a push or a teardown;
/// - a GET, so a same-origin read from the address bar works;
/// - **anything else carrying a valid token.** This is the vendored skills'
///   shape: an agent calls the daemon with `curl`, which sends no Origin, and this
///   arm's absence once meant the one route an agent called answered 403 to the
///   only caller it had. Driving it by hand *with* an Origin header
///   during development is what hid that.
///
///   Safe because Origin is a CSRF control, and CSRF is a browser problem: a page
///   cannot omit the header on a cross-origin fetch or form POST, and it cannot
///   read the token to forge this. Absence is positive evidence of a non-browser
///   caller; the token is what authenticates it.
pub fn origin_ok(
    origin: Option<&str>,
    port: u16,
    host_origin: Option<&str>,
    is_hook: bool,
    is_get: bool,
    token_ok: bool,
) -> bool {
    match origin {
        Some(o) => origin_allowed(o, port, host_origin),
        None => is_hook || is_get || token_ok,
    }
}

/// The routes a running session calls on its own `ask_token`.
///
/// A list rather than a growing chain of `ends_with`, because it has been
/// outgrown once already — see the note in [`guard`].
fn is_ask_route(path: &str) -> bool {
    const ASK_ROUTES: [&str; 22] = [
        "/ask",
        "/wait",
        // The worktree grant, asked by the agent and read by the push guard —
        // which is a `command` hook Claude Code spawns, so it arrives with the
        // session's ask token and no Origin, exactly like a vendored prompt.
        "/outside",
        "/spawn",
        "/process",
        // `orch stop`. Not `/close`, the drawer's own, which reaches any process.
        "/process-stop",
        // `orch wait-for`, which only reads.
        "/at-rest",
        // `orch kill`. Not `/kill` or `/delete`, which are the SPA's own routes on
        // any session — a suffix matcher cannot tell those apart from a narrower
        // verb spelled the same way.
        "/discard",
        // `orch rename`. Not `/rename`, the SPA's own route on any session; and
        // `/rename` does not end in `/name`, so the suffix match keeps them apart.
        "/name",
        // `orch teardown`. Safe as a suffix only because the SPA's own teardown is
        // `/api/workspace/:id/teardown`, outside the `/api/session/` prefix.
        "/teardown",
        // `orch tell`. Not `/tell`: that is the SPA's own route, which types into
        // any session, and a suffix match would hand it to every ask token.
        "/message",
        // `orch pr`, on the asking session's own PRs. Not `/prs`, the SPA's route
        // on any session, which this suffix does not match.
        "/link-prs",
        // `orch wait`. Not `/wait`, which is the ask box's, and not `/queue`, the
        // page's view of the same queue on the app token.
        "/inbox",
        // `orch refine new | patch | finish`. Hyphenated so no SPA route on a
        // session can end the same way; the page's own is `/refine`.
        "/refine-new",
        "/refine-patch",
        "/refine-finish",
        // `orch review`. The page's own are `/review` and what is under it.
        "/review-write",
        "/review-payload",
        // `orch done`. Hyphenated like the refinement's, so no SPA route matches it.
        "/pass-done",
        // `orch automations`. Each asks the person before it writes or runs; the
        // page's own routes are under `/api/automations`, on the app token.
        "/rule-save",
        "/rule-delete",
        "/rule-run",
    ];
    path.starts_with("/api/session/") && ASK_ROUTES.iter().any(|s| path.ends_with(s))
}

/// Reject anything that is not the SPA's own origin.
///
/// Binding to 127.0.0.1 is necessary but not sufficient: any web page you visit
/// can issue requests to it, and the daemon's surface is effectively local code
/// execution (§12).
///
/// **The token does not close the "any local process" hole, and this used to say
/// it did.** `GET /` is exempt and the page it returns has the token substituted
/// into it, so any process that can reach loopback can read it and then hold
/// everything. That is a deliberate trade — the threat model is a machine you do
/// not share, where a hostile local process can ptrace this daemon anyway — but it
/// is a trade, not a boundary, and `docs/security.md` says so in those words. What the
/// token *does* close is the cross-origin hole, together with the Host and Origin
/// checks: a web page you visit cannot read the token, so it cannot forge these
/// calls.
///
/// Hooks cannot easily carry it, which is why they are confined to a separate
/// prefix and a schema that only ever updates state. GETs are otherwise exempt so
/// a same-origin address-bar read works — with the exception
/// `SPENDS_GITHUB_TOKEN` names.
pub async fn guard(
    State(app): State<Arc<AppState>>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let port = app.cfg.port;
    let path = req.uri().path().to_string();
    let headers = req.headers();

    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !host_allowed(host, port) {
        // Warn, not silence, on all three refusals below. A refusal is three words
        // over the wire and the caller is usually a script that cannot say which
        // rule turned it down — and the one that bites is `is_ask_route`: a route
        // an agent calls that nobody added to that list answers `bad origin`, which
        // reads as a CORS problem and is not one. No token material: the header
        // that failed is named, never its value.
        tracing::warn!(%path, %host, "refused: host is not this daemon's");
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }

    let origin = headers.get("origin").and_then(|v| v.to_str().ok());

    /* **A page served by a host is cross-origin to this daemon, so the browser
    asks first.** Every call the page makes carries `x-orch-token` and most
    carry a JSON content type, which makes them non-simple requests: the browser
    sends `OPTIONS` and refuses to send the real one unless the answer names its
    origin. Nothing here answered that, so under the app every fetch to a child
    daemon failed and only the websockets — which CORS does not cover — worked.
    The symptom was a board that drew and then could not do anything.

    Scoped to the one origin `host_origin` already names: the same exact string,
    from the argv of whoever spawned this daemon, never from a file. A `*` here
    would let any page in the browser drive this daemon, and the token is the
    only thing that would stop it. */
    let allowed_origin = app
        .cfg
        .host_origin
        .as_deref()
        .filter(|h| Some(*h) == origin);
    if req.method() == axum::http::Method::OPTIONS {
        return match allowed_origin {
            Some(origin) => cors_preflight(origin),
            // Not a preflight we recognise. `405` rather than `403`, because the
            // route may genuinely not take `OPTIONS`.
            None => (StatusCode::METHOD_NOT_ALLOWED, "no such method").into_response(),
        };
    }

    let is_hook = path.starts_with("/hooks/");
    if is_hook {
        tracing::debug!(
            %path,
            session = headers.get("x-orch-session").and_then(|v| v.to_str().ok()).unwrap_or("-"),
            "hook received"
        );
    }

    // Read before the Origin check, because one of its arms depends on it.
    let token_ok = headers
        .get("x-orch-token")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t == app.token);

    /* The agent's own routes authenticate differently: they carry the session's
    `ask_token` rather than the app token, and the handlers do that check
    because only they know which session the path names. Exempted here the way
    hooks are, and for the same reason — the caller is a local process with no
    Origin and no business holding the key to everything else.

    Named as a list because the suffix form has already been outgrown once:
    `/committed` arrived with the resolve run and this predicate was not
    extended, so the seam the whole two-phase flow turns on answered 403 to
    its only caller — twice over, since a curl that added an Origin would then
    have failed `needs_token` for want of an app token it is deliberately not
    given. Found by driving a real run, invisible to every unit test. */
    let is_ask = is_ask_route(&path);

    // HEAD is a read too: the scratchpad underline asks with one.
    let is_get = matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    );
    /* A preview frame's own reads. Its origin is opaque, so a module script or a
    `fetch` arrives as `Origin: null`, which no rule below admits — and a page
    whose module could not load is a blank preview. The token in the path is the
    check here, in `preview::serve`, and the Host check above still applies. */
    let is_preview = is_get && path.starts_with("/preview/");
    if !is_preview
        && !origin_ok(
            origin,
            port,
            app.cfg.host_origin.as_deref(),
            is_hook || is_ask,
            is_get,
            token_ok,
        )
    {
        tracing::warn!(
            %path,
            origin = origin.unwrap_or("-"),
            is_ask,
            is_hook,
            "refused: origin is not this daemon's, and no other arm applied"
        );
        return (StatusCode::FORBIDDEN, "bad origin").into_response();
    }

    /* Every GET that reaches GitHub on our credential, not just the first one.
    A GET is otherwise exempt from the token because it hands back state the
    daemon already had; one that *spends the GitHub token* is a different
    proposition, because any local process could then drive authenticated
    GitHub traffic through the daemon and burn its rate limit. These carry the
    token like a mutating route does, which costs the UI nothing — the SPA's
    `get()` already sends it on every request.

    A named list rather than a suffix match: this started as `/threads` alone
    and `/review` was added later without it. **Empty now**, and kept so the
    next such GET has somewhere to go: `/threads` had no caller, and `/review`
    went with the overlay review. A dead entry here would read as a route that
    exists. */
    const SPENDS_GITHUB_TOKEN: [&str; 0] = [];
    let spends_github_token =
        path.starts_with("/api/pr/") && SPENDS_GITHUB_TOKEN.iter().any(|s| path.ends_with(s));
    let needs_token = !is_hook && !is_ask && (!is_get || spends_github_token);
    if needs_token && !token_ok {
        tracing::warn!(%path, "refused: no app token, or the wrong one");
        return (StatusCode::UNAUTHORIZED, "bad token").into_response();
    }

    let mut response = next.run(req).await;
    // The browser drops a cross-origin answer the response does not name it in,
    // whatever the status — so this rides every answer, including refusals, or a
    // refusal reads to the page as a network failure with no message.
    if let Some(origin) = allowed_origin {
        if let Ok(value) = origin.parse() {
            response
                .headers_mut()
                .insert(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
    }
    response
}

/// The answer to a preflight from the host's page.
///
/// `x-orch-token` because every call carries it, `content-type` because a JSON
/// body makes the request non-simple. No credentials header: the daemon
/// authenticates on that token and never on a cookie, so the browser must not be
/// told to send one.
fn cors_preflight(origin: &str) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    if let Ok(value) = origin.parse() {
        headers.insert(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
    }
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_METHODS,
        axum::http::HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_HEADERS,
        axum::http::HeaderValue::from_static("content-type, x-orch-token"),
    );
    // A browser that caches this asks once per page rather than once per call.
    headers.insert(
        axum::http::header::ACCESS_CONTROL_MAX_AGE,
        axum::http::HeaderValue::from_static("600"),
    );
    response
}

// ---------------------------------------------------------------------------
// Read
// ---------------------------------------------------------------------------

pub async fn get_state(State(app): State<Arc<AppState>>) -> impl IntoResponse {
    Json(app.snapshot().await)
}

// ---------------------------------------------------------------------------
// Editable settings
// ---------------------------------------------------------------------------

/// The six settings the panel edits, as the running daemon has them.
/// The settings as last saved, so the panel shows what a save just applied
/// rather than what the daemon started with.
pub async fn get_config(State(app): State<Arc<AppState>>) -> ApiResult<crate::config::Settings> {
    Ok(Json(app.settings()))
}

/// Persist edited settings to `config.json`, and apply what can be applied.
/// Validation is serde's — a bad tracker or a malformed process rejects the whole
/// POST.
///
/// **Most of it applies at once.** Every setting but three is read when it is
/// used, from [`AppState::settings`], so replacing that copy is the whole of
/// applying it. The three that are fixed at start are what
/// [`Settings::needs_restart`] names, and `restart_required` is true only when one
/// of them changed — the panel restarts on that answer and on nothing else.
///
/// [`Settings::needs_restart`]: crate::config::Settings::needs_restart
pub async fn set_config(
    State(app): State<Arc<AppState>>,
    Json(body): Json<crate::config::Settings>,
) -> ApiResult<serde_json::Value> {
    body.write()?;
    let reviews_moved = app.settings().queue_differs(&body);
    let restart = app.replace_settings(body);
    // A new queue — a new command, a new source, or one changed rule — and waiting
    // out the poll period to show it is the restart this replaced, only slower.
    if reviews_moved {
        app.review_refresh.notify_one();
    }
    // The snapshot carries `several_in_main`, so the rail learns it now too.
    app.notify().await;
    Ok(Json(json!({ "ok": true, "restart_required": restart })))
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct NewSession {
    pub workspace: String,
    /// Absent means the agent named last ([`AppState::agent_for`]).
    #[serde(default)]
    pub agent: Option<crate::agent::Agent>,
}

pub async fn new_session(
    State(app): State<Arc<AppState>>,
    Json(body): Json<NewSession>,
) -> ApiResult<serde_json::Value> {
    refuse_if_occupied(&app, &body.workspace, None).await?;
    let agent = app.agent_for(body.agent).await?;
    let id = spawn::spawn_session(&app, &body.workspace, None, spawn::Source::New(agent)).await?;
    Ok(Json(json!({ "session": id })))
}

#[derive(Deserialize)]
pub struct NewWorktree {
    /// Absent means let Claude Code name it, which is the common case.
    #[serde(default)]
    pub name: Option<String>,
    /// Absent means the agent named last ([`AppState::agent_for`]).
    #[serde(default)]
    pub agent: Option<crate::agent::Agent>,
}

pub async fn new_worktree(
    State(app): State<Arc<AppState>>,
    Json(body): Json<NewWorktree>,
) -> ApiResult<serde_json::Value> {
    let name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let agent = app.agent_for(body.agent).await?;
    let id = spawn::spawn_worktree_session(&app, name, agent, None).await?;
    Ok(Json(json!({ "session": id })))
}

pub async fn kill_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    /* **Closing a stopped or sleeping row puts it in the archive.** Its process
    is gone, so there is nothing to kill, and the row would otherwise stay owed a
    resume you do not want. Its exit skipped what a last exit owes the workspace,
    because the conversation was coming back (`spawn::watch_session_exit`); it is not
    now, so that is paid here. */
    let dismissed = app
        .with_session(id, |s| {
            (!s.state.is_live() && (s.killed.is_some() || s.asleep)).then(|| {
                s.killed = None;
                s.asleep = false;
                s.workspace.clone()
            })
        })
        .await
        .flatten();
    // Closed by the person, so a standing rename permission is over too. Here because the
    // exit watcher cannot tell this stop from a restart's, which keeps it.
    app.inner.write().await.end_rename_grants(id);
    if let Some(ws) = dismissed {
        crate::spawn::left_workspace(&app, &ws).await;
        app.notify().await;
        return Ok(Json(json!({ "archived": id })));
    }
    let handle = {
        let inner = app.inner.read().await;
        inner.sessions.get(&id).and_then(|s| s.pty.clone())
    };
    match handle {
        Some(h) => {
            // Escalating, and detached: one `SIGHUP` is a request Node is entitled
            // to decline, so the button "succeeded" while the row stayed Working
            // and the exit watcher never fired. The route answers at once; the
            // watcher settles the row when the exit really lands.
            tokio::spawn(async move {
                h.kill_gracefully().await;
            });
            Ok(Json(json!({ "killed": id })))
        }
        None => Err(ApiError(crate::state::no_such_session(id))),
    }
}

#[derive(Deserialize)]
pub struct Rename {
    /// Blank means "go back to Claude Code's name", which is the only way out of a
    /// rename you regret.
    #[serde(default)]
    pub name: Option<String>,
}

/// Name a session yourself.
///
/// Stored beside the ai-title rather than over it (`model::Session::name`): the
/// `Stop` hook rewrites the ai-title every turn, so a rename written into `title`
/// would revert the moment the agent finished anything. Archived conversations are
/// renameable too — that is where a name earns the most, since the archive is the
/// list you scan later.
pub async fn rename_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<Rename>,
) -> ApiResult<serde_json::Value> {
    let name = clean_name(body.name.as_deref());
    {
        let mut inner = app.inner.write().await;
        let s = inner
            .sessions
            .get_mut(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        s.name = name.clone();
    }
    // Persists on the way out: `notify` writes `sessions.json` before it pushes.
    app.notify().await;
    Ok(Json(json!({ "session": id, "name": name })))
}

/// What to do to a session's PRs: add these numbers, take these off, or clear the
/// lot. See `Inner::edit_session_prs`.
#[derive(Deserialize)]
pub struct PrEdit {
    #[serde(default)]
    pub add: Vec<u64>,
    #[serde(default)]
    pub remove: Vec<u64>,
    #[serde(default)]
    pub clear: bool,
    /// `orch pr <id>`: a session the asking one spawned, instead of itself.
    #[serde(default)]
    pub session: Option<Uuid>,
}

/// Edit any session's PRs, from the app.
pub async fn edit_prs(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<PrEdit>,
) -> ApiResult<serde_json::Value> {
    let prs = app
        .inner
        .write()
        .await
        .edit_session_prs(id, &body.add, &body.remove, body.clear)?;
    // Persists on the way out, like a rename.
    app.notify().await;
    Ok(Json(json!({ "session": id, "prs": prs })))
}

/// `orch pr`: the same edit, on the asking session's own PRs or on one it
/// spawned, and no other: the rule `orch rename` and `orch kill` hold, so an
/// ask token reaches only what that token brought into being.
pub async fn edit_own_prs(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<PrEdit>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let target = body.session.unwrap_or(id);
    if target != id {
        let inner = app.inner.read().await;
        let s = inner
            .sessions
            .get(&target)
            .ok_or_else(|| crate::state::no_such_session(target))?;
        if s.spawned_by != Some(id) {
            refuse!("{target} is not a session you spawned; edit its PRs in the app");
        }
    }
    edit_prs(State(app), Path(target), Json(body)).await
}

/// `orch done`: the pass this session was asked for is finished, so its PR's row
/// offers the button again. A pass typed into a conversation has no exit of its
/// own, and `handle-review` holds the row past its turns
/// ([`crate::model::PromptedPass::outlives_turn`]), so the skill says when.
pub async fn finish_prompted_pass(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let ended = end_pass(&app, id).await?;
    Ok(Json(json!({ "session": id, "ended": ended })))
}

/// End a session's pass, whoever says so, and free the place of a review.
pub(crate) async fn end_pass(app: &Arc<AppState>, id: Uuid) -> Result<Option<String>, ApiError> {
    let (ended, pass) = app
        .with_session(id, |s| (s.prompted_pass.take(), s.pass.clone()))
        .await
        .ok_or_else(|| crate::state::no_such_session(id))?;
    if let Some(pass) = &pass {
        app.review_ended(pass).await;
    }
    app.notify().await;
    Ok(ended.map(|p| p.command))
}

/// The one rule for what a name may be, so the rail's rename and `orch rename`
/// cannot drift into storing different things for the same input.
///
/// Blank clears it, which hands the row back to the ai-title.
fn clean_name(given: Option<&str>) -> Option<String> {
    given
        .map(str::trim)
        .filter(|n| !n.is_empty())
        // A rail row is one line: a name long enough to push the state out of it
        // makes the row useless, and nothing else would ever say so.
        .map(|n| n.chars().take(80).collect::<String>())
}

/// `orch rename` — name a session, unasked when the caller spawned it.
///
/// A manager spawns before the work has a shape, one session per story or PR, and
/// the ai-title is whatever the first prompt read like. The name is how the human
/// finds that session on the rail later, and the manager is the one who knows it.
///
/// **The caller's own spawns go without a question**, the same rule as
/// [`discard_spawned`] and for the same reason: this route is on the ask token,
/// and the SPA's own [`rename_session`] reaches every session, including the one
/// you are sitting in. Any other session, the caller's own included, is a question
/// to the person first ([`approve`]). A yes covers that exact name once, or every later
/// name for that session when they pick [`APPROVE_ALWAYS`]. The check reads
/// `spawned_by` and `rename_grants` from the record, never from the body.
pub async fn name_spawned(
    State(app): State<Arc<AppState>>,
    Path((id, child)): Path<(Uuid, Uuid)>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Rename>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let name = clean_name(body.name.as_deref());
    {
        let mut inner = app.inner.write().await;
        let s = inner
            .sessions
            .get(&child)
            .ok_or_else(|| crate::state::no_such_session(child))?;
        if s.spawned_by != Some(id) && !s.rename_grants.contains(&id) {
            let label = s.label().unwrap_or("an untitled session").to_string();
            let question = match &name {
                Some(n) => format!("This session wants to rename \"{label}\" to \"{n}\". Rename it?"),
                None => format!(
                    "This session wants to clear the name of \"{label}\", so the agent's own title shows. Clear it?"
                ),
            };
            let caller = inner
                .sessions
                .get_mut(&id)
                .ok_or_else(|| crate::state::no_such_session(id))?;
            if let Some(ask) = approve(
                caller,
                Approval::Rename(child, name.clone()),
                question,
                "Only the name in the rail and in `orch ls` changes.",
            )? {
                drop(inner);
                app.notify().await;
                return Ok(Json(asked(ask)));
            }
        }
        let s = inner
            .sessions
            .get_mut(&child)
            .ok_or_else(|| crate::state::no_such_session(child))?;
        s.name = name.clone();
    }
    app.notify().await;
    Ok(Json(json!({ "session": child, "name": name })))
}

/// Open Claude Code's own rewind picker in this session.
///
/// Two escapes into the pty, and nothing else. Claude Code already has the whole
/// feature — a double-tap of `esc` at the prompt opens a picker that can put the
/// conversation *and* the files back — so the daemon's job is to reach it, not to
/// rebuild it. Measured in the shipped binary rather than assumed: 2.1.240 carries
/// `rewindToMessageIndex`, `rewindAnchorUuid`, `rewindDirectory` and a tip whose
/// text is "Double-tap esc to rewind the conversation to a previous point in
/// time".
///
/// Gated here rather than in the SPA, because a stray escape is not harmless. The
/// picker only opens at the prompt: mid-turn the keystroke interrupts the turn,
/// and at a question or a permission prompt it *answers* — cancelling the one and
/// declining the other. Those are the same two states the nudge refuses, for the
/// same reason.
///
/// Nothing is reconciled afterwards, and that is deliberate: a rewind that
/// restores files changes the worktree under the changed-files pane, but
/// `start_workspace_watcher` already re-reads every workspace holding a live
/// session on a 15s tick — it exists for exactly this class of change, the one no
/// hook reports.
pub async fn rewind_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let pty = {
        let inner = app.inner.read().await;
        let s = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        // Two escapes are Claude Code's gesture, typed blind into whatever the
        // pane is running.
        if !s.agent.can_rewind() {
            refuse!("{} has no rewind picker the daemon can open", s.agent);
        }
        // Nothing to rewind to. The picker opens on an empty conversation and has
        // nothing to offer, which reads as a broken button.
        if !s.had_a_turn {
            refuse!("this session has no conversation to rewind");
        }
        match &s.state {
            crate::model::State::YourTurn { reason, .. } => match reason {
                crate::model::TurnReason::AskedAQuestion => {
                    refuse!(
                        "it is asking you something — an escape would cancel the question, not rewind"
                    )
                }
                crate::model::TurnReason::NeedsSignIn => {
                    refuse!("it has to be signed in first")
                }
                crate::model::TurnReason::NeedsPermission => {
                    refuse!("it is waiting for permission — an escape would decline it, not rewind")
                }
                _ => {}
            },
            other => {
                refuse!(
                    "the picker only opens at the prompt, and this session is {}",
                    match other {
                        crate::model::State::Working => "mid-turn",
                        crate::model::State::Starting => "still starting",
                        // Live, both: "not live" sent you looking for a dead session.
                        crate::model::State::BuildFailing { .. } => "showing a failing build",
                        crate::model::State::Error { .. } => "showing an error",
                        _ => "not live",
                    }
                )
            }
        }
        s.pty
            .clone()
            .filter(|p| p.is_alive())
            .ok_or_else(|| anyhow::anyhow!("session {id} has no live terminal"))?
    };

    // Two writes with a gap, not one `\x1b\x1b`: it is a double *tap*, so the TUI
    // is timing two key events. One burst risks arriving as a single escape — or
    // as the `ESC ESC` meta prefix — and the difference is invisible from here.
    // The gap is the same shape as the nudge's, which learned the lesson first.
    // On the pty's own queue, not this task's clock: `write` only *queues*, so
    // sleeping here separates two `send`s and not the two bytes at the fd.
    let _ = pty.write(b"\x1b");
    let _ = pty.pause(std::time::Duration::from_millis(60));
    let _ = pty.write(b"\x1b");
    Ok(Json(json!({ "rewinding": id })))
}

/// Forget a session outright.
///
/// [`kill_session`] is the other answer and the usual one: it ends the process
/// and keeps the row, because the scrollback and the conversation are still
/// worth something. This is for the ones that are not — a run you started by
/// mistake, twelve dead rows in one worktree — so the record goes, and with it
/// the copy of the transcript the daemon made for itself at teardown.
///
/// A live session is killed first: deleting the record while its pty runs would
/// leave an agent working in a worktree with nothing in the rail pointing at it.
/// Its own exit watcher still runs and still releases the locks and the PR's run
/// slot, because it holds the pty handle rather than looking the session up
/// again.
///
/// Claude Code's own transcript under `~/.claude/projects` is deliberately left
/// alone. It is not the daemon's file, and `claude --resume` outside orchd still
/// reads it.
pub async fn delete_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    forget_session(&app, id).await?;
    Ok(Json(json!({ "deleted": id })))
}

/// End a session and drop its record. The body of [`delete_session`], shared with
/// [`discard_spawned`] so the agent's undo and the rail's delete cannot drift into
/// meaning different things.
async fn forget_session(app: &Arc<AppState>, id: SessionId) -> anyhow::Result<()> {
    let (pty, archived, workspace) = {
        let inner = app.inner.read().await;
        let s = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        (
            s.pty.clone(),
            s.archived_transcript.clone(),
            s.workspace.clone(),
        )
    };

    if let Some(h) = pty {
        // Escalating, and awaited, because the record goes below: an agent that
        // outlives its row has no watcher, no rail entry and nothing in the UI that
        // can reach it, so "best effort" here meant leaking a live agent whenever
        // the child declined `SIGHUP`. A process already gone returns immediately.
        h.kill_gracefully().await;
    }
    app.release_main(id).await;

    {
        let mut inner = app.inner.write().await;
        inner.end_rename_grants(id);
        inner.sessions.remove(&id);
    }
    // What the exit watcher does once a session leaves, which it skips when this
    // removed the record first: the processes, and main back to its base.
    crate::spawn::left_workspace(app, &workspace).await;
    if let Some(path) = archived {
        if let Err(e) = std::fs::remove_file(&path) {
            tracing::warn!("could not remove {}: {e}", path.display());
        }
    }

    // Persists the records without the deleted one, so it stays gone.
    app.notify().await;
    Ok(())
}

/// `orch kill` — end a session, unasked when the caller spawned it.
///
/// **The caller's own spawns go without a question**, which is what makes it safe
/// to put on the ask token: that token opens asking and spawning, and undoing a
/// spawn is the same authority. The record's `spawned_by` is the authorisation,
/// checked against the path's caller rather than trusted from the body.
///
/// **Any other session is a question to the person first**, through the ordinary
/// ask box, the same way `orch outside` asks: an agent only has to misread a uuid
/// once to aim at the conversation you are sitting in, and the rail's delete is
/// yours to press. The first call raises the ask and answers `asked`; the CLI waits
/// on it and calls again, and that second call spends the yes ([`approve`]).
/// The caller itself is refused outright: it could not wait on its own answer.
///
/// When the caller's own spawn cut a worktree, the tree goes too — a spawn you
/// regret otherwise leaves a checkout on disk with no row in the rail pointing at
/// it, which is a worse mess than the row was. Through the ordinary preflight, so a
/// tree with uncommitted or unpushed work refuses and *says so* while the session
/// is still gone. Never for a workspace that already existed, and never for
/// someone else's spawn: a yes here was about the session, not its tree, which is
/// also what the rail's delete leaves behind.
pub async fn discard_spawned(
    State(app): State<Arc<AppState>>,
    Path((id, child)): Path<(Uuid, Uuid)>,
    headers: axum::http::HeaderMap,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    if child == id {
        refuse!("{child} is this session; ask the person to close it in the app");
    }

    let (workspace, cut, mine) = {
        let mut inner = app.inner.write().await;
        let s = inner
            .sessions
            .get(&child)
            .ok_or_else(|| crate::state::no_such_session(child))?;
        let mine = s.spawned_by == Some(id);
        let (workspace, cut) = (s.workspace.clone(), s.spawn_cut_worktree);
        let label = s.label().unwrap_or("an untitled session").to_string();
        if !mine {
            let question = format!(
                "This session wants to end \"{label}\" in {workspace}, which it did not start. \
                 End it?"
            );
            let caller = inner
                .sessions
                .get_mut(&id)
                .ok_or_else(|| crate::state::no_such_session(id))?;
            if let Some(ask) = approve(
                caller,
                Approval::Kill(child),
                question,
                "The agent stops and its row goes, like the delete in the rail. \
                 Its worktree stays.",
            )? {
                drop(inner);
                app.notify().await;
                return Ok(Json(asked(ask)));
            }
        }
        (workspace, cut, mine)
    };

    forget_session(&app, child).await?;

    // Only once the record is gone: preflight refuses a workspace with a live
    // session, and the session it would be refusing for is the one just discarded.
    let mut out = json!({ "killed": child, "workspace": workspace });
    // `MAIN` cannot be the answer here — `spawn_cut_worktree` is never true of it —
    // but the placeholder can, for a record an older daemon left behind: the tree
    // used to be cut by `claude --worktree`, which reported its name only at
    // `SessionStart`. No spawner produces it now (see `spawn_worktree_session`), so
    // this arm is defensive. Teardown would refuse "unknown workspace …creating",
    // which reads as a broken command rather than "you were faster than the hook".
    if mine && cut && workspace != MAIN && workspace != spawn::PENDING_WORKTREE {
        match worktree::teardown(&app, &workspace).await {
            Ok(_) => out["removed"] = json!(workspace),
            // Not an error: the session is already gone and saying "kill failed"
            // would be false. The tree is still there and the reason is worth
            // reading, so it rides back as a note.
            Err(e) => out["kept"] = json!(format!("{e:#}")),
        }
    }
    Ok(Json(out))
}

/// The option values [`approve`] offers, and the ones a yes carries.
pub const APPROVE: &str = "approve";
/// A yes to this rename and to every later one of that session by the same caller.
/// Offered on a rename and on nothing else, because a name is the one thing here that
/// a wrong yes does not cost you.
pub const APPROVE_ALWAYS: &str = "approve-always";
pub const DECLINE: &str = "decline";

/// Spend a yes the person gave for exactly `act`, or put the question to them.
///
/// `None` is go ahead. `Some(ask)` is the id the caller now waits on, after which
/// it calls the same route again and lands here with the yes to spend. This is how
/// `orch kill`, `rename` and `teardown` reach what the caller did not spawn: the
/// ask token's own authority stops at its spawns, and past that the person decides.
pub(crate) fn approve(
    caller: &mut Session,
    act: Approval,
    question: String,
    detail: &str,
) -> Result<Option<Uuid>, ApiError> {
    if caller
        .approval_ask
        .as_ref()
        .is_some_and(|k| k.act == act && k.granted)
    {
        caller.approval_ask = None;
        return Ok(None);
    }
    if let Some(open) = &caller.interaction {
        if open.answer.is_none() {
            refuse_busy!("session {} is already asking something else", caller.id);
        }
    }
    let interaction = crate::model::Interaction {
        id: Uuid::new_v4(),
        thread_id: None,
        question,
        detail: Some(detail.to_string()),
        options: [
            Some(crate::model::InteractionOption {
                value: APPROVE.to_string(),
                label: "Allow it".to_string(),
                sub: "this once".to_string(),
                free: false,
            }),
            matches!(act, Approval::Rename(..)).then(|| crate::model::InteractionOption {
                value: APPROVE_ALWAYS.to_string(),
                label: "Allow every rename".to_string(),
                sub: "of that session, until one of the two closes".to_string(),
                free: false,
            }),
            Some(crate::model::InteractionOption {
                value: DECLINE.to_string(),
                label: "Refuse".to_string(),
                sub: "nothing changes".to_string(),
                free: false,
            }),
        ]
        .into_iter()
        .flatten()
        .collect(),
        asked_at: std::time::SystemTime::now(),
        answer: None,
        answer_text: None,
    };
    let ask_id = interaction.id;
    caller.interaction = Some(interaction);
    caller.approval_ask = Some(crate::model::ApprovalAsk {
        id: ask_id,
        act,
        granted: false,
    });
    caller.set_state(crate::model::State::YourTurn {
        since: std::time::SystemTime::now(),
        reason: crate::model::TurnReason::AskedAQuestion,
    });
    Ok(Some(ask_id))
}

/// What a route answers when it put an [`approve`] question instead of acting.
pub(crate) fn asked(ask: Uuid) -> serde_json::Value {
    json!({ "asked": true, "ask": ask })
}

// ---------------------------------------------------------------------------
// The interaction channel
// ---------------------------------------------------------------------------

/// How long one poll waits before answering "not yet".
///
/// A blocking tool call survives well past this — a real session was held for
/// 150s and resumed cleanly — but a bounded wait the agent loops on is strictly
/// safer than betting on where the ceiling is. Whatever kills a long call, the
/// agent asks again rather than losing the turn.
const WAIT_SECS: u64 = 60;

#[derive(Deserialize)]
pub struct AskBody {
    pub question: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    pub options: Vec<crate::model::InteractionOption>,
}

/// A running session asks you something and blocks on the answer.
///
/// The first thing that travels from an agent *back* to the UI. Hooks are one-way
/// observers and the only daemon-to-agent path is a pty write, so a question used
/// to mean printing into a terminal and hoping; this makes it a card you answer.
///
/// One question per session at a time, deliberately: a queue of them would be a
/// UI that hides what the agent is actually stuck on.
pub async fn ask(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<AskBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    if body.question.trim().is_empty() {
        refuse!("a question with no words");
    }
    if body.options.is_empty() {
        refuse!("a question with no options: the ask box renders buttons, not a prompt");
    }
    let interaction = crate::model::Interaction {
        id: Uuid::new_v4(),
        thread_id: body.thread_id,
        question: body.question,
        detail: body.detail,
        options: body.options,
        asked_at: std::time::SystemTime::now(),
        answer: None,
        answer_text: None,
    };
    let ask_id = interaction.id;
    {
        let mut inner = app.inner.write().await;
        let s = inner
            .sessions
            .get_mut(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        if let Some(open) = &s.interaction {
            if open.answer.is_none() {
                refuse_busy!("session {id} is already asking something else");
            }
        }
        s.interaction = Some(interaction);
        // Blocked on you is exactly what `YourTurn` means, so the rail, the
        // waitbar and the dot all say it without learning a new state. The clock
        // it starts is the one worth watching: how long the agent stood still.
        s.set_state(crate::model::State::YourTurn {
            since: std::time::SystemTime::now(),
            reason: crate::model::TurnReason::AskedAQuestion,
        });
    }
    app.notify().await;
    Ok(Json(json!({ "ask": ask_id })))
}

/// Block until the question is answered, or say "not yet".
///
/// The agent loops on this. `answered: false` is a normal outcome, not an error:
/// it means you have not decided yet, and the next call carries on waiting.
pub async fn ask_wait(
    State(app): State<Arc<AppState>>,
    Path((id, ask_id)): Path<(Uuid, Uuid)>,
    headers: axum::http::HeaderMap,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(WAIT_SECS);
    loop {
        // **Register for the wake before reading the answer.** `notify_waiters`
        // wakes only the futures that already exist, and `Notified` does not join
        // that list until it is polled — so creating it after the check drops the
        // answer that lands in between, and the caller waits out the whole deadline
        // for a question that is already answered. `enable` joins the list now.
        let wait = app.answered.notified();
        tokio::pin!(wait);
        wait.as_mut().enable();
        {
            let inner = app.inner.read().await;
            let s = inner
                .sessions
                .get(&id)
                .ok_or_else(|| crate::state::no_such_session(id))?;
            match &s.interaction {
                Some(i) if i.id == ask_id => {
                    if let Some(answer) = &i.answer {
                        return Ok(Json(json!({
                            "answered": true,
                            "answer": answer,
                            "text": i.answer_text,
                        })));
                    }
                }
                // Gone, or replaced by a later question: either way this one will
                // never be answered, and looping would hang the agent forever.
                _ => {
                    refuse!("question {ask_id} is no longer open on session {id}")
                }
            }
        }
        tokio::select! {
            _ = wait => {}
            _ = tokio::time::sleep_until(deadline) => {
                return Ok(Json(json!({ "answered": false })));
            }
        }
    }
}

/// Is this caller the agent whose session it claims to be?
///
/// The one place a credential other than the app token is accepted, so it is
/// deliberately narrow: it authenticates *this* session, for *these* routes, and
/// unlocks nothing else. The app token is taken as well, so the SPA and a test
/// can drive the same endpoints.
pub(crate) async fn ask_token_ok(
    app: &Arc<AppState>,
    id: Uuid,
    headers: &axum::http::HeaderMap,
) -> Result<(), ApiError> {
    let given = headers
        .get("x-orch-ask")
        .and_then(|v| v.to_str().ok())
        .or_else(|| headers.get("x-orch-token").and_then(|v| v.to_str().ok()))
        .unwrap_or_default();
    if given == app.token {
        return Ok(());
    }
    let inner = app.inner.read().await;
    let s = inner
        .sessions
        .get(&id)
        .ok_or_else(|| ApiError(crate::state::no_such_session(id)))?;
    if given.is_empty() || given != s.ask_token {
        refuse!("bad ask token for session {id}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The queue: what the page stages and one Send hands the agent
// ---------------------------------------------------------------------------

/// How long one `orch wait` poll holds on Codex before answering "not yet".
///
/// **Measured, and the reason this differs by agent** (`docs/refine.md`,
/// phase 0). Codex 0.166 hands a shell call back to the model after about thirty
/// seconds while it is still running, and whether the model then keeps polling is
/// its own choice — one run did, one ended the turn. So on Codex the call has to
/// finish first, and the agent runs `orch wait` again. Claude Code moves a long call
/// to the background and wakes the agent when it finishes, so there the CLI loops
/// inside one call on [`WAIT_SECS`] polls and the wait costs no turns at all.
const CODEX_WAIT_SECS: u64 = 20;

/// How long one inbox poll holds for this agent, and whether the CLI must then end
/// its call ([`CODEX_WAIT_SECS`] says why the two differ).
fn inbox_wait(agent: crate::agent::Agent) -> (u64, bool) {
    match agent {
        // Antigravity's own limit is not measured, and this answer is right for a
        // short one and only slower for a long one.
        crate::agent::Agent::Codex | crate::agent::Agent::Agy => (CODEX_WAIT_SECS, true),
        crate::agent::Agent::Claude => (WAIT_SECS, false),
    }
}

/// The session's queue as the page draws it: every item, and the counts.
pub async fn queue_get(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let inner = app.inner.read().await;
    if !inner.sessions.contains_key(&id) {
        return Err(crate::state::no_such_session(id).into());
    }
    let waiting = app.waiting_on_queue(id);
    let queue = inner.queues.get(&id).cloned().unwrap_or_default();
    Ok(Json(json!({
        "items": queue.items,
        "counts": queue.counts(waiting),
    })))
}

#[derive(Deserialize)]
pub struct QueueItemBody {
    pub source: String,
    #[serde(default, rename = "ref")]
    pub reference: String,
    pub text: String,
    /// Send this one at once rather than staging it: a skill started while the
    /// agent sits in `orch wait`, where typing into its terminal is refused.
    #[serde(default)]
    pub now: bool,
}

/// Stage an item for the session's agent, or send it at once.
pub async fn queue_add(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<QueueItemBody>,
) -> ApiResult<serde_json::Value> {
    let added = {
        let mut inner = app.inner.write().await;
        if !inner.sessions.contains_key(&id) {
            return Err(crate::state::no_such_session(id).into());
        }
        inner.with_queue(id, "stage an item", |q| {
            let r = q.add(
                &body.source,
                &body.reference,
                &body.text,
                body.now,
                crate::state::now_ms(),
            );
            let changed = r.is_ok();
            (r, changed)
        })
    };
    let item = added.map_err(|e| ApiError(anyhow::anyhow!(e)))?;
    if body.now {
        app.queue_sent.notify_waiters();
    }
    app.notify().await;
    Ok(Json(json!({ "item": item })))
}

/// Take a staged item back. A sent one is refused: it is the agent's now.
pub async fn queue_remove(
    State(app): State<Arc<AppState>>,
    Path((id, item)): Path<(Uuid, Uuid)>,
) -> ApiResult<serde_json::Value> {
    let removed = {
        let mut inner = app.inner.write().await;
        if !inner.sessions.contains_key(&id) {
            return Err(crate::state::no_such_session(id).into());
        }
        inner.with_queue(id, "remove an item", |q| {
            let r = q.remove(item);
            let changed = r.is_ok();
            (r, changed)
        })
    };
    removed.map_err(|e| ApiError(anyhow::anyhow!(e)))?;
    app.notify().await;
    Ok(Json(json!({ "removed": item })))
}

/// Send everything staged. An agent already in `orch wait` gets it now; one that
/// is not is told to run one ([`AppState::tell_unread_soon`]), and gets it from that.
pub async fn queue_send(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let sent = {
        let mut inner = app.inner.write().await;
        if !inner.sessions.contains_key(&id) {
            return Err(crate::state::no_such_session(id).into());
        }
        inner.with_queue(id, "send", |q| {
            let n = q.send();
            (n, n > 0)
        })
    };
    if sent == 0 {
        refuse!("nothing is staged to send");
    }
    app.queue_sent.notify_waiters();
    app.tell_unread_soon(id);
    lifecycle::wake_for_a_message(&app, id).await;
    app.notify().await;
    Ok(Json(json!({ "sent": sent })))
}

/// Counts an open `orch wait` for the snapshot, and stops counting it however the
/// call ends — answered, timed out, or dropped because the agent's connection went.
///
/// A `Drop` rather than a line after the loop, because axum drops the handler's
/// future when the client disconnects and no line after an `.await` runs then. The
/// count is a plain mutex for that reason (`AppState::queue_waiting`): the drop
/// changes it itself, and only the snapshot that follows is handed to a task.
struct Waiting {
    app: Arc<AppState>,
    id: Uuid,
}

impl Waiting {
    async fn begin(app: &Arc<AppState>, id: Uuid) -> Self {
        *app.queue_waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(id)
            .or_default() += 1;
        // **The guard exists before the first `.await`.** It was built after the
        // notify below, so a connection that dropped while that notify ran — a
        // snapshot and a records write, slow under load — took the future with it
        // before any guard existed, and the count stayed up for good: a session
        // reading as waiting until the next restart. The full suite caught it, at
        // the 100ms the test gives the wait to start.
        let guard = Self {
            app: app.clone(),
            id,
        };
        app.notify().await;
        guard
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        {
            let mut waiting = self
                .app
                .queue_waiting
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(n) = waiting.get_mut(&self.id) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    waiting.remove(&self.id);
                }
            }
        }
        // The snapshot is a courtesy: the count is already right, and the next
        // hook repaints the rail if no runtime is there to take this.
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let app = self.app.clone();
            rt.spawn(async move { app.notify().await });
        }
    }
}

/// `orch wait`: block until something is sent, or say "not yet".
///
/// `released: false` is a normal outcome. `hand_back` tells the CLI whether to end
/// its call now and let the agent run it again (Codex), or to poll again inside the
/// same call (Claude Code) — see [`CODEX_WAIT_SECS`].
pub async fn queue_inbox(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let agent = {
        let inner = app.inner.read().await;
        inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?
            .agent
    };
    let (secs, hand_back) = inbox_wait(agent);
    let _waiting = Waiting::begin(&app, id).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        // Registered before the look, for the reason `ask_wait` gives: a Send that
        // lands between the look and the wait must still wake this one.
        let wake = app.queue_sent.notified();
        tokio::pin!(wake);
        wake.as_mut().enable();
        let taken = {
            let mut inner = app.inner.write().await;
            if !inner.sessions.contains_key(&id) {
                return Err(crate::state::no_such_session(id).into());
            }
            let items = inner.with_queue(id, "deliver to the agent", |q| {
                let items = q.take_sent();
                let changed = !items.is_empty();
                (items, changed)
            });
            // Settled as it is delivered, under the same lock: the board then says
            // what was decided at exactly the moment the agent learns it.
            if !items.is_empty() {
                inner.with_refine(id, "settle answers", |b| {
                    let changed = b.as_mut().is_some_and(|b| b.settle(&items));
                    ((), changed)
                });
            }
            items
        };
        if !taken.is_empty() {
            app.notify().await;
            return Ok(Json(json!({ "released": true, "items": taken })));
        }
        tokio::select! {
            _ = wake => {}
            _ = tokio::time::sleep_until(deadline) => {
                return Ok(Json(json!({ "released": false, "hand_back": hand_back })));
            }
        }
    }
}

/// `orch wait-for`: block until another session is [`Session::at_rest`], or say
/// "not yet". Any session, because it only reads what `orch ls` already prints.
///
/// The daemon's own look rather than a loop over `orch ls` in the agent, which is a
/// turn per look and cannot see a prompt that is still to be typed.
pub async fn wait_at_rest(
    State(app): State<Arc<AppState>>,
    Path((id, child)): Path<(Uuid, Uuid)>,
    headers: axum::http::HeaderMap,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    if child == id {
        refuse!("{child} is this session, and its turn cannot end while it waits");
    }
    // Every state change publishes a snapshot, so that is the wake. Subscribed before
    // the first look, or a turn that ends in between waits out the deadline.
    let mut changed = app.events.subscribe();
    let (secs, hand_back) = {
        let inner = app.inner.read().await;
        let me = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        inbox_wait(me.agent)
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        {
            let inner = app.inner.read().await;
            let s = inner
                .sessions
                .get(&child)
                .ok_or_else(|| crate::state::no_such_session(child))?;
            if s.at_rest() {
                return Ok(Json(json!({ "at_rest": true, "state": s.state })));
            }
        }
        tokio::select! {
            // Lagged is a wake like any other: the look above reads the state itself.
            _ = changed.recv() => {}
            _ = tokio::time::sleep_until(deadline) => {
                return Ok(Json(json!({ "at_rest": false, "hand_back": hand_back })));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The refinement: the agent writes the board, the page answers through the queue
// ---------------------------------------------------------------------------

/// The page's view of the refinement: the board, and the session's queue beside it, so
/// one request draws the tab — which answers are staged is the queue's to say.
pub async fn refine_get(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let inner = app.inner.read().await;
    if !inner.sessions.contains_key(&id) {
        return Err(crate::state::no_such_session(id).into());
    }
    let waiting = app.waiting_on_queue(id);
    let queue = inner.queues.get(&id).cloned().unwrap_or_default();
    Ok(Json(json!({
        "board": inner.refinements.get(&id),
        "items": queue.items,
        "counts": queue.counts(waiting),
    })))
}

/// The questions of a round with every page they show checked against the
/// session's directory. Before the write lock, because it reads the disk.
async fn checked_pages(
    app: &AppState,
    id: Uuid,
    mut questions: Vec<crate::refine::Question>,
) -> Result<Vec<crate::refine::Question>, ApiError> {
    let cwd = app
        .inner
        .read()
        .await
        .sessions
        .get(&id)
        .ok_or_else(|| crate::state::no_such_session(id))?
        .cwd
        .clone();
    let checked = crate::proc::run_blocking("checking a refinement's pages", move || {
        crate::refine::check_pages(&cwd, &mut questions).map(|()| questions)
    })
    .await?;
    checked.map_err(|e| ApiError(anyhow::anyhow!(e)))
}

/// `orch refine new`: start a refinement, round 1.
pub async fn refine_new(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(mut body): Json<crate::refine::NewBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    body.questions = checked_pages(&app, id, body.questions).await?;
    let started = {
        let mut inner = app.inner.write().await;
        if !inner.sessions.contains_key(&id) {
            return Err(crate::state::no_such_session(id).into());
        }
        let started =
            inner.with_refine(
                id,
                "start a refinement",
                |b| match crate::refine::Board::start(b.as_ref(), body) {
                    Ok(board) => {
                        let summary = board.summary();
                        *b = Some(board);
                        (Ok(summary), true)
                    }
                    Err(e) => (Err(e), false),
                },
            );
        if started.is_ok() {
            inner.refine_starts.remove(&id);
        }
        started
    };
    let summary = started.map_err(|e| ApiError(anyhow::anyhow!(e)))?;
    app.notify().await;
    Ok(Json(json!({ "refine": summary })))
}

/// `orch refine patch`: a new round, replies to notes, or both.
pub async fn refine_patch(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(mut body): Json<crate::refine::PatchBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    body.questions = checked_pages(&app, id, body.questions).await?;
    let patched = {
        let mut inner = app.inner.write().await;
        if !inner.sessions.contains_key(&id) {
            return Err(crate::state::no_such_session(id).into());
        }
        inner.with_refine(id, "patch the refinement", |b| match b.as_mut() {
            None => (
                Err("no refinement here yet; start one with `orch refine new`".to_string()),
                false,
            ),
            Some(board) => match board.patch(body) {
                Ok(()) => (Ok(board.summary()), true),
                Err(e) => (Err(e), false),
            },
        })
    };
    let summary = patched.map_err(|e| ApiError(anyhow::anyhow!(e)))?;
    app.notify().await;
    Ok(Json(json!({ "refine": summary })))
}

#[derive(Deserialize)]
pub struct RefineFinishBody {
    #[serde(default)]
    pub plan: Option<String>,
}

/// `orch refine finish`: close the refinement, naming the plan the agent wrote.
pub async fn refine_finish(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<RefineFinishBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let finished = {
        let mut inner = app.inner.write().await;
        if !inner.sessions.contains_key(&id) {
            return Err(crate::state::no_such_session(id).into());
        }
        inner.with_refine(id, "finish the refinement", |b| match b.as_mut() {
            None => (Err("no refinement here to finish".to_string()), false),
            Some(board) => match board.finish(
                body.plan.filter(|p| !p.trim().is_empty()),
                crate::state::now_ms(),
            ) {
                Ok(()) => (Ok(board.summary()), true),
                Err(e) => (Err(e), false),
            },
        })
    };
    let summary = finished.map_err(|e| ApiError(anyhow::anyhow!(e)))?;
    app.notify().await;
    Ok(Json(json!({ "refine": summary })))
}

#[derive(Deserialize)]
pub struct RefineStartBody {
    #[serde(default)]
    pub topic: String,
}

/// The Refine tab's first click: start its skill in the session.
///
/// **Two ways in, because a waiting agent cannot be typed at.** An agent inside
/// `orch wait` is mid-turn, and a line typed then waits for a turn end that the
/// wait itself is holding off. So while it waits, the start travels as a queue item
/// sent at once, which `orch wait` returns; otherwise it is typed the way
/// [`tell_session`] types any message, asleep and mid-turn sessions included.
pub async fn refine_start(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<RefineStartBody>,
) -> ApiResult<serde_json::Value> {
    let topic = body.topic.trim();
    if topic.len() > 400 {
        refuse!("a topic is a line, not a page: keep it under 400 characters");
    }
    let (agent, waiting) = {
        let mut inner = app.inner.write().await;
        let s = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        let (agent, live) = (s.agent, s.state.is_live());
        // One refine at a time: a second line typed while the agent still reads the
        // first starts a second refine on top of it. Taken under the same lock as the
        // check, so two clicks cannot both pass.
        if live && inner.refine_starts.contains_key(&id) {
            refuse!("a refinement is already starting here; round 1 shows on the Refine tab once the agent writes it");
        }
        inner.refine_starts.insert(id, topic.to_string());
        (agent, app.waiting_on_queue(id))
    };
    let started = start_skill(&app, id, agent, topic, waiting).await;
    if started.is_err() {
        app.inner.write().await.refine_starts.remove(&id);
    }
    app.notify().await;
    started
}

/// Hand the skill line to the session: queued while it waits, typed otherwise.
async fn start_skill(
    app: &Arc<AppState>,
    id: Uuid,
    agent: crate::agent::Agent,
    topic: &str,
    waiting: bool,
) -> ApiResult<serde_json::Value> {
    let line = agent.skill_line("refine", topic);
    if waiting {
        let added = {
            let mut inner = app.inner.write().await;
            inner.with_queue(id, "start a skill", |q| {
                let r = q.add("start", "refine", &line, true, crate::state::now_ms());
                let changed = r.is_ok();
                (r, changed)
            })
        };
        added.map_err(|e| ApiError(anyhow::anyhow!(e)))?;
        app.queue_sent.notify_waiters();
        return Ok(Json(json!({ "started": line, "via": "queue" })));
    }
    let told = tell_session(
        State(app.clone()),
        Path(id),
        Json(TellBody {
            text: line.clone(),
            from: None,
        }),
    )
    .await?;
    Ok(Json(
        json!({ "started": line, "via": "terminal", "told": told.0 }),
    ))
}

#[derive(Deserialize)]
pub struct AnswerBody {
    pub ask: Uuid,
    pub answer: String,
    /// Required by an option that asked for words, refused by one that did not.
    #[serde(default)]
    pub text: Option<String>,
}

/// Your answer, which releases the tool call the agent is sitting in.
pub async fn answer(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<AnswerBody>,
) -> ApiResult<serde_json::Value> {
    {
        let mut inner = app.inner.write().await;
        let s = inner
            .sessions
            .get_mut(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        let open = s
            .interaction
            .as_mut()
            .filter(|i| i.id == body.ask)
            .ok_or_else(|| anyhow::anyhow!("session {id} is not asking {}", body.ask))?;
        // It stays here until the agent collects it, and a second window still shows the
        // box: its answer would replace the one you were told was given.
        if open.answer.is_some() {
            return Err(ApiError(
                Refusal::Busy("that question is already answered".into()).into(),
            ));
        }
        // Only what was offered. A free-text *value* would reach the agent as an
        // instruction nobody wrote a branch for; words are carried separately, by
        // an option that asked for them.
        let picked = open
            .options
            .iter()
            .find(|o| o.value == body.answer)
            .ok_or_else(|| anyhow::anyhow!("{} is not one of the options", body.answer))?;
        let text = body
            .text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty());
        if picked.free && text.is_none() {
            refuse!(
                "\"{}\" is the option that asks for words, and none were written",
                picked.label
            );
        }
        if !picked.free && text.is_some() {
            refuse!("\"{}\" takes no words", picked.label);
        }
        open.answer = Some(body.answer.clone());
        open.answer_text = text.map(str::to_string);
        /* A yes to the daemon's own worktree question, and only to that one: the
        ask id is compared rather than the option value, because an agent writes
        its own values in `orch ask` and could otherwise grant itself.

        The folder comes off the ask rather than out of the answer, for the same
        reason: the agent chose which path to ask about, but only this record
        says which one the question the user read was about. */
        if body.answer == OUTSIDE_ALLOW {
            if let Some(asked) = s.outside_ask.as_ref().filter(|a| a.id == body.ask) {
                let path = asked.path.clone();
                if !s.outside_granted(&path) {
                    s.outside_grants.push(path);
                }
            }
        }
        // The same rule for an `approve` question: only the daemon's own ask grants.
        if body.answer == APPROVE {
            if let Some(asked) = s.approval_ask.as_mut().filter(|k| k.id == body.ask) {
                asked.granted = true;
            }
        }
        let mut standing = None;
        if body.answer == APPROVE_ALWAYS {
            // Taken whole: the standing yes covers the call that follows, and a spare
            // single one would outlive it.
            if let Some(asked) = s.approval_ask.take_if(|k| k.id == body.ask) {
                if let Approval::Rename(target, _) = asked.act {
                    standing = Some(target);
                }
            }
        }
        // Answered, so it is going again. `Stop` will correct this if the turn
        // ends for real a moment later.
        s.set_state(crate::model::State::Working);
        if let Some(t) = standing.and_then(|t| inner.sessions.get_mut(&t)) {
            if !t.rename_grants.contains(&id) {
                t.rename_grants.push(id);
            }
        }
    }
    app.answered.notify_waiters();
    app.notify().await;
    Ok(Json(json!({ "answered": body.answer })))
}

#[derive(Deserialize)]
pub struct FileVerbBody {
    pub workspace: String,
    pub path: String,
    /// `stage`, `unstage` or `discard`.
    pub verb: String,
}

/// Stage a changed file, unstage it, or throw its working-tree changes away.
///
/// **The changed-files pane's right-click.** It reads `DiffFile::staged` and
/// `unstaged` to decide which verbs a row gets, so it offers only what exists —
/// most rows on a PR branch differ from the base because of a *commit* and get
/// none. That is presentation; the rules below are the daemon's, because the route
/// is reachable without the pane and a snapshot is a moment old by the time you
/// click.
///
/// Three refusals, and the middle one is the reason this is not just a git call:
///
/// * **A path that leaves the workspace.** `edit::resolve_in_workspace` is the one
///   spelling: relative, no `..`, and resolved under the root.
/// * **A session mid-turn in that workspace.** Staging or discarding under a
///   working agent changes what its next `git commit` picks up and what its next
///   read returns, which is the "changed underneath it" case `pre_edit`'s stale
///   notice exists for — and this one would be *your* doing rather than another
///   agent's. Refused rather than announced, because the fix is to wait a moment.
/// * **A verb the file has nothing for.** Asked of `git status` here rather than
///   trusted from the request: discarding a file with no working-tree change is a
///   no-op the user would read as the button not working, and staging one that is
///   already staged the same.
///
/// `Discard` is not undoable by git and the SPA confirms it by name. This side
/// refuses what it can and does not second-guess the rest: a confirmed discard is
/// an answer, not a suggestion.
pub async fn file_verb(
    State(app): State<Arc<AppState>>,
    Json(body): Json<FileVerbBody>,
) -> ApiResult<serde_json::Value> {
    use crate::git::FileVerb as V;
    let verb = match body.verb.as_str() {
        "stage" => V::Stage,
        "unstage" => V::Unstage,
        "discard" => V::Discard,
        other => refuse!("{other} is not a file verb"),
    };
    let Some(root) = app.workspace_path(&body.workspace).await else {
        refuse!("no such workspace: {}", body.workspace);
    };
    // Relative, no `..`, under the root — and the same call every other
    // client-named path in this daemon goes through. The bound here is the
    // *workspace*, not the checkout: `git stage` and `git discard` act on this
    // tree's index, so a path shared in from main is not a thing this verb can
    // mean — and the `strip_prefix` below already assumed as much.
    let path = crate::edit::resolve_in_workspace(&root, body.path.trim(), &root)?;
    let rel = path
        .strip_prefix(&root)
        .unwrap_or(&path)
        .to_string_lossy()
        .into_owned();

    if let Some(who) = app.busy_session_in(&body.workspace).await {
        refuse_busy!("{who} is mid-turn in {} — wait for it", body.workspace);
    }

    let (at, want) = (root.clone(), rel.clone());
    let has = crate::proc::run_blocking("reading the status", move || {
        crate::git::status_of(&at, &want)
    })
    .await??;
    let in_set = |set: &[crate::model::ChangedFile]| set.iter().any(|f| f.path == rel);
    let ok = match verb {
        V::Stage => in_set(&has.unstaged) || in_set(&has.untracked),
        V::Unstage => in_set(&has.staged),
        V::Discard => in_set(&has.unstaged),
    };
    if !ok {
        refuse!("{rel} has nothing to {}", body.verb);
    }

    let (at, p) = (root, rel.clone());
    crate::proc::run_blocking("the file verb", move || {
        crate::git::file_verb(&at, verb, &p)
    })
    .await??;
    // The pane is drawn from the reconcile, so it has to be the fresh one.
    let _ = app.reconcile(&body.workspace).await;
    Ok(Json(json!({ "done": body.verb, "path": rel })))
}

/// Text the drawer is handing to a session, and how much of it is allowed.
#[derive(Deserialize)]
pub struct TellBody {
    pub text: String,
    /// The device it was sent from, for one that is not this desktop.
    #[serde(default)]
    pub from: Option<String>,
}

/// How long a device's name may be: it is drawn beside a line.
const DEVICE_MAX: usize = 40;

fn device(name: Option<String>) -> Option<String> {
    let name: String = name?.trim().chars().take(DEVICE_MAX).collect();
    (!name.is_empty()).then_some(name)
}

/// A prompt is a line somebody reads, not a log. 8 KB is about 100 lines of build
/// output, which is more than the pane offers to send and far less than a ring
/// buffer holds (~3600 lines): a paste of that size is not a message, and it costs
/// the agent its context to be told so.
const TELL_MAX: usize = 8 * 1024;

/// Hand a session some text, as though you had typed it.
///
/// **The drawer's way of pointing at something.** A process pane holds the output
/// that explains what an agent just broke, and the only ways to get it across were
/// to retype it or to describe it. This types it, so it lands as an ordinary user
/// turn — which is what it is: you asked for it, and the transcript should say a
/// human said so.
///
/// The daemon owns *when*, because only it knows the session's state, and the
/// guards are [`nudge_sessions`]' with one target instead of every eligible one.
/// They are the whole safety story here:
///
/// * **Never into a working session, so it waits instead.** A keystroke mid-turn
///   is a stray line of input, and Claude Code takes `Enter` on a half-typed
///   prompt as a submit. The text goes in the inbox and `Stop` types it in: a
///   review is read while the agent works, so a refusal here was the common case.
/// * **Never into a permission prompt or an open question.** Both read a keystroke
///   as an answer — consent, or whichever choice is highlighted. Refused by name,
///   so a press that did nothing says why rather than looking broken.
/// * **Never into an archived one**, which has no pty at all.
///
/// The text is the *client's*, not read out of the ring buffer here, because the
/// useful payload is usually a selection and only the pane knows what you
/// highlighted. That is no wider a door than the app token already opens
/// (`nudge_sessions` takes arbitrary text too, for every session at once).
pub async fn tell_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<TellBody>,
) -> ApiResult<serde_json::Value> {
    let text = body.text.trim_end().to_string();
    if text.trim().is_empty() {
        refuse!("nothing to send");
    }
    if text.len() > TELL_MAX {
        refuse!(
            "that is {} KB — send a selection or the last lines, not the whole buffer",
            text.len() / 1024
        );
    }
    let line = sender::Waiting::new(text, device(body.from));
    let wait = |s: &mut Session, line: sender::Waiting| {
        s.draft.was_sent(&line.text);
        s.inbox.push(line);
    };

    if lifecycle::is_asleep(&app, id).await {
        app.with_session(id, |s| wait(s, line)).await;
        let waking = lifecycle::wake_for_a_message(&app, id).await;
        return Ok(Json(json!({ "told": false, "waking": waking })));
    }
    // The turn may have ended in between, and then the `Stop` that would have
    // delivered it has been and gone: `deliver_inbox` tries once now.
    if is_mid_turn(&app, id).await {
        app.with_session(id, |s| wait(s, line)).await;
        let told = app.deliver_inbox(id).await;
        if !told {
            // The context bar counts what waits, and nothing else would say it grew.
            app.notify().await;
        }
        return Ok(Json(json!({ "told": told, "queued": !told })));
    }
    app.type_line(id, &line).await?;
    Ok(Json(json!({ "told": true })))
}

/// Take a waiting line back. Its text is the answer, so it can be written on.
pub async fn take_back_line(
    State(app): State<Arc<AppState>>,
    Path((id, line)): Path<(Uuid, Uuid)>,
) -> ApiResult<serde_json::Value> {
    let line = app.take_back(id, line).await?;
    app.notify().await;
    Ok(Json(json!({ "text": line.text })))
}

#[derive(Deserialize)]
pub struct DraftBody {
    /// The revision this one was written on ([`crate::sender::Draft::rev`]).
    pub rev: u32,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub from: Option<String>,
}

/// The shared draft, and as `desk` what is in the agent's own prompt box: its text, and
/// whether that is all of it. `null` when no box can be read.
pub async fn drafts(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let (draft, desk) = app.drafts(id).await?;
    let desk = desk.map(|p| json!({ "text": p.text, "whole": p.whole }));
    Ok(Json(json!({ "draft": draft, "desk": desk })))
}

/// Write the shared draft. `saved` is `false` when it was changed elsewhere since, and
/// `draft` is then the newer one.
pub async fn write_draft(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<DraftBody>,
) -> ApiResult<serde_json::Value> {
    if body.text.len() > TELL_MAX {
        refuse!("that draft is longer than a line that can be sent");
    }
    let from = device(body.from);
    let (saved, draft) = app.write_draft(id, body.rev, body.text, from).await?;
    if saved {
        app.notify().await;
    }
    Ok(Json(json!({ "saved": saved, "draft": draft })))
}

/// See [`AppState::take_draft`].
pub async fn take_draft(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<DraftBody>,
) -> ApiResult<serde_json::Value> {
    let draft = app.take_draft(id, body.rev).await?;
    app.notify().await;
    Ok(Json(json!({ "draft": draft })))
}

/// See [`AppState::put_draft`].
pub async fn put_draft(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<DraftBody>,
) -> ApiResult<serde_json::Value> {
    let draft = app.put_draft(id, body.rev).await?;
    app.notify().await;
    Ok(Json(json!({ "draft": draft })))
}

#[derive(Deserialize)]
pub struct ThreadQuery {
    /// Whose offsets the other two are ([`crate::thread::Page::of`]).
    pub of: Option<String>,
    pub before: Option<u64>,
    pub after: Option<u64>,
}

/// A page of what was said in a session ([`crate::thread`]): the newest, the one before
/// an offset, or what came after one.
pub async fn thread(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(q): Query<ThreadQuery>,
) -> ApiResult<crate::thread::Page> {
    let at = q.before.or(q.after).is_some();
    let path = transcript_of(&app, id, at.then_some(q.of.as_deref())).await?;
    let read = move || match q.after {
        Some(at) => crate::thread::after(&path, at),
        None => crate::thread::before(&path, q.before),
    };
    let mut page = crate::proc::run_blocking("reading the conversation", read).await??;
    if let Some(s) = app.inner.read().await.sessions.get(&id) {
        page.name_senders(&s.sent);
    }
    Ok(Json(page))
}

#[derive(Deserialize)]
pub struct ThreadToolQuery {
    pub of: Option<String>,
    /// The offset of the block the call is in.
    pub at: u64,
    pub tool: String,
}

/// One tool call of [`thread`], with its input and its output.
pub async fn thread_tool(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(q): Query<ThreadToolQuery>,
) -> ApiResult<crate::thread::Opened> {
    let path = transcript_of(&app, id, Some(q.of.as_deref())).await?;
    let read = move || crate::thread::tool(&path, q.at, &q.tool);
    let opened = crate::proc::run_blocking("reading a tool call", read).await??;
    Ok(Json(opened.ok_or_else(|| {
        Refusal::Missing("there is no such tool call there".into())
    })?))
}

/// The transcript of a session, or of a conversation this daemon never started.
///
/// `of` is the conversation an offset was given for, when there is an offset. Another one
/// is refused, because the offset is a place in a file that is no longer the session's.
async fn transcript_of(
    app: &AppState,
    id: Uuid,
    of: Option<Option<&str>>,
) -> Result<std::path::PathBuf, ApiError> {
    let path = {
        let inner = app.inner.read().await;
        match inner.sessions.get(&id) {
            Some(s) => {
                let recorded = s.archived_transcript.as_deref().filter(|p| p.exists());
                let recorded = recorded.or(s.transcript_path.as_deref());
                crate::store::transcript_file(s.id, &s.cwd, recorded)
            }
            None => {
                let outside = inner.external.iter().find(|c| c.id == id);
                Some(
                    outside
                        .ok_or_else(|| crate::state::no_such_session(id))?
                        .transcript
                        .clone(),
                )
            }
        }
    };
    let path =
        path.ok_or_else(|| Refusal::Missing("nothing was said in that session yet".into()))?;
    if of.is_some_and(|of| of != Some(crate::thread::name(&path).as_str())) {
        return Err(Refusal::Busy("that session is in another conversation now".into()).into());
    }
    Ok(path)
}

#[derive(Deserialize)]
pub struct ChooseBody {
    /// Which question, from the session's `asking`.
    pub question: Uuid,
    /// Which of its options, counted from 0.
    pub option: usize,
}

/// Answer the agent's own multiple-choice question ([`AppState::choose`]). Not
/// [`answer`], which is for a question put through `orch ask`.
pub async fn choose(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<ChooseBody>,
) -> ApiResult<serde_json::Value> {
    let chosen = app.choose(id, body.question, body.option).await?;
    Ok(Json(json!({ "chosen": chosen })))
}

/// Stop the turn a session is in ([`AppState::interrupt`]). `stopped` is false when it
/// ended by itself first.
pub async fn interrupt(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let stopped = app.interrupt(id).await?;
    Ok(Json(json!({ "stopped": stopped })))
}

/// Working with a live pty: a dead one is `type_user_turn`'s to refuse by name.
async fn is_mid_turn(app: &Arc<AppState>, id: SessionId) -> bool {
    app.with_session(id, |s| {
        matches!(s.state, crate::model::State::Working)
            && s.pty.as_ref().is_some_and(|p| p.is_alive())
    })
    .await
    .unwrap_or(false)
}

/// The two option values [`allow_outside`] offers, and the one a yes carries.
///
/// Constants because three places have to agree on the spelling: the question,
/// the grant in [`answer`], and the words `orch outside` prints back.
pub const OUTSIDE_ALLOW: &str = "outside-allow";
pub const OUTSIDE_NO: &str = "outside-no";

#[derive(Deserialize)]
pub struct OutsideBody {
    /// What the agent was refused, named in the question so the answer is an
    /// informed one rather than a blanket yes.
    pub path: String,
}

/// Ask whether this session may run git outside its own worktree.
///
/// The other half of `guard::isolation`: the guard refuses by default and
/// its refusal names this command, so "not allowed" is a question rather than a
/// wall. It is the *ordinary* ask — the same `Interaction`, the same box in the
/// SPA, the same `/ask/:id/wait` the agent already polls — because a second
/// permission mechanism beside that one is how two of them come to disagree.
///
/// The grant is remembered on the session and nowhere else, so it lasts exactly as
/// long as the conversation in front of you; `Session::outside_grants` says why a
/// restart asks again.
///
/// **One question per folder.** A yes covers the path it names and what is under
/// it and nothing else, so a session already let out to one checkout is asked
/// again about the next. That is the whole point of naming the path in the
/// question: an answer about `/repo` was never an answer about anywhere else.
pub async fn allow_outside(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<OutsideBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let path = body.path.trim().to_string();
    if path.is_empty() {
        refuse!("name the path you were refused");
    }
    /* **Absolute, and folded, because the grant is *compared* — not stored and
    forgotten.** `guard::isolation` judges paths it has resolved against the
    command's own cwd, so a grant kept as the agent's literal `../other` or `.`
    matches nothing it will ever be asked about. And the loop that leaves is
    silent: `outside_granted` matches the same literal string, so every later
    `orch outside ../other` short-circuits to `allowed` without a question being
    raised, while the guard goes on refusing. The agent then retries a permission
    it believes it holds.
    Refused rather than resolved here, because *this* process is the daemon and
    resolving against its cwd would invent a path in the wrong tree — and the
    refusal the agent was handed already names an absolute one. */
    if !std::path::Path::new(&path).is_absolute() {
        refuse!("{path} is not an absolute path — ask about the one the refusal named");
    }
    let path = crate::guard::fold(std::path::Path::new(&path))
        .to_string_lossy()
        .into_owned();
    {
        let inner = app.inner.read().await;
        let s = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        // Already yes for this folder: asking again would spend attention on a
        // decision that is still in force. Covered by an outer grant counts, since
        // that is exactly what the outer yes said.
        if s.outside_granted(std::path::Path::new(&path)) {
            return Ok(Json(json!({ "allowed": true, "asked": false })));
        }
    }
    let interaction = crate::model::Interaction {
        id: Uuid::new_v4(),
        thread_id: None,
        question: format!(
            "This session works in one worktree, and it wants to run git in {path}. \
             Allow that folder for the rest of this session?"
        ),
        // What the guard protects, in the words of the thing that could go wrong.
        detail: Some(
            "Changing another checkout from here can move a branch the app is \
             tracking, or leave main on a branch nothing recorded."
                .to_string(),
        ),
        options: vec![
            crate::model::InteractionOption {
                value: OUTSIDE_ALLOW.to_string(),
                label: "Allow it".to_string(),
                // Both limits, because both are the reason a yes here is a small
                // thing to say: this folder only, and this session only.
                sub: "this folder and below, until the session ends".to_string(),
                free: false,
            },
            crate::model::InteractionOption {
                value: OUTSIDE_NO.to_string(),
                label: "Keep it in its worktree".to_string(),
                sub: "the guard goes on refusing".to_string(),
                free: false,
            },
        ],
        asked_at: std::time::SystemTime::now(),
        answer: None,
        answer_text: None,
    };
    let ask_id = interaction.id;
    {
        let mut inner = app.inner.write().await;
        let s = inner
            .sessions
            .get_mut(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        if let Some(open) = &s.interaction {
            if open.answer.is_none() {
                refuse_busy!("session {id} is already asking something else");
            }
        }
        s.interaction = Some(interaction);
        // The ask that may grant it, and the folder it grants: `answer` can then
        // tell this question from one the agent wrote itself, and knows what a yes
        // is about — see `Session::outside_ask`.
        s.outside_ask = Some(crate::model::OutsideAsk {
            id: ask_id,
            path: std::path::PathBuf::from(&path),
        });
        s.set_state(crate::model::State::YourTurn {
            since: std::time::SystemTime::now(),
            reason: crate::model::TurnReason::AskedAQuestion,
        });
    }
    app.notify().await;
    Ok(Json(
        json!({ "allowed": false, "asked": true, "ask": ask_id }),
    ))
}

/// The folders this session has been let out to, which is what the guard reads
/// per git command.
///
/// A read the guard makes before it refuses anything, so it is cheap on purpose:
/// no git, no disk, one map lookup.
///
/// It answers the *list* rather than a yes or no, because the rule needs to know
/// which folders: `orch guard push` used to drop the worktree from its `Call` on a
/// blanket yes, and that cannot express "this checkout but not that one".
pub async fn outside_allowed(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let inner = app.inner.read().await;
    let s = inner
        .sessions
        .get(&id)
        .ok_or_else(|| crate::state::no_such_session(id))?;
    let paths: Vec<String> = s
        .outside_grants
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    Ok(Json(json!({ "paths": paths })))
}

#[derive(Deserialize)]
pub struct SpawnBody {
    /// An *existing* workspace to work in, which must have no live session. Absent
    /// means a fresh worktree: one session per tree holds here as everywhere.
    #[serde(default)]
    pub workspace: Option<String>,
    /// Ask for a fresh worktree, which is what an unnamed spawn gets anyway.
    ///
    /// **Accepted, and redundant since the default changed.** It used to switch
    /// the spawn from the caller's own tree to a new one; now every spawn without
    /// a `workspace` cuts a tree, so this only ever refuses being sent beside a
    /// `workspace` ("not both"). Kept because `orch new --worktree` sends it and a
    /// script written against the old shape should not start failing.
    #[serde(default)]
    pub worktree: bool,
    /// What to call that worktree. Absent means the daemon names it.
    #[serde(default)]
    pub name: Option<String>,
    /// Another project of the app to start it in, by its name on the rail. Asks
    /// the person first; see [`crate::elsewhere`].
    #[serde(default)]
    pub project: Option<String>,
    /// Typed into the new session once it is up. Without one it sits at a prompt.
    #[serde(default)]
    pub prompt: Option<String>,
    /// The model and effort to run on, the agent's default when absent.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

#[derive(Deserialize)]
pub struct MessageBody {
    /// The session to tell.
    pub to: Uuid,
    pub text: String,
}

/// One agent tells another something (`orch tell`): queued, and typed in as a
/// turn once the receiver is idle. See [`AppState::message_session`].
pub async fn message_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<MessageBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let text = body.text.trim();
    if text.is_empty() {
        refuse!("nothing to send");
    }
    if text.len() > TELL_MAX {
        refuse!("that is {} KB; a message is a few lines", text.len() / 1024);
    }
    let delivered = app.message_session(id, body.to, text).await?;
    if !delivered {
        // The context bar counts what waits, and nothing else would say it grew.
        app.notify().await;
    }
    let waking = lifecycle::wake_for_a_message(&app, body.to).await;
    Ok(Json(json!({ "delivered": delivered, "waking": waking })))
}

/// What waits for a session's turn to end, for the header's "N prompts queued" to
/// show before anything is typed in. Read-only: sending them is
/// [`deliver_inbox`], a press of its own.
pub async fn queued_prompts(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let inner = app.inner.read().await;
    let s = inner
        .sessions
        .get(&id)
        .ok_or_else(|| crate::state::no_such_session(id))?;
    let texts: Vec<&str> = s.inbox.iter().map(|l| l.text.as_str()).collect();
    // The daemon's own notes are not among these: nobody wrote them, so nobody takes one
    // back.
    let lines: Vec<_> = s
        .inbox
        .iter()
        .filter(|l| !l.text.starts_with(crate::state::DAEMON_NOTE))
        .map(|l| json!({ "id": l.id, "text": l.text, "from": l.from }))
        .collect();
    Ok(Json(json!({ "prompts": texts, "lines": lines })))
}

/// The overlap card's "Send now": type a session's waiting messages in, past the
/// state check. See [`AppState::deliver_inbox_now`].
pub async fn deliver_inbox(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    app.deliver_inbox_now(id).await?;
    app.notify().await;
    Ok(Json(json!({ "delivered": true })))
}

/// The Conflicts card's "Tell them now". See [`AppState::tell_overlaps_now`].
pub async fn tell_overlaps_now(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let told = app.tell_overlaps_now(id).await?;
    app.notify().await;
    Ok(Json(json!({ "told": told })))
}

/// The Stacked card's "Restack now": you asked, so a pushed branch is restacked
/// and force-pushed with a lease too. See [`AppState::restack_now`].
pub async fn restack_workspace(
    State(app): State<Arc<AppState>>,
    Path(workspace): Path<String>,
) -> ApiResult<serde_json::Value> {
    app.restack_now(&workspace).await?;
    Ok(Json(json!({ "restacked": workspace })))
}

/// The Stacked card's "Rebase the stack": the whole stack onto the upstream
/// ref, bottom first. See [`AppState::rebase_stack_of`].
pub async fn rebase_stack(
    State(app): State<Arc<AppState>>,
    Path(workspace): Path<String>,
) -> ApiResult<serde_json::Value> {
    app.rebase_stack_of(&workspace).await?;
    Ok(Json(json!({ "rebased": workspace })))
}

/// One session starts another.
///
/// Authenticated by the caller's own ask token, so the daemon knows who asked and
/// an agent cannot spawn on behalf of a session it is not. The child gets a token
/// of its own and can spawn in turn — deliberately, since a session that can hand
/// work off is the point — which is exactly why the headroom check in
/// `spawn_session` is not optional: recursion plus no limit is how a machine dies.
pub async fn spawn_from_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<SpawnBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;

    // The caller's agent as well: a session handing work on hands it to its own
    // kind, which is the one whose skills and habits the prompt was written for.
    let agent = {
        let inner = app.inner.read().await;
        inner
            .sessions
            .get(&id)
            .map(|s| s.agent)
            .ok_or_else(|| crate::state::no_such_session(id))?
    };

    let launch = launch_of(&body);
    // Before anything is cut: a value the agent refuses is a session that exits
    // the moment it starts, and nothing here would say so.
    if let Err(why) = launch.check(agent) {
        refuse!("{why}");
    }

    let named = trimmed(&body.workspace);
    // Two names for one place is a request nobody can honour, and guessing which
    // half was meant is how a fixer ends up in the tree you were reading.
    if named.is_some() && body.worktree {
        refuse!("name a workspace or ask for a worktree, not both");
    }

    /* **Another project is a question to the person first, every time.** The ask
    token's authority is this checkout: a session that could start agents in every
    repo the app has open, unasked, is a session that can reach work nobody pointed
    it at. The lookup comes before the question, so an unknown name is refused
    rather than asked about; and naming your own project is just a spawn. */
    if let Some(project) = trimmed(&body.project) {
        let found = crate::elsewhere::find(
            app.cfg.host_origin.as_deref(),
            &app.cfg.main_checkout,
            &project,
        )
        .await
        .map_err(ApiError)?;
        if let Some(to) = found {
            let forwarded = crate::elsewhere::Forwarded {
                agent: Some(agent),
                workspace: named.clone(),
                name: trimmed(&body.name),
                prompt: trimmed(&body.prompt),
                model: launch.model.clone(),
                effort: launch.effort.clone(),
                from: None,
            };
            {
                let mut inner = app.inner.write().await;
                let where_ = match &forwarded.workspace {
                    Some(w) => format!("{project}'s {w}"),
                    None => format!("a new worktree in {project}"),
                };
                let what = forwarded
                    .prompt
                    .as_deref()
                    .map(|p| format!(", to: \"{}\"", p.chars().take(200).collect::<String>()))
                    .unwrap_or_default();
                let question =
                    format!("This session wants to start a session in {where_}{what}. Start it?");
                let caller = inner
                    .sessions
                    .get_mut(&id)
                    .ok_or_else(|| crate::state::no_such_session(id))?;
                if let Some(ask) = approve(
                    caller,
                    Approval::Spawn(project.clone(), forwarded.clone()),
                    question,
                    "It runs in that project, on this session's agent, and shows in that \
                     project's rail. This session cannot end or rename it afterwards.",
                )? {
                    drop(inner);
                    app.notify().await;
                    return Ok(Json(asked(ask)));
                }
            }
            app.notify().await;
            let mut out = crate::elsewhere::spawn(to, forwarded)
                .await
                .map_err(ApiError)?;
            out["project"] = json!(project);
            return Ok(Json(out));
        }
    }

    let (child, workspace, path) = spawn_here(
        &app,
        agent,
        named.as_deref(),
        trimmed(&body.name).as_deref(),
        trimmed(&body.prompt).map(sender::Waiting::from),
        launch,
    )
    .await?;
    {
        let mut inner = app.inner.write().await;
        if let Some(s) = inner.sessions.get_mut(&child) {
            // What makes this spawn undoable — see `discard_spawned`. Recorded on the
            // child rather than kept as a list on the parent, so the answer survives
            // the parent being forgotten and cannot go stale.
            s.spawned_by = Some(id);
            s.spawn_cut_worktree = named.is_none();
        }
    }
    app.notify().await;
    Ok(Json(
        json!({ "session": child, "workspace": workspace, "path": path }),
    ))
}

/// Another checkout's daemon starting a session here, after its own session's
/// person said yes ([`crate::elsewhere`]), or the host for a phone. On the app token,
/// which only the host and the page hold; no `spawned_by`, because the caller is not a
/// session of this daemon.
pub async fn spawn_for_another_project(
    State(app): State<Arc<AppState>>,
    Json(body): Json<crate::elsewhere::Forwarded>,
) -> ApiResult<serde_json::Value> {
    let launch = crate::agent::Launch {
        model: trimmed(&body.model),
        effort: trimmed(&body.effort),
    };
    let agent = match body.agent {
        Some(agent) => agent,
        None => app.agent_for(None).await?,
    };
    if let Err(why) = launch.check(agent) {
        refuse!("{why}");
    }
    let (child, workspace, path) = spawn_here(
        &app,
        agent,
        trimmed(&body.workspace).as_deref(),
        trimmed(&body.name).as_deref(),
        trimmed(&body.prompt).map(|text| sender::Waiting::new(text, device(body.from))),
        launch,
    )
    .await?;
    app.notify().await;
    Ok(Json(
        json!({ "session": child, "workspace": workspace, "path": path }),
    ))
}

fn trimmed(v: &Option<String>) -> Option<String> {
    v.as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(String::from)
}

fn launch_of(body: &SpawnBody) -> crate::agent::Launch {
    crate::agent::Launch {
        model: trimmed(&body.model),
        effort: trimmed(&body.effort),
    }
}

/// Start a session in this checkout: in the named workspace, which must exist and
/// be free, or in a fresh worktree. Answers its id, workspace and path.
pub(crate) async fn spawn_here(
    app: &Arc<AppState>,
    agent: crate::agent::Agent,
    named: Option<&str>,
    name: Option<&str>,
    prompt: Option<sender::Waiting>,
    launch: crate::agent::Launch,
) -> Result<(Uuid, String, String), ApiError> {
    // An unknown name is an error, and it now says what the names *are*. The old
    // message ("unknown workspace dependabot-management-api") reads as a rule you
    // have to go and discover, when the list that would settle it is one read away.
    if let Some(w) = named {
        let known = app.inner.read().await;
        if !known.workspaces.contains_key(w) {
            let mut names: Vec<&str> = known.workspaces.keys().map(String::as_str).collect();
            names.sort_unstable();
            refuse!(
                "unknown workspace {w} — known: {}. Use worktree:true to cut a new one",
                names.join(", ")
            );
        }
    }

    /* **A fresh worktree unless a workspace is named, and a named one must be
    free.** The default used to be the caller's own tree, "a hand with what you
    are doing" — the one route that put two live agents in one worktree. Every
    other route refuses that (`refuse_if_occupied`), and a restart then resumed
    only one of the pair (`first_per_workspace`), so the helper vanished with
    nothing said; both sessions were also credited with every PR on the branch.
    Main was already a fresh worktree here, because the caller holds it. */
    let child = match named {
        Some(w) => {
            refuse_if_occupied(app, w, None).await?;
            spawn::spawn_session_with(app, w, None, spawn::Source::New(agent), launch, prompt)
                .await?
        }
        None => spawn::spawn_worktree_session_with(app, name, agent, None, launch, prompt).await?,
    };
    // Read back off the record rather than echoed, because when the default cut a
    // worktree the caller never named it and has no other way to learn where its
    // request landed. It can still be the `…creating` placeholder for a record an
    // older daemon left behind — the tree used to be cut by `claude --worktree`,
    // which reported its name only at `SessionStart` — but no spawner produces one
    // now.
    //
    // The path comes back for the same reason the workspace does, one step further:
    // a bare id told the caller nothing about *where*, so confirming a spawn went
    // where you meant took a second call.
    let (workspace, path) = app
        .inner
        .read()
        .await
        .sessions
        .get(&child)
        .map(|s| (s.workspace.clone(), s.cwd.to_string_lossy().into_owned()))
        .unwrap_or_default();
    Ok((child, workspace, path))
}

#[derive(Deserialize)]
pub struct ProcessBody {
    /// Which configured process to start. A name, never a command — see below.
    pub name: String,
}

/// One session starts a managed process in its own workspace.
///
/// The agent-facing half of the drawer's restart button, and the same shape as
/// `spawn_from_session`: authenticated by the caller's own ask token, acting on the
/// workspace the caller is actually in. An agent asked to bring the stack up should
/// not have to tell you to press a button.
///
/// **A name, never a command.** §12 refuses a generic "run this" endpoint, and this
/// is not one by a different door: the name is resolved against the processes this
/// workspace *declares* in config, and anything else is refused with the list of
/// what it could have meant. So the reachable set is exactly what the drawer shows,
/// which is the property that makes handing it to an agent unremarkable.
///
/// Refused when it is already running, rather than restarting it the way the
/// drawer's button does. The button is yours, pressed while looking at the tab; an
/// agent killing a watch you are reading, halfway through its own turn, is a
/// different act — and "it is already up" is what the agent needed to know anyway.
pub async fn process_from_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<ProcessBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;

    let workspace = {
        let inner = app.inner.read().await;
        inner
            .sessions
            .get(&id)
            .map(|s| s.workspace.clone())
            .ok_or_else(|| crate::state::no_such_session(id))?
    };

    let spec = app
        .cfg
        .managed_spec(&workspace, &body.name)
        .ok_or_else(|| {
            let known = managed_names(&app, &workspace);
            anyhow::anyhow!(
                "{workspace} declares no process called {}; it has {}",
                body.name,
                if known.is_empty() {
                    "none at all".to_string()
                } else {
                    known.join(", ")
                }
            )
        })?;

    {
        let inner = app.inner.read().await;
        let alive = inner.workspaces.get(&workspace).is_some_and(|w| {
            w.processes.iter().any(|p| {
                p.name == spec.name && p.pty.as_ref().is_some_and(|h| h.exit_code().is_none())
            })
        });
        if alive {
            refuse!("{} is already running in {workspace}", spec.name);
        }
    }

    let process = crate::managed::start_managed(&app, &workspace, &spec).await?;
    app.notify().await;
    Ok(Json(json!({ "process": process, "workspace": workspace })))
}

/// `orch stop`: the other half of [`process_from_session`], on the same terms: a name
/// this workspace declares, in the caller's own workspace.
///
/// Never a shell, which is a person's. The tab stays, as it does when the last session
/// leaves, so its output can still be read and its button can start it again.
pub async fn stop_process_from_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<ProcessBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let (workspace, pty) = {
        let inner = app.inner.read().await;
        let s = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        let running = inner.workspaces.get(&s.workspace).and_then(|w| {
            w.processes
                .iter()
                .filter(|p| p.name == body.name && matches!(p.kind, ProcKind::Managed { .. }))
                .find_map(|p| p.pty.clone().filter(|h| h.exit_code().is_none()))
        });
        (s.workspace.clone(), running)
    };
    let Some(pty) = pty else {
        refuse!("no process called {} is running in {workspace}", body.name);
    };
    // Outside the lock: a `stop_command` may take seconds.
    crate::managed::stop_managed(&app, &workspace, &body.name, &pty).await;
    app.notify().await;
    Ok(Json(
        json!({ "stopped": body.name, "workspace": workspace }),
    ))
}

/// What Continue types into a session the restart stopped: `continue`, and
/// what to start again when the restart killed work it had out, so the agent
/// does not have to work out that its monitor is gone.
///
/// A background shell is said apart and with a condition: it may be a dev server
/// nobody needs back, where a monitor is always something the agent waited on.
pub(crate) fn continue_text(kinds: &[String], not_resumed: &[String], shell_lost: bool) -> String {
    const SHELL: &str = "your background command, so start it again if you still need it";
    /* What Claude Code itself said did not come back first, in its own words; a
    kind the hook gave is left out when one of those already names it, so an
    Artifact page's monitor is not said twice as "monitor". */
    let mut all: Vec<String> = not_resumed.to_vec();
    for k in kinds {
        if !all
            .iter()
            .any(|n| n.to_lowercase().contains(&k.to_lowercase()))
        {
            all.push(k.clone());
        }
    }
    let kinds = all.as_slice();
    let named = match kinds {
        [] if shell_lost => return format!("continue: the restart stopped {SHELL}"),
        [] => return "continue".to_string(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    let them = if kinds.len() == 1 { "it" } else { "them" };
    let mut text = format!("continue: the restart stopped your {named}, so start {them} again");
    if shell_lost {
        text.push_str(&format!(". It also stopped {SHELL}"));
    }
    text
}

#[derive(Deserialize)]
pub struct NudgeBody {
    /// What to type. Defaults to [`continue_text`], per session.
    #[serde(default)]
    pub text: Option<String>,
}

/// Type one word into every session that is sitting waiting on you.
///
/// After a restart the rail comes back full of agents that were mid-something and
/// are now parked at an empty prompt. Poking each one by hand is the tax on
/// auto-resume being any good, so this pays it once.
///
/// **A session showing a permission prompt is skipped**, and that is the whole
/// safety of it: that prompt takes a keystroke as an answer, so typing into it
/// would be approving something on your behalf, chosen by whichever option
/// happens to be under the cursor. Skipped and named, rather than nudged and
/// hoped for.
pub async fn nudge_sessions(
    State(app): State<Arc<AppState>>,
    Json(body): Json<NudgeBody>,
) -> ApiResult<serde_json::Value> {
    let asked = body
        .text
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);

    let (targets, held) = {
        let inner = app.inner.read().await;
        let mut targets = Vec::new();
        let mut held = Vec::new();
        for s in inner.sessions.values() {
            let Some(pty) = s.pty.clone().filter(|p| p.is_alive()) else {
                continue;
            };
            // Nothing to continue: a session that has never had a turn would take
            // the word as its opening instruction, which is not what anyone
            // pressing this meant. `has_conversation`, the rule the snapshot sends
            // as `has_transcript`, so the strip's count is what this reaches.
            if !s.has_conversation() {
                continue;
            }
            // Working, starting, failing: not waiting on you, so not yours to
            // interrupt — a nudge into a running turn is a stray line of input.
            // Which is why only `YourTurn` is looked at at all.
            if let crate::model::State::YourTurn { reason, .. } = &s.state {
                // `Ready` and owing one: relaunched with an unfinished turn
                // behind it, or a finished one whose background shell the restart
                // killed, and never prompted since, which is the one state
                // where "continue" is both true and what you meant.
                //
                // The word is a real instruction that lands in the transcript, so
                // the other waiting states are wrong targets rather than merely
                // unnecessary ones. A finished turn would be told to invent more
                // work; a thread asking you something would get a non-answer; a
                // permission prompt or a question takes the keystroke as consent.
                match reason {
                    // And only one the restart took something from. A conversation
                    // that had finished before it comes back at the same empty
                    // prompt, and "continue" there invents the next piece of work.
                    crate::model::TurnReason::Ready if s.owes_a_continue() => targets.push((
                        s.id,
                        pty,
                        (s.left_kinds.clone(), s.shell_lost),
                        (s.cwd.clone(), s.transcript_path.clone()),
                    )),
                    // Both take a keystroke as an answer: a permission prompt as
                    // consent, a question as whichever choice is highlighted.
                    // Named rather than skipped, so pressing the button does not
                    // quietly leave the sessions that most need you behind.
                    r if r.awaits_an_answer() => {
                        held.push(s.label().unwrap_or(&s.workspace).to_string());
                    }
                    _ => {}
                }
            }
        }
        (targets, held)
    };

    let nudged: Vec<String> = targets.iter().map(|(id, ..)| id.to_string()).collect();
    for (n, (id, pty, (kinds, shell_lost), (cwd, recorded))) in targets.into_iter().enumerate() {
        let asked = asked.clone();
        tokio::spawn(async move {
            // The transcript is read here, off the lock and off the runtime: what
            // Claude Code said did not resume is only in there.
            let text = match asked {
                Some(text) => text,
                None => {
                    let gone =
                        crate::proc::run_blocking("reading what did not resume", move || {
                            crate::store::not_resumed(id, &cwd, recorded.as_deref())
                        })
                        .await
                        .unwrap_or_default();
                    continue_text(&kinds, &gone, shell_lost)
                }
            };
            // Staggered, the way auto-resume staggers its spawns: four agents all
            // being typed into on the same tick is four prompt boxes competing for
            // the same instant, and one of them swallowed the return.
            tokio::time::sleep(std::time::Duration::from_millis(250 * n as u64)).await;
            crate::state::send_line(&pty, &text);
        });
    }
    Ok(Json(json!({ "nudged": nudged, "held": held })))
}

/// Resume an archived session.
///
/// A live worktree resumes trivially — relaunch with cwd set to the recorded
/// path. A torn-down one is rebuilt here from its recovery record (branch and
/// `head_sha`) at the same absolute path, then relaunched; if HEAD has moved on
/// since, that is reported as a warning rather than refused (§2). Only a
/// transcript-only session — branch gone, commit unreachable — cannot resume.
pub async fn resume_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let (session, warning) = lifecycle::revive(&app, id).await?;
    Ok(Json(json!({ "session": session, "warning": warning })))
}

/// What a restart route may be told. Optional, for the reason [`AdoptOutside`]
/// gives: a bare `curl -X POST` should get the ordinary answer.
#[derive(Default, Deserialize)]
pub struct RestartAsk {
    /// Take the session back out of the queue instead.
    #[serde(default)]
    pub cancel: bool,
}

/// Respawn one session on the `claude` installed now, once it is safe to.
///
/// Answers at once with what was queued; [`crate::restart::run_due`] does the
/// respawn, now if the session is at its prompt and when its turn ends if not.
pub async fn restart_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    body: Option<Json<RestartAsk>>,
) -> ApiResult<serde_json::Value> {
    if body.is_some_and(|Json(b)| b.cancel) {
        crate::restart::cancel(&app, id).await?;
        return Ok(Json(json!({ "cancelled": true })));
    }
    Ok(Json(serde_json::to_value(
        crate::restart::queue(&app, crate::restart::Which::One(id)).await?,
    )?))
}

/// Put one session to sleep now: the rail menu's sleep. [`crate::sleep::now`]
/// says which sessions may go.
pub async fn sleep_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    crate::sleep::now(&app, id).await?;
    Ok(Json(json!({ "asleep": true })))
}

/// What "restart all" may be told.
#[derive(Default, Deserialize)]
pub struct RestartAll {
    /// Only the sessions an upgrade left behind — the agent bar's button.
    #[serde(default)]
    pub stale: bool,
    /// And of these, only this agent's: the one the bar names.
    #[serde(default)]
    pub agent: Option<crate::agent::Agent>,
}

/// The same for every live session in this checkout — what a `mise up` of Claude
/// Code wants, without quitting the app.
pub async fn restart_sessions(
    State(app): State<Arc<AppState>>,
    body: Option<Json<RestartAll>>,
) -> ApiResult<serde_json::Value> {
    let which = match body {
        Some(Json(b)) if b.stale => crate::restart::Which::Stale(b.agent),
        _ => crate::restart::Which::All,
    };
    Ok(Json(serde_json::to_value(
        crate::restart::queue(&app, which).await?,
    )?))
}

/// Look again for conversations this daemon did not start.
///
/// The archive fold asks for this when you open it, because the poller behind
/// [`crate::state::AppState::rescan_external`] runs on a minute and a list that is
/// a minute stale is a list missing the terminal you just closed. Cheap by
/// construction: a `read_dir` per workspace and a `stat` per file, since an
/// unchanged transcript keeps the title the last scan read.
pub async fn refresh_external(State(app): State<Arc<AppState>>) -> ApiResult<serde_json::Value> {
    // `found` rather than `external`: that name is an array of conversations
    // everywhere else, and a count under it reads as an empty list to anything
    // that looks.
    let found = app.rescan_external().await;
    Ok(Json(json!({ "found": found })))
}

/// Continue a conversation this daemon did not start.
///
/// The sibling of [`resume_session`] for the rows `store::external_conversations`
/// finds: a `claude` somebody ran in a terminal in this checkout. There is no
/// record to revive, so there is nothing to rebuild either: the tree it was in is
/// a live workspace or it would not have been listed. The whole of it is a
/// spawn with `--resume`, which resolves a conversation by id wherever the file
/// sits. From the next snapshot on it is an ordinary session with an ordinary row.
///
/// **It cannot tell whether that conversation is still open somewhere.** A shell's
/// `claude` reports nothing to the daemon, so the only evidence is an mtime, and
/// two agents appending to one transcript is a real way to lose turns. The recency
/// is handed back as a warning rather than a refusal: the daemon does not know, and
/// the person who opened the terminal does.
#[derive(Default, Deserialize)]
pub struct AdoptOutside {
    /// Take it over although the transcript was written to moments ago. The rail
    /// asks before it sends this; see [`resume_external`].
    #[serde(default)]
    pub force: bool,
}

pub async fn resume_external(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    // Optional, because the safe answer is the default one and a POST with no body
    // at all is how this route is reached by hand. Required, it answered a bare
    // `curl -X POST` with a content-type complaint rather than with the refusal
    // that was the whole point of the call.
    body: Option<Json<AdoptOutside>>,
) -> ApiResult<serde_json::Value> {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    /* Two clicks are two spawns of the same conversation id, and nothing further
    down stops them: the record does not exist until the spawn inserts it, so the
    "already one of ours" check above passes twice, and `refuse_if_occupied` finds
    no live session either. The claim is held for the whole adoption and released
    by the guard on every path out. */
    let Some(_claim) = app.try_claim(format!("adopt:{id}")) else {
        refuse_busy!(
            "conversation {} is already being taken over",
            crate::model::short_id(&id)
        );
    };
    let (workspace, last_used, was_on) = {
        let inner = app.inner.read().await;
        // A record means the archive has a row of its own for it, and that row
        // rebuilds the worktree where this one assumes it stands.
        if inner.sessions.contains_key(&id) {
            refuse!(
                "session {} is one of this daemon's own; resume it from its row",
                crate::model::short_id(&id)
            );
        }
        let Some(found) = inner.external.iter().find(|c| c.id == id) else {
            refuse!(
                "no conversation {} in this checkout's transcripts",
                crate::model::short_id(&id)
            );
        };
        // Listed from `~/.codex` whatever this checkout has installed, so the
        // refusal a new session gets from `agent_for` is needed here too.
        inner.installed(found.agent)?;
        (
            found.workspace.clone(),
            found.last_used,
            found.branch.clone(),
        )
    };
    /* **Asked before anything is written, not warned about afterwards.** The spawn
    itself appends to that transcript — `store::clear_worktree_pin`, whose own doc
    says never to do that beside a live agent — so by the time a warning could be
    composed the file has already been written to. The daemon cannot see a shell's
    `claude` at all (no pty here, no hook, no pid it knows), so the mtime is the
    whole of the evidence and the person who opened the terminal is the one who
    knows. `ExternalView::may_be_live` is what lets the rail ask rather than
    discover this as a refusal. */
    if !body.force && crate::store::recently_active(last_used) {
        refuse!(
            "conversation {} was written to moments ago and may still be open in a terminal; \
             close it first, or adopt it anyway",
            crate::model::short_id(&id)
        );
    }
    refuse_if_occupied(&app, &workspace, Some(id)).await?;
    let new_id = spawn::spawn_session(&app, &workspace, None, spawn::Source::Resume(id)).await?;
    let now_on = {
        let mut inner = app.inner.write().await;
        /* Out of the list the moment it has a record, or the rail draws it twice —
        once as a live session and once as an outside conversation — until the next
        scan. The scan itself filters on exactly this, so this is the same rule
        applied a minute earlier rather than a second answer. */
        inner.external.retain(|c| c.id != id);
        inner
            .workspaces
            .get(&workspace)
            .and_then(|w| w.tree.branch.clone())
    };
    /* The drift `revive` warns about, for a conversation with no recovery record to
    compare against. A worktree path is reused — `ensure_pr_worktree` puts every run
    of `pr-16` in one tree — so its transcript directory collects every conversation
    that path ever held, and adopting one can drop an agent that remembers one
    branch into a tree checked out for another. The transcript's own `gitBranch` is
    what makes the comparison possible. */
    let warning = match (was_on, now_on) {
        (Some(was), Some(now)) if was != now => Some(format!(
            "this conversation was working on {was}; {workspace} is on {now} now"
        )),
        _ => None,
    };
    Ok(Json(json!({ "session": new_id, "warning": warning })))
}

/// Branch off a conversation instead of continuing it.
///
/// The new run starts with the whole conversation behind it and writes to an id
/// of its own, so the original is still sitting there to come back to. That is
/// the "same context, new direction" case (§2) — reading the answer, then asking
/// for something else, without losing the version that got you there.
///
/// **In a worktree of its own.** Sharing the parent's tree made "new direction"
/// a lie: two agents editing one checkout, and whichever wrote last decided what
/// the other was looking at. `--resume` resolves a session by id wherever it was
/// recorded, not by working directory, so the fork carries the conversation into
/// a tree the parent has never touched.
///
/// That also makes a fork cheaper than a resume: nothing has to be rebuilt, so a
/// conversation whose branch is long gone can still be forked.
///
/// A session started as a [`Pass`] forks like any other. It
/// used to resume instead, on the reasoning that a run cut a fresh worktree from
/// upstream and so would come back on the wrong code — but "fork" that silently
/// continues one conversation is the worse surprise, and the new tree is the
/// answer to two agents in one checkout either way.
pub async fn fork_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let (had_a_turn, agent) = {
        let inner = app.inner.read().await;
        let s = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        // Before the worktree is cut, which `spawn_session` asking would be after.
        inner.installed(s.agent)?;
        s.may_fork()?;
        (s.has_conversation(), s.agent)
    };
    // Refuse before a worktree is cut, not after the fork dies in it. A fork
    // replays the conversation with `--resume`, so a session that never had a turn
    // forks into an instant exit — and `spawn_worktree_session` would have done a
    // real `git worktree add` first, leaving a fresh tree holding a dead session.
    // The SPA greys the menu item on the same bit, but a stale snapshot or a direct
    // call reaches here regardless, which is why the guard lives on this side too.
    if !had_a_turn {
        refuse!(
            "session {} has no conversation yet — nothing to fork",
            crate::model::short_id(&id)
        );
    }
    let new_id = spawn::spawn_worktree_session(&app, None, agent, Some(id)).await?;
    Ok(Json(
        json!({ "session": new_id, "warning": None::<String> }),
    ))
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct ShellBody {
    /// Typed into the new shell once it is up, and not run: a `! command` an agent
    /// printed and you clicked.
    #[serde(default)]
    pub input: Option<String>,
}

pub async fn new_shell(
    State(app): State<Arc<AppState>>,
    Path(workspace): Path<String>,
    body: Option<Json<ShellBody>>,
) -> ApiResult<serde_json::Value> {
    let input = body
        .and_then(|Json(b)| b.input)
        .filter(|i| !i.trim().is_empty());
    /* **Typed, never run, and the refusal is what holds that.** A newline or a
    carriage return is Enter to a shell, so a command carrying one would run the
    moment it landed, from a plain click on a line of agent output. Every control
    character goes with them: an escape sequence is keys too. */
    if let Some(i) = &input {
        if i.chars().any(char::is_control) {
            refuse!("a command with a line break or a control character in it is not typed");
        }
        if i.len() > 2000 {
            refuse!("that is not one command");
        }
    }
    let id = crate::managed::spawn_shell(&app, &workspace).await?;
    if let Some(text) = input {
        let pty = {
            let inner = app.inner.read().await;
            inner
                .workspaces
                .get(&workspace)
                .and_then(|w| w.processes.iter().find(|p| p.id == id))
                .and_then(|p| p.pty.clone())
        };
        if let Some(pty) = pty {
            // After the shell has drawn its prompt: typed into a shell still
            // reading its rc files, the line lands before the prompt and reads as
            // output rather than as what you are about to run.
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                let _ = pty.write(text.as_bytes());
            });
        }
    }
    Ok(Json(json!({ "process": id })))
}

/// Upgrade the agent binary, reporting through the bar that offered it.
///
/// Deliberately not a blocking call: mise fetches and unpacks, so the button
/// answers at once and the bar follows the run through the snapshot
/// (`update::UpgradeRun`). A failure keeps the *end* of the output, which is
/// the part that says why — an upgrade that fails silently behind a toast is worse
/// than no button.
///
/// Not a drawer process, which is where this used to run. The drawer is one
/// workspace's processes and upgrading the agent belongs to no workspace, so from
/// any worktree the run was invisible while main's drawer grew a tab that was not
/// main's process at all.
///
/// Safe to press with sessions running, which is the whole reason it is a button:
/// mise installs into a versioned directory and repoints, so a running `claude`
/// keeps the image it loaded. Sessions in flight finish on the old version; the
/// next one spawned gets the new. Nothing is restarted and nothing is asked of
/// you afterwards.
///
/// Refuses when the poller has not found an update, rather than running `mise
/// upgrade` on a hunch — the tool name comes from what mise reported, so without
/// that there is nothing to name. And refuses a second run while one is going,
/// because two `mise upgrade`s of one tool race over the same install directory.
pub async fn upgrade_agent(State(app): State<Arc<AppState>>) -> ApiResult<serde_json::Value> {
    upgrade(&app, crate::update::Subject::Agent).await
}

/// Both upgrade routes, which differ only in their subject.
///
/// The refusals, the claim and the answer are `update::start_upgrade`'s; this is
/// the HTTP shape over it. Two copies is how one of them would keep a fix the
/// other got, and the reporting here has already been got wrong once.
async fn upgrade(
    app: &Arc<AppState>,
    subject: crate::update::Subject,
) -> ApiResult<serde_json::Value> {
    let v = crate::update::start_upgrade(app, subject)
        .await
        .map_err(|why| ApiError(anyhow::anyhow!(why)))?;
    Ok(Json(json!({ "from": v.from, "to": v.to })))
}

/// The same for the two dismiss routes.
async fn dismiss(
    app: &Arc<AppState>,
    subject: crate::update::Subject,
) -> ApiResult<serde_json::Value> {
    crate::update::dismiss(app, subject)
        .await
        .map_err(|why| ApiError(anyhow::anyhow!(why)))?;
    Ok(Json(json!({ "dismissed": true })))
}

/// Upgrade the app itself to the release the bar is offering.
///
/// The sibling of [`upgrade_agent`], and everything it says about pressing a
/// button that runs `mise upgrade` holds here too — with one difference that runs
/// the other way. Upgrading the agent is invisible to what is running; upgrading
/// *this* is not applied at all until the app restarts, because the process
/// serving you is the old build and mise installs beside it. So a finished run
/// reports "restart", and the button becomes the restart.
///
/// Refuses when there is no update, when the install is not mise's (nothing to
/// name in `mise upgrade`), and when a run is already going.
pub async fn upgrade_app(State(app): State<Arc<AppState>>) -> ApiResult<serde_json::Value> {
    upgrade(&app, crate::update::Subject::App).await
}

/// Look for a newer release now, rather than at the next hourly check.
///
/// The keyboard pane's button. It records what it finds exactly as the poller
/// does, so a newer release raises the same bar with the same Upgrade button; this
/// answers only so the button can say "up to date" or why it could not tell.
/// In any build, unlike the poller: a working tree always compares as behind,
/// which is noise every hour and an honest answer to a person who asked.
pub async fn check_for_update(State(app): State<Arc<AppState>>) -> ApiResult<serde_json::Value> {
    let found = crate::update::check_release(&app).await?;
    Ok(Json(json!({
        "current": env!("CARGO_PKG_VERSION"),
        "latest": found.latest,
        "newer": found.newer,
        "offer": found.offer,
    })))
}

/// Put the app upgrade's report away. [`dismiss_agent_upgrade`]'s sibling, and
/// refuses mid-run for the same reason.
pub async fn dismiss_app_upgrade(State(app): State<Arc<AppState>>) -> ApiResult<serde_json::Value> {
    dismiss(&app, crate::update::Subject::App).await
}

/// Put a finished upgrade's report away.
///
/// Daemon-side rather than a flag in the SPA, because the report is: a bar
/// dismissed in one window and back on the next reload is the same bar arguing
/// with you. Refuses while the run is going — there is nothing to dismiss yet, and
/// clearing it would leave the button enabled beside a running `mise upgrade`.
pub async fn dismiss_agent_upgrade(
    State(app): State<Arc<AppState>>,
) -> ApiResult<serde_json::Value> {
    dismiss(&app, crate::update::Subject::Agent).await
}

/// The names that workspace could start, for an error worth reading.
fn managed_names(app: &Arc<AppState>, workspace: &str) -> Vec<String> {
    app.cfg
        .processes_for(workspace)
        .iter()
        .map(|s| s.name.clone())
        .collect()
}

pub async fn restart_process(
    State(app): State<Arc<AppState>>,
    Path((workspace, name)): Path<(String, String)>,
) -> ApiResult<serde_json::Value> {
    let spec = app
        .cfg
        .managed_spec(&workspace, &name)
        .ok_or_else(|| anyhow::anyhow!("no managed process {name} for {workspace}"))?;

    let existing = {
        let inner = app.inner.read().await;
        inner.workspaces.get(&workspace).and_then(|w| {
            w.processes
                .iter()
                .find(|p| p.name == name)
                .and_then(|p| p.pty.clone())
        })
    };
    if let Some(h) = existing {
        // Through the stop path, or a restart of a `docker compose exec` watcher
        // leaves the old one running in the container and starts a second beside it.
        crate::managed::stop_managed(&app, &workspace, &name, &h).await;
    }

    let id = crate::managed::start_managed(&app, &workspace, &spec).await?;
    Ok(Json(json!({ "process": id })))
}

pub async fn close_process(
    State(app): State<Arc<AppState>>,
    Path(proc_id): Path<String>,
) -> ApiResult<serde_json::Value> {
    // Found under the read lock and stopped without it: `stop_managed` awaits a
    // bounded command, and holding the write lock across that would freeze every
    // snapshot for as long as the stop takes.
    let found = {
        let inner = app.inner.read().await;
        inner.workspaces.values().find_map(|w| {
            w.processes
                .iter()
                .find(|p| p.id == proc_id)
                .map(|p| (w.id.clone(), p.name.clone(), p.pty.clone()))
        })
    };
    if let Some((workspace, name, Some(h))) = found {
        crate::managed::stop_managed(&app, &workspace, &name, &h).await;
    }
    let mut inner = app.inner.write().await;
    for w in inner.workspaces.values_mut() {
        w.processes.retain(|p| p.id != proc_id);
    }
    drop(inner);
    app.notify().await;
    Ok(Json(json!({ "closed": proc_id })))
}

// ---------------------------------------------------------------------------
// Workspaces
// ---------------------------------------------------------------------------

/// An idle workspace's changed files, as last measured: what the snapshot leaves
/// out (`WorkspaceView::changed_omitted`). Read from memory, no git: the list is
/// the one the sweep already holds.
pub async fn workspace_changed(
    State(app): State<Arc<AppState>>,
    Path(workspace): Path<String>,
) -> ApiResult<serde_json::Value> {
    let inner = app.inner.read().await;
    let w = inner
        .workspaces
        .get(&workspace)
        .ok_or_else(|| anyhow::anyhow!("unknown workspace {workspace}"))?;
    Ok(Json(json!({ "changed": w.tree.changed })))
}

pub async fn reconcile(
    State(app): State<Arc<AppState>>,
    Path(workspace): Path<String>,
) -> ApiResult<serde_json::Value> {
    app.reconcile(&workspace).await?;
    app.notify().await;
    Ok(Json(json!({ "reconciled": workspace })))
}

pub async fn preflight(
    State(app): State<Arc<AppState>>,
    Path(workspace): Path<String>,
) -> ApiResult<worktree::Preflight> {
    Ok(Json(worktree::preflight(&app, &workspace).await?))
}

pub async fn teardown(
    State(app): State<Arc<AppState>>,
    Path(workspace): Path<String>,
) -> ApiResult<worktree::Preflight> {
    Ok(Json(worktree::teardown(&app, &workspace).await?))
}

#[derive(Deserialize)]
pub struct TeardownBody {
    pub workspace: String,
}

/// `orch teardown <workspace>`: the same teardown as the rail's button, reached
/// on the ask token.
///
/// **A worktree a session you spawned works or worked in goes unasked**, the rule
/// `orch kill` and `rename` hold: an ask token reaches what it brought into being.
/// Any other worktree is a question to the person first ([`approve`]), so an agent
/// tidying up cannot take a person's parked tree away without them saying so. Then
/// the button's own preflight, so a live session, a dirty tree or an unpushed
/// commit refuses here exactly as it refuses a right-click, and main is never a
/// worktree. Closed to agents until #10, which left bulk cleanup to
/// `git worktree remove` by hand, and that skips the transcript archive and the
/// recovery record the preflight exists to write.
///
/// The preflight runs *before* the question too: a yes to a teardown that would
/// refuse anyway spends the person's attention on nothing.
///
/// The one refusal an agent will meet that a person does not: its own workspace
/// holds a live session, itself. The help says so, because the preflight's
/// wording ("a live session") reads as somebody else's.
pub async fn teardown_from_session(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<TeardownBody>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let spawned_there = app
        .inner
        .read()
        .await
        .sessions
        .values()
        .any(|s| s.spawned_by == Some(id) && s.workspace == body.workspace);
    if !spawned_there {
        // Refused here with the same words teardown would use, unasked.
        if worktree::preflight(&app, &body.workspace).await?.refuses() {
            return Ok(Json(json!(
                worktree::teardown(&app, &body.workspace).await?
            )));
        }
        let mut inner = app.inner.write().await;
        let caller = inner
            .sessions
            .get_mut(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        if let Some(ask) = approve(
            caller,
            Approval::Teardown(body.workspace.clone()),
            format!(
                "This session wants to remove the worktree {}, which no session it started works in. Remove it?",
                body.workspace
            ),
            "The same as the rail's remove: transcripts are archived first and the \
             sessions stay resumable. Its checks already passed.",
        )? {
            drop(inner);
            app.notify().await;
            return Ok(Json(asked(ask)));
        }
    }
    Ok(Json(json!(
        worktree::teardown(&app, &body.workspace).await?
    )))
}

// ---------------------------------------------------------------------------
// Diff (§5)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct DiffQuery {
    pub workspace: String,
    #[serde(default)]
    pub base: crate::diff::Base,
    #[serde(default)]
    pub pr_base: Option<String>,
}

async fn base_for(
    app: &Arc<AppState>,
    q: &DiffQuery,
) -> Result<(std::path::PathBuf, String), ApiError> {
    let path = app
        .workspace_path(&q.workspace)
        .await
        .ok_or_else(|| anyhow::anyhow!("unknown workspace {}", q.workspace))?;
    // Off the runtime: `resolve_base` shells out to git, and every diff click and
    // every editor open comes through here.
    let base = {
        let (at, which) = (path.clone(), q.base);
        let (upstream, pr_base) = (app.cfg.upstream_ref.clone(), q.pr_base.clone());
        crate::proc::run_blocking("resolving the diff base", move || {
            crate::diff::resolve_base(&at, which, &upstream, pr_base.as_deref())
        })
        .await??
    };
    Ok((path, base))
}

pub async fn diff_summary(
    State(app): State<Arc<AppState>>,
    Query(q): Query<DiffQuery>,
) -> ApiResult<crate::diff::DiffSummary> {
    let (path, base) = base_for(&app, &q).await?;
    // Main's tree holds every worktree, which its untracked rows must not list.
    let exclude = searchable(&app, &q.workspace)
        .await
        .ok()
        .and_then(|(_, e)| e);
    // Off the runtime: a `git diff` over the changeset, per click.
    Ok(Json(
        crate::proc::run_blocking("the diff summary", move || {
            let mut sum = crate::diff::summary(&path, &base)?;
            /* The pane's git verbs are drawn from these two, and this route serves
            the very same rows the rail's list does — so leaving them unset made
            one file offer `stage` in one pane and nothing in the other. One more
            git child per click, on a request that has already run two diffs.
            Degraded rather than fatal: the diff is what was asked for. */
            // The same status gives the untracked rows, one per file.
            match crate::git::status(&path, exclude.as_deref(), crate::git::Untracked::Each) {
                Ok(set) => {
                    crate::diff::mark_worktree_state(&mut sum.files, &set);
                    crate::diff::add_untracked(&mut sum.files, &set.untracked, 500);
                }
                Err(e) => tracing::warn!("no git verbs on this diff: {e:#}"),
            }
            Ok::<_, anyhow::Error>(sum)
        })
        .await??,
    ))
}

/// The commits the changes pane counts, for its header: the same base as
/// [`diff_summary`], so the list and the files under it cannot disagree.
pub async fn diff_commits(
    State(app): State<Arc<AppState>>,
    Query(q): Query<DiffQuery>,
) -> ApiResult<Vec<crate::diff::Commit>> {
    let (path, base) = base_for(&app, &q).await?;
    // Off the runtime: a `git log`, once per mode switch and per new commit.
    Ok(Json(
        crate::proc::run_blocking("the diff's commits", move || {
            crate::diff::commits(&path, &base)
        })
        .await??,
    ))
}

/// What the search overlay asks for: a workspace, and the query itself.
#[derive(Deserialize)]
pub struct SearchQuery {
    pub workspace: String,
    #[serde(flatten)]
    pub find: crate::search::Query,
}

/// Every matching line in one workspace's working tree.
pub async fn search(
    State(app): State<Arc<AppState>>,
    Query(q): Query<SearchQuery>,
) -> ApiResult<crate::search::Matches> {
    let (root, exclude) = searchable(&app, &q.workspace).await?;
    // Off the runtime: the walk is blocking and owns a thread pool while it runs.
    Ok(Json(
        crate::proc::run_blocking("the search", move || {
            crate::search::search(&root, exclude.as_deref(), &q.find)
        })
        .await??,
    ))
}

/// What the archive filter asks for: the word, and nothing else.
///
/// No workspace, unlike [`SearchQuery`]: the archive is the checkout's, and a past
/// conversation's worktree may not exist any more.
#[derive(Deserialize)]
pub struct ArchiveQuery {
    pub find: String,
}

/// Which of this checkout's conversations said this, live or past, and what
/// they said.
///
/// **The slow half of the rail's filter.** The rail filters the names itself, out
/// of the snapshot it already holds, and asks this for the rest — so a keystroke
/// costs nothing and this answers when it answers. Live sessions are read too:
/// the filter sits over the whole rail, and "which session was that" is asked of
/// the running ones as often as of the past ones.
///
/// Only what people wrote counts, which is [`crate::store::first_spoken_match`]:
/// searching the tool output as well matches nearly every conversation and tells
/// you nothing about any of them.
pub async fn search_archive(
    State(app): State<Arc<AppState>>,
    Query(q): Query<ArchiveQuery>,
) -> ApiResult<serde_json::Value> {
    let needle = q.find.trim().to_ascii_lowercase();
    /* One character matches everything and costs a full read of every transcript in
    the checkout. The page debounces, but the first keystroke of every search
    would still land here, so the refusal is on this side as well. */
    if needle.chars().count() < 2 {
        return Ok(Json(json!({ "hits": [] })));
    }

    /* Everything the rail lists: the daemon's own conversations, live and
    finished, and the ones it never started. Collected under the lock and scanned
    outside it — the read holds up every other request, and this walks megabytes.
    A live transcript is read as it stands; a line still being written is simply
    not a match yet. */
    let files: Vec<(Uuid, std::path::PathBuf)> = {
        let inner = app.inner.read().await;
        inner
            .sessions
            .values()
            .filter_map(|s| {
                let recorded = s
                    .archived_transcript
                    .as_deref()
                    .or(s.transcript_path.as_deref());
                crate::store::transcript_file(s.id, &s.cwd, recorded).map(|p| (s.id, p))
            })
            .chain(inner.external.iter().map(|c| (c.id, c.transcript.clone())))
            .collect()
    };

    // Off the runtime: this is `std::fs` over every file in the list.
    let hits = crate::proc::run_blocking("the archive search", move || {
        files
            .into_iter()
            .filter_map(|(id, path)| {
                crate::store::first_spoken_hit(&path, &needle)
                    .map(|(who, line)| json!({ "id": id, "line": line, "who": who }))
            })
            .collect::<Vec<_>>()
    })
    .await?;

    Ok(Json(json!({ "hits": hits })))
}

/// A modifier-click: which file it happened in, and the word under the pointer.
#[derive(Deserialize)]
pub struct DefQuery {
    pub workspace: String,
    /// The file the symbol was clicked in. Its extension is what names the
    /// language — a symbol has none of its own.
    pub path: String,
    pub symbol: String,
}

/// Where a symbol looks like it is defined.
///
/// **Empty is a normal answer**, not an error: an unknown extension, a word that
/// is not an identifier, or a definition the shapes do not describe. The page
/// falls back to an ordinary search for the symbol, which is what was wanted.
pub async fn definitions(
    State(app): State<Arc<AppState>>,
    Query(q): Query<DefQuery>,
) -> ApiResult<crate::search::Matches> {
    let (root, exclude) = searchable(&app, &q.workspace).await?;
    // Off the runtime: the same walk `search` runs.
    Ok(Json(
        crate::proc::run_blocking("looking for a definition", move || {
            crate::symbols::definitions(
                &root,
                exclude.as_deref(),
                std::path::Path::new(&q.path),
                &q.symbol,
            )
        })
        .await??,
    ))
}

/// A file's text, sent by the page that already holds it.
#[derive(Deserialize)]
pub struct StructureBody {
    /// Names the language, by its extension. Nothing is read from it.
    pub path: String,
    pub text: String,
}

/// The folds and the outline of the text the viewer has on screen.
///
/// **The text comes with the request** rather than being read again here: the
/// page fetched it a moment ago, and it may be a scratchpad file no workspace
/// holds. So this needs no workspace and touches no disk.
pub async fn structure(Json(body): Json<StructureBody>) -> ApiResult<crate::structure::Structure> {
    // Off the runtime: a parse of a large file is milliseconds of CPU.
    Ok(Json(
        crate::proc::run_blocking("reading a file's structure", move || {
            crate::structure::structure(std::path::Path::new(&body.path), &body.text)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub struct PathsQuery {
    pub workspace: String,
    /// One folder, listed on its own: one the full list left out as too big (see
    /// [`crate::search::left_out`]), or any folder of a list cut off at its cap.
    /// See [`crate::search::paths_under`].
    #[serde(default)]
    pub under: Option<String>,
}

/// Every file in one workspace, for the name search.
///
/// Fetched once per workspace rather than per keystroke — the page does the
/// matching, because a subsequence rank over a list this size is cheaper than a
/// round trip.
pub async fn paths(
    State(app): State<Arc<AppState>>,
    Query(q): Query<PathsQuery>,
) -> ApiResult<crate::search::Paths> {
    let (root, exclude) = searchable(&app, &q.workspace).await?;
    // Off the runtime: a whole-tree walk.
    Ok(Json(
        crate::proc::run_blocking("listing the paths", move || match q.under.as_deref() {
            Some(under) => crate::search::paths_under(&root, exclude.as_deref(), under),
            None => crate::search::paths(&root, exclude.as_deref()),
        })
        .await??,
    ))
}

/// Where a workspace's search starts, and what it must not descend into.
///
/// **Main's tree contains every worktree**, so it carries the same exclude
/// `git::status` and the changed-files pane take (§2); a worktree carries none.
/// Both routes ask through here rather than each deciding, because one of them
/// forgetting is a search that quietly answers for other people\'s sessions.
async fn searchable(
    app: &Arc<AppState>,
    workspace: &str,
) -> Result<(std::path::PathBuf, Option<String>), ApiError> {
    let inner = app.inner.read().await;
    let w = inner
        .workspaces
        .get(workspace)
        .ok_or_else(|| anyhow::anyhow!("unknown workspace {workspace}"))?;
    let exclude = w.is_main().then(|| app.cfg.worktrees_subdir_str());
    Ok((w.path.clone(), exclude))
}

#[derive(Deserialize)]
pub struct BlameQuery {
    pub workspace: String,
    pub path: String,
    pub from: u32,
    pub to: u32,
}

/// Who last changed the lines the viewer has drawn.
pub async fn blame(
    State(app): State<Arc<AppState>>,
    Query(q): Query<BlameQuery>,
) -> ApiResult<Vec<crate::diff::BlameLine>> {
    let root = app
        .workspace_path(&q.workspace)
        .await
        .ok_or_else(|| anyhow::anyhow!("unknown workspace {}", q.workspace))?;
    // The same bound the viewer reads under, so blame cannot name a file the
    // viewer could not have shown. A file it reached through a link out of the
    // checkout (#48) is in no history of this repo, so it has nothing to blame,
    // and saying so is not an error the viewer should put on screen.
    let (_, outside) = crate::edit::resolve_to_read(&root, &q.path, &app.cfg.main_checkout)?;
    if outside {
        return Ok(Json(Vec::new()));
    }
    // A band is 320 lines; more than a few of those is not a viewer asking.
    let to = q.to.min(q.from.saturating_add(2000));
    let (path, from) = (q.path.clone(), q.from);
    Ok(Json(
        crate::proc::run_blocking("a blame", move || {
            crate::diff::blame(&root, &path, from, to)
        })
        .await??,
    ))
}

#[derive(Deserialize)]
pub struct FileDiffQuery {
    pub workspace: String,
    pub path: String,
    /// A rename's old path, so the diff pairs the two halves.
    #[serde(default)]
    pub old_path: Option<String>,
    #[serde(default)]
    pub base: crate::diff::Base,
    #[serde(default)]
    pub pr_base: Option<String>,
    /// Widening this is how expand-on-click is served.
    #[serde(default = "default_context")]
    pub context: u32,
    /// `-w`, for a change buried in re-indentation.
    #[serde(default)]
    pub ignore_ws: bool,
}

fn default_context() -> u32 {
    3
}

pub async fn diff_file(
    State(app): State<Arc<AppState>>,
    Query(q): Query<FileDiffQuery>,
) -> ApiResult<crate::diff::FileDiff> {
    let dq = DiffQuery {
        workspace: q.workspace.clone(),
        base: q.base,
        pr_base: q.pr_base.clone(),
    };
    let (path, base) = base_for(&app, &dq).await?;
    // A pathological context value would ask git for the whole repo.
    let context = q.context.min(10_000);
    // Off the runtime: another `git diff`, per file you open.
    let (file, old, ignore_ws) = (q.path.clone(), q.old_path.clone(), q.ignore_ws);
    Ok(Json(
        crate::proc::run_blocking("a file diff", move || {
            crate::diff::file_diff(&path, &base, &file, old.as_deref(), context, ignore_ws)
        })
        .await??,
    ))
}

#[derive(Deserialize)]
pub struct CompareQuery {
    /// The right file, the one the pane writes into.
    pub workspace: String,
    pub path: String,
    /// The left file. Its own workspace, so a worktree's template can be held
    /// against main's `.env`, which a worktree never has: git ignores it.
    pub left_workspace: String,
    pub left_path: String,
    #[serde(default = "default_context")]
    pub context: u32,
    #[serde(default)]
    pub ignore_ws: bool,
}

/// Two files of the checkout side by side, for the compare view. Each side is
/// held to the editor's bound for its own workspace, the same check a write of
/// the right side then gets.
pub async fn compare_files(
    State(app): State<Arc<AppState>>,
    Query(q): Query<CompareQuery>,
) -> ApiResult<crate::diff::FileDiff> {
    let root_of = |ws: String| {
        let app = app.clone();
        async move {
            app.workspace_path(&ws)
                .await
                .ok_or_else(|| anyhow::anyhow!("unknown workspace {ws}"))
        }
    };
    let right_root = root_of(q.workspace.clone()).await?;
    let left_root = root_of(q.left_workspace.clone()).await?;
    let checkout = app.cfg.main_checkout.clone();
    let context = q.context.min(10_000);
    Ok(Json(
        crate::proc::run_blocking("a compare", move || {
            let left = crate::edit::resolve_in_workspace(&left_root, &q.left_path, &checkout)?;
            let right = crate::edit::resolve_in_workspace(&right_root, &q.path, &checkout)?;
            crate::diff::compare_files(&right_root, &left, &right, &q.path, context, q.ignore_ws)
        })
        .await??,
    ))
}

// ---------------------------------------------------------------------------
// Review queue
// ---------------------------------------------------------------------------

/// Ask the review poller to fetch now. It owns the fetch and the state write, so
/// this only pulses it: `notify_one` stores a permit even if a poll is mid-flight,
/// so a press during a fetch still forces one more right after.
pub async fn refresh_reviews(State(app): State<Arc<AppState>>) -> impl IntoResponse {
    app.review_refresh.notify_one();
    (StatusCode::ACCEPTED, Json(json!({ "refreshing": true })))
}

#[derive(Deserialize)]
pub struct PrSearch {
    pub q: String,
}

/// PRs in any state matching what was typed in the header's link box. The poll
/// only holds open ones, and a PR worth linking may have merged already.
///
/// Its own request per question rather than a cached list: it runs while you
/// type, after the page has already shown what the poll holds.
pub async fn search_prs(
    State(app): State<Arc<AppState>>,
    Query(q): Query<PrSearch>,
) -> Result<Json<Vec<crate::forge::FoundPr>>, ApiError> {
    // `repo_of` in here too: its fallback shells out to git.
    let found = crate::proc::run_blocking("searching PRs", move || {
        let (owner, name) =
            repo_of(&app).context("no GitHub repo configured and none on the remote")?;
        let kind = app.cfg.forge;
        let token = crate::forge::resolve_token(app.cfg.github_token_file.as_deref())?;
        crate::forge::ForgeImpl::for_kind(kind, owner, name, token.value).search_prs(&q.q)
    })
    .await??;
    Ok(Json(found))
}

/// Ask the PR poller to fetch now, the same way `refresh_reviews` does.
pub async fn refresh_prs(State(app): State<Arc<AppState>>) -> impl IntoResponse {
    app.pr_refresh.notify_one();
    (StatusCode::ACCEPTED, Json(json!({ "refreshing": true })))
}

/// Boot milestones the page measured, in milliseconds from its own `timeOrigin`.
///
/// A free-form map rather than named fields, because which milestones exist is
/// the page's business and the daemon's only job is to write them down. Adding
/// one is then a JS change, which is the point: the Rust side has nothing to say
/// about what is worth timing in a webview.
#[derive(Deserialize)]
pub struct ClientTiming {
    pub marks: std::collections::BTreeMap<String, i64>,
}

/// Put the page's own boot timing in the daemon's log.
///
/// The daemon can time everything up to serving the page and sending the first
/// snapshot, and nothing after it. So the half that is missing from a slow-start
/// report is exactly the half that only the page can see: the vendored scripts
/// parsing, the first snapshot rendering, the centre pane's terminal attaching
/// and painting. This is how the two halves end up in one log a colleague can
/// paste back.
///
/// Sorted by the milestone's own timestamp, so the line reads in the order the
/// start actually happened rather than alphabetically.
pub async fn client_timing(
    State(_app): State<Arc<AppState>>,
    Json(body): Json<ClientTiming>,
) -> impl IntoResponse {
    let mut marks: Vec<(String, i64)> = body.marks.into_iter().collect();
    marks.sort_by_key(|(_, ms)| *ms);
    let said: Vec<String> = marks
        .iter()
        .map(|(what, ms)| format!("{what} {ms}ms"))
        .collect();
    tracing::info!("page start: {}", said.join(", "));
    (StatusCode::ACCEPTED, Json(json!({ "logged": true })))
}

#[derive(Deserialize)]
pub struct ClientNote {
    pub note: String,
}

/// One line from the page into the daemon's log.
///
/// **The page's own state is otherwise absent from a bug report.** `orchd.log`
/// records the daemon and nothing else, so "my fonts break" could not say which
/// renderer was active, which engine it was on, or whether the WebGL context had
/// been lost — and on a packaged app there is no console to look in either. That
/// gap is what made the macOS glyph-corruption report (#8) take a screen recording
/// to diagnose.
///
/// Truncated, because it lands in a log the daemon does not control the size of.
/// Token-gated like every non-agent route, so a session cannot write here.
pub async fn client_note(
    State(_app): State<Arc<AppState>>,
    Json(body): Json<ClientNote>,
) -> impl IntoResponse {
    // No control characters: a newline in the body would end this line and start
    // another, in the one file this feature exists to make trustworthy.
    let note: String = body
        .note
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    tracing::info!("page: {note}");
    (StatusCode::ACCEPTED, Json(json!({ "logged": true })))
}

#[derive(Deserialize)]
pub struct OpenUrl {
    pub url: String,
}

/// Open an external URL in the OS browser.
///
/// The desktop webview wires no IPC and no shell, so a `target="_blank"` link
/// goes nowhere inside it — under WSLg especially. The SPA routes those clicks
/// here instead, and the daemon (which is a local process) hands the URL to the
/// platform opener. Only `http(s)` is accepted, so this can never be coaxed into
/// launching a local file or a `mailto:`/`file:` handler.
pub async fn open_url(
    State(_app): State<Arc<AppState>>,
    Json(body): Json<OpenUrl>,
) -> ApiResult<serde_json::Value> {
    let url = body.url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        refuse!("refusing to open non-http URL");
    }
    // Logged because the report this answers cannot be told apart otherwise: a
    // review row that "does not open" is either a click the page never delivered
    // or an opener that did nothing, and those have different fixes.
    tracing::info!("opening {url} in the browser");
    open_detached(url).await?;
    Ok(Json(json!({ "opened": url })))
}

/// How many URLs one press may open.
///
/// **On the daemon as well as in the page**, because this is the half that spawns
/// processes and the page that sent the body is the one thing it cannot check. The
/// pane asks above eight and never sends more than it is showing; a body naming
/// five hundred reviews is not that pane, and thirty-two browser hand-offs is
/// already more than anybody meant.
const OPEN_ALL_MAX: usize = 32;

/// The pause between two hand-offs in [`open_urls`].
///
/// **Half of what keeps the tabs in the queue's order**, and [`open_in_turn`] is
/// the other: that waits for the opener to hand its URL on, and this gives the
/// browser a moment to turn it into a tab before the next one arrives. The cap of
/// 32 is under two seconds; 200ms made eight reviews wait over a second.
const OPEN_ALL_GAP: std::time::Duration = std::time::Duration::from_millis(50);

#[derive(Deserialize)]
pub struct OpenUrls {
    pub urls: Vec<String>,
}

/// Open several external URLs, one browser hand-off each.
///
/// **One route rather than one call per URL**, because a per-URL round trip has a
/// way to half-fail for every row and no way to say so: the page would tally its
/// own failures and still not know which opener refused. Here the count comes back
/// whole, and the log names each one that did not.
///
/// A refusal is counted rather than fatal. A queue holding one malformed row must
/// still open the other four — the press meant "open what you can", and the answer
/// says how many that was.
pub async fn open_urls(
    State(_app): State<Arc<AppState>>,
    Json(body): Json<OpenUrls>,
) -> ApiResult<serde_json::Value> {
    if body.urls.len() > OPEN_ALL_MAX {
        refuse!(
            "refusing to open {} URLs at once — the cap is {OPEN_ALL_MAX}",
            body.urls.len()
        );
    }
    let mut opened = 0usize;
    for (n, url) in body.urls.iter().enumerate() {
        if n > 0 {
            tokio::time::sleep(OPEN_ALL_GAP).await;
        }
        let url = url.trim();
        // The same rule `open_url` keeps, for the same reason: this can never be
        // coaxed into launching a local file or a `mailto:`/`file:` handler.
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            tracing::warn!("refusing to open a non-http URL");
            continue;
        }
        match open_in_turn(url).await {
            Ok(()) => opened += 1,
            Err(e) => tracing::warn!("could not open {url}: {e:#}"),
        }
    }
    tracing::info!("opened {opened} of {} in the browser", body.urls.len());
    Ok(Json(json!({ "opened": opened, "asked": body.urls.len() })))
}

#[derive(Deserialize)]
pub struct OpenFile {
    pub workspace: String,
    pub path: String,
}

#[derive(Deserialize)]
pub struct OpenCommit {
    pub sha: String,
}

#[derive(Deserialize)]
pub struct RevealPath {
    pub workspace: String,
    pub path: String,
    /// Hand the machine the *directory* the file is in rather than the file.
    #[serde(default)]
    pub folder: bool,
}

/// Hand a file, or the folder holding it, to whatever this machine opens things
/// with.
///
/// **The containment check is [`reveal_target`]'s, not this route's**, and
/// that is the whole reason this is a route rather than a page trick: the client
/// asks about a workspace-relative path and the daemon decides what that means on
/// disk, including the symlink that points out of the tree. A path the SPA read
/// off a terminal is text an agent printed, so it is exactly the input that must
/// not become a way to open `/etc/shadow` with the desktop's default handler.
///
/// `open_detached` is the same opener the browser routes use — `open` on macOS,
/// `xdg-open` and its fallbacks elsewhere — so a folder opens in the machine's
/// file manager and a file opens in whatever is registered for it.
pub async fn reveal_path(
    State(app): State<Arc<AppState>>,
    Json(body): Json<RevealPath>,
) -> ApiResult<serde_json::Value> {
    let Some(root) = app.workspace_path(&body.workspace).await else {
        refuse!("unknown workspace {}", body.workspace);
    };
    let (rel, folder) = (body.path.clone(), body.folder);
    let checkout = app.cfg.main_checkout.clone();
    // Off the runtime: resolving canonicalises, which is disk.
    let target = crate::proc::run_blocking("resolving a path to open", move || {
        reveal_target(&root, &rel, &checkout, folder)
    })
    .await??;
    let shown = target.display().to_string();
    open_detached(&shown).await?;
    tracing::info!("handed {shown} to the machine");
    Ok(Json(json!({ "opened": shown })))
}

/// What [`reveal_path`] hands the machine for `rel`: the file, or with `folder`
/// the directory it is in.
///
/// **A folder may sit behind a link out of the checkout, a file may not** (#75).
/// A `.plan` that links to a plans folder outside the repo is the setup #48 made
/// readable, and a folder there is only shown, the way [`outside_folder`] shows
/// one an agent printed, with the same refusal of a package `open` would run. A
/// file is opened in its default app, which is running something, so it keeps
/// `resolve_in_workspace`'s strict bound.
fn reveal_target(
    root: &std::path::Path,
    rel: &str,
    checkout: &std::path::Path,
    folder: bool,
) -> anyhow::Result<std::path::PathBuf> {
    let (read, _) = orchd_base::edit::resolve_to_read(root, rel, checkout)?;
    let shown = if folder {
        read.parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or(read)
    } else {
        read
    };
    if shown.is_dir() {
        return outside_folder(&shown.to_string_lossy());
    }
    orchd_base::edit::resolve_in_workspace(root, rel, checkout)
}

#[derive(Deserialize)]
pub struct FolderBody {
    /// An absolute path, or one under `~/`, as an agent printed it.
    pub path: String,
}

#[derive(Deserialize)]
pub struct FoldersBody {
    pub paths: Vec<String>,
}

/// Folders that Finder treats as one thing, and `open` *runs* rather than shows:
/// `open Foo.app` launches the app. A folder link is for looking, so these are
/// refused wherever they are in the path.
const PACKAGES: [&str; 10] = [
    "app",
    "bundle",
    "framework",
    "pkg",
    "mpkg",
    "plugin",
    "kext",
    "prefpane",
    "xpc",
    "appex",
];

/// `raw` as an absolute path, with a leading `~/` expanded against `HOME`: the
/// page has no `HOME` of its own, so the daemon is where a printed `~/x` becomes
/// a path. Anything relative is refused, because outside a workspace there is
/// nothing to be relative to.
pub(crate) fn absolute_or_home(raw: &str) -> anyhow::Result<std::path::PathBuf> {
    let path = match raw.strip_prefix("~/") {
        Some(rest) => std::path::PathBuf::from(
            std::env::var_os("HOME")
                .ok_or_else(|| anyhow::anyhow!("no HOME to expand ~ against"))?,
        )
        .join(rest),
        None => std::path::PathBuf::from(raw),
    };
    if !path.is_absolute() {
        anyhow::bail!("{raw} is not an absolute path");
    }
    Ok(path)
}

/// `raw` as a folder that is safe to hand the file manager: absolute (or `~/`),
/// existing, a directory, and no package anywhere along it. Canonical, so a link
/// that points into a package is judged by where it lands.
///
/// **Not bounded by a workspace, and that is the point** (#56): an agent leaves
/// its work in a temporary folder "somewhere" and prints the path. What keeps it
/// narrow is the rest: only a folder, never a file, and only opened, never run.
pub(crate) fn outside_folder(raw: &str) -> anyhow::Result<std::path::PathBuf> {
    let raw = raw.trim();
    let path = absolute_or_home(raw)?;
    let real = std::fs::canonicalize(&path).map_err(|_| anyhow::anyhow!("there is no {raw}"))?;
    if !real.is_dir() {
        anyhow::bail!("{raw} is not a folder");
    }
    let package = real.components().any(|c| {
        std::path::Path::new(c.as_os_str())
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| PACKAGES.contains(&e.to_ascii_lowercase().as_str()))
    });
    if package {
        anyhow::bail!("{raw} is inside an app or package, which is opened by running it");
    }
    Ok(real)
}

/// Which of `paths` are folders [`outside_folder`] would open: what the page asks
/// before it underlines a printed path no workspace holds. At most fifty, a line's
/// worth and then some.
pub async fn folders_exist(Json(body): Json<FoldersBody>) -> ApiResult<serde_json::Value> {
    if body.paths.len() > 50 {
        refuse!("ask about at most fifty paths at a time");
    }
    let paths = body.paths;
    let answers = crate::proc::run_blocking("checking printed folders", move || {
        paths
            .iter()
            .map(|p| outside_folder(p).is_ok())
            .collect::<Vec<bool>>()
    })
    .await?;
    Ok(Json(json!({ "folders": answers })))
}

/// Open a folder no workspace holds in the machine's file manager (#56). See
/// [`outside_folder`] for what is refused.
pub async fn open_folder(Json(body): Json<FolderBody>) -> ApiResult<serde_json::Value> {
    let raw = body.path;
    let dir = crate::proc::run_blocking("resolving a folder to open", move || outside_folder(&raw))
        .await??;
    let shown = dir.display().to_string();
    open_detached(&shown).await?;
    tracing::info!("handed the folder {shown} to the file manager");
    Ok(Json(json!({ "opened": shown })))
}

/// Open one changed file on the forge, in the browser.
///
/// The URL is minted here rather than in the SPA so the client carries no
/// knowledge of a forge's path grammar — see [`crate::forge::Forge::blob_url`].
/// The daemon already owns outward navigation (`/api/open`), so this is the same
/// boundary with the link-building moved behind the seam.
///
/// The ref is always a **sha**, never a branch name, and that is load-bearing:
/// this is a triangular setup where branches are pushed to the fork while PRs
/// (and so `resolve_repo`, and so the URL host) name upstream. A fork's branch
/// does not exist on upstream, so `blob/<branch>/…` 404s for every worktree —
/// verified against a live PR branch. A sha is shared across a fork network, so
/// it resolves under either repo's URL.
///
/// The PR's head sha wins when a PR holds the workspace: it is guaranteed to be
/// pushed, and it reads the file as the review sees it. Otherwise local `HEAD`,
/// which is exactly the commit the changed-files pane measured — and 404s while
/// it is unpushed, which is the honest answer rather than a silently older one.
pub async fn open_file(
    State(app): State<Arc<AppState>>,
    Json(body): Json<OpenFile>,
) -> ApiResult<serde_json::Value> {
    let path = body.path.trim();
    if path.is_empty() {
        refuse!("no path given");
    }
    /* A blob URL is a *tracked file at a ref*, and the pane lists two things that
    are neither: an untracked file (`DiffFile::untracked`, which git has never
    seen, so no ref has a blob for it) and a whole untracked directory, which
    `--untracked-files=normal` collapses to a trailing `/`. Both used to open a
    404 in the browser, which reads as the forge being broken rather than as the
    file not being there.

    Asked of git rather than of the `?` status the client happens to hold: the
    route is reachable without the pane, and "does this ref have this path" is
    the question the URL is about. The directory case is refused before the git
    call, since `ls-tree` on `x/` answers nothing useful either way. */
    if path.ends_with('/') {
        refuse!("{path} is a directory, and a blob URL is for a file");
    }
    let (head_sha, at) = {
        let inner = app.inner.read().await;
        let w = inner
            .workspaces
            .get(&body.workspace)
            .ok_or_else(|| anyhow::anyhow!("no such workspace: {}", body.workspace))?;
        // The PR this workspace has checked out, matched the way `workspace_on`
        // does in reverse. Not the branch set, which is every PR the tree ever
        // visited, and would link a file at another PR's commit.
        let sha = inner
            .prs
            .iter()
            .find(|p| w.tree.branch.as_deref() == Some(p.head_ref.as_str()))
            .and_then(|p| p.head_sha.clone());
        (sha, w.path.clone())
    };
    let at2 = at.clone();
    let r#ref = match head_sha {
        Some(sha) => sha,
        None => tokio::task::spawn_blocking(move || crate::git::head_sha(&at))
            .await
            .context("resolving HEAD panicked")?
            .context("could not resolve HEAD for this workspace")?,
    };
    // Off the runtime like every other git call, and *after* the ref is resolved,
    // because the question is about this ref rather than about the working tree.
    let (at2, ref2, p2) = (at2, r#ref.clone(), path.to_string());
    let tracked = tokio::task::spawn_blocking(move || crate::git::has_path_at(&at2, &ref2, &p2))
        .await
        .context("asking git about the path panicked")?;
    if !tracked {
        refuse!(
            "{path} is not in {} — an untracked file has no blob to open",
            &r#ref[..r#ref.len().min(8)]
        );
    }
    let forge = url_forge(&app)?;
    let url = forge.blob_url(&r#ref, path);
    open_detached(&url).await?;
    Ok(Json(json!({ "opened": url })))
}

/// Open one commit on the forge, in the browser: the blame gutter's link.
///
/// The sha is checked to be one rather than trusted, because it is spliced into a
/// URL the OS opener is handed. A commit that never left this machine 404s on
/// the forge, which is the honest answer, the same as [`open_file`]'s.
pub async fn open_commit(
    State(app): State<Arc<AppState>>,
    Json(body): Json<OpenCommit>,
) -> ApiResult<serde_json::Value> {
    let sha = body.sha.trim();
    if !(7..=64).contains(&sha.len()) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        refuse!("{sha} is not a commit sha");
    }
    let url = url_forge(&app)?.commit_url(sha);
    open_detached(&url).await?;
    Ok(Json(json!({ "opened": url })))
}

#[derive(Deserialize)]
pub struct GitNames {
    pub names: Vec<String>,
}

/// Which of the names in a terminal row git knows, for their underline: a sha
/// or a branch is a link only where a click would find it.
///
/// One `git` per name, so a row is asked about a few at a time and never more
/// than [`NAMES_PER_ASK`].
pub async fn git_known(
    State(app): State<Arc<AppState>>,
    Json(body): Json<GitNames>,
) -> ApiResult<Vec<bool>> {
    let main = app.cfg.main_checkout.clone();
    let names: Vec<String> = body.names.into_iter().take(NAMES_PER_ASK).collect();
    Ok(Json(
        crate::proc::run_blocking("asking git about printed names", move || {
            names
                .iter()
                .map(|n| crate::git::named(&main, n).is_some())
                .collect::<Vec<_>>()
        })
        .await?,
    ))
}

/// The most names [`git_known`] answers for at once.
const NAMES_PER_ASK: usize = 16;

#[derive(Deserialize)]
pub struct CommandNames {
    /// The session whose pane printed them: its tree decides what it can run.
    pub session: SessionId,
    pub names: Vec<String>,
}

/// Which `/names` an agent printed are commands its session could run, for
/// their underline: a click types it into that session, so only a name with a
/// file behind it is offered ([`crate::skills::command_file`]).
pub async fn commands_known(
    State(app): State<Arc<AppState>>,
    Json(body): Json<CommandNames>,
) -> ApiResult<Vec<bool>> {
    let cwd = {
        let inner = app.inner.read().await;
        inner.sessions.get(&body.session).map(|s| s.cwd.clone())
    };
    let Some(cwd) = cwd else {
        return Ok(Json(vec![false; body.names.len()]));
    };
    let names: Vec<String> = body.names.into_iter().take(NAMES_PER_ASK).collect();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    Ok(Json(
        crate::proc::run_blocking("looking up printed commands", move || {
            names
                .iter()
                .map(|n| crate::skills::command_file(n, &cwd, home.as_deref()).is_some())
                .collect::<Vec<_>>()
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub struct OpenBranch {
    pub name: String,
}

/// Open a branch an agent printed: its PR when it has one, else the branch on
/// the remote it names.
///
/// **The PR first, because that is what a branch in prose is usually about.**
/// `origin/x` is the fork's copy and opens there; a local branch opens on the
/// fork when there is one, since that is where branches are pushed.
pub async fn open_branch(
    State(app): State<Arc<AppState>>,
    Json(body): Json<OpenBranch>,
) -> ApiResult<serde_json::Value> {
    let main = app.cfg.main_checkout.clone();
    let name = body.name.trim().to_string();
    let asked = name.clone();
    let (named, remote_repo) = crate::proc::run_blocking("resolving a branch", move || {
        let named = crate::git::named(&main, &name);
        let repo = match &named {
            Some(crate::git::Named::Remote { remote, .. }) => {
                crate::forge::remote_url(&main, remote)
                    .and_then(|u| crate::forge::repo_from_remote(&u))
            }
            _ => None,
        };
        (named, repo)
    })
    .await?;
    let (branch, repo) = match named {
        Some(crate::git::Named::Remote { branch, .. }) => (branch, remote_repo),
        Some(crate::git::Named::Local(branch)) => {
            let fork = app.repos.fork.as_deref().and_then(|r| r.split_once('/'));
            (branch, fork.map(|(o, n)| (o.to_string(), n.to_string())))
        }
        _ => refuse!("{asked} is not a branch here"),
    };
    let pr = {
        let inner = app.inner.read().await;
        inner
            .prs
            .iter()
            .map(|p| (&p.head_ref, &p.url))
            .chain(inner.prs_ended.iter().map(|p| (&p.head_ref, &p.url)))
            .find(|(head, _)| **head == branch)
            .map(|(_, url)| url.clone())
    };
    let url = match (pr, repo) {
        (Some(url), _) => url,
        (None, Some((owner, name))) => {
            crate::forge::ForgeImpl::for_kind(app.cfg.forge, owner, name, String::new())
                .tree_url(&branch)
        }
        (None, None) => url_forge(&app)?.tree_url(&branch),
    };
    open_detached(&url).await?;
    Ok(Json(json!({ "opened": url })))
}

#[derive(Deserialize)]
pub struct OpenRef {
    #[serde(rename = "ref")]
    pub reference: String,
}

/// Open a ref an agent printed, `#36356` or `sc-54841`, where it lives.
///
/// The page sends the text and the daemon decides what it means, for the reason
/// [`open_file`] gives: the URL grammar is the forge's, and a story URL is this
/// repo's setting. [`crate::forge::ref_url`] lets only digits into the URL.
pub async fn open_ref(
    State(app): State<Arc<AppState>>,
    Json(body): Json<OpenRef>,
) -> ApiResult<serde_json::Value> {
    let r = body.reference.trim();
    let story = app.story_link();
    let forge = url_forge(&app)?;
    let Some(url) = crate::forge::ref_url(r, &forge, story.as_ref()) else {
        refuse!("{r} is not a ref this checkout links: #<number>, or a story ref set in Settings > Tracker");
    };
    open_detached(&url).await?;
    Ok(Json(json!({ "opened": url })))
}

/// [`open_external`], off the runtime.
///
/// It probes each candidate with `which` and then spawns one, so a single click is
/// up to four child processes plus a `/proc/version` read — all of it fork and exec
/// rather than work this machine can be fast at.
async fn open_detached(url: &str) -> anyhow::Result<()> {
    let url = url.to_string();
    crate::proc::run_blocking("handing the URL to the browser", move || {
        open_external(&url, None)
    })
    .await?
}

/// [`open_detached`], and then wait for the opener to hand the URL on.
///
/// **What keeps "open all" in order.** A gap alone did not: the openers start
/// detached, and one that is slower to start overtakes the one before it — which
/// the flow for this caught as two hand-offs 21ms apart behind a 50ms gap. Waiting
/// for the exit makes the order the browser sees the order they were sent in.
/// Bounded, because an opener that has to start the browser can stay in the
/// foreground as it; past the bound it is reaped on a thread like any other.
async fn open_in_turn(url: &str) -> anyhow::Result<()> {
    let url = url.to_string();
    crate::proc::run_blocking("handing the URL to the browser", move || {
        open_external(&url, Some(std::time::Duration::from_secs(1)))
    })
    .await?
}

/// Hand a URL to the platform browser opener, detached.
///
/// On WSL the standard `xdg-open` often resolves to a portal that silently does
/// nothing, so `wslview` (which reaches the Windows default browser) is tried
/// first there. Elsewhere the usual Linux openers are tried in turn.
fn open_external(url: &str, settle: Option<std::time::Duration>) -> anyhow::Result<()> {
    use std::process::{Command, Stdio};

    let is_wsl = std::env::var_os("WSL_DISTRO_NAME").is_some()
        || std::fs::read_to_string("/proc/version")
            .map(|v| v.to_ascii_lowercase().contains("microsoft"))
            .unwrap_or(false);

    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &["open"]
    } else if is_wsl {
        &["wslview", "xdg-open", "x-www-browser", "sensible-browser"]
    } else {
        &["xdg-open", "x-www-browser", "sensible-browser"]
    };

    for cmd in candidates {
        // Skip openers that are not installed rather than spawning one that
        // "succeeds" but does nothing, which would stop the fallthrough.
        let present = Command::new("which")
            .arg(cmd)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !present {
            continue;
        }
        let child = Command::new(cmd)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("spawning {cmd}"))?;
        let mut child = child;
        if let Some(limit) = settle {
            let deadline = std::time::Instant::now() + limit;
            while std::time::Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        // Reaped on a thread. Dropping the `Child` unwaited leaves a zombie for
        // the life of the daemon, and this is a per-click path — `xdg-open` exits
        // as soon as it has handed the URL on, so the thread is short-lived.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return Ok(());
    }
    anyhow::bail!("no browser opener found (tried {})", candidates.join(", "))
}

// ---------------------------------------------------------------------------
// The forge, for whoever asks
//
// What the routes that reach the forge share.
// ---------------------------------------------------------------------------

/// The forge for what needs the repo and no token: a browser URL, which is not a
/// request, and the labels an automation rule changes, which go through `gh`.
pub(crate) fn url_forge(app: &Arc<AppState>) -> Result<crate::forge::ForgeImpl, ApiError> {
    let (owner, name) = repo_of(app).context("no GitHub repo configured and none on the remote")?;
    Ok(crate::forge::ForgeImpl::for_kind(
        app.cfg.forge,
        owner,
        name,
        String::new(),
    ))
}

/// The repo the forge talks to, without a child process.
///
/// `resolve_repo` shells `git remote get-url` every time, and the two forge
/// constructors called it on every review action, on the runtime. `AppState::new`
/// already read the same remote into `repos.upstream` at boot, so that is the
/// answer here; the shell-out stays only as the fallback for a boot that could
/// not read the remote. Both are `forge::upstream_repo`, so a configured `repo`
/// and a derived one reach this the same way.
pub(crate) fn repo_of(app: &Arc<AppState>) -> Option<(String, String)> {
    /* `repos.upstream` is `forge::upstream_repo`'s own answer, cached at boot — so
    reading it here is the cheap path *and* the same rule, which it was not when this
    carried its own first arm. The shell-out stays as the fallback for a boot that
    could not read the remote. */
    app.repos
        .upstream
        .as_deref()
        .and_then(|r| r.split_once('/'))
        .map(|(o, n)| (o.to_string(), n.to_string()))
        .or_else(|| crate::resolve_repo(app))
}

pub(crate) fn pr_from_poll(
    prs: &[crate::forge::Pr],
    number: u64,
) -> Result<crate::forge::Pr, ApiError> {
    prs.iter()
        .find(|p| p.number == number)
        .cloned()
        .ok_or_else(|| ApiError(anyhow::anyhow!("PR #{number} is not in the current poll")))
}

// ---------------------------------------------------------------------------
// fix-pr (§8) — never on the poll's say-so
// ---------------------------------------------------------------------------

/// Start a `fix-pr` run for a PR. The rail's button.
///
/// Still **not** what §8 describes: a run never starts because a PR went red. The
/// difference that rule is protecting is between a tool that helps and one that
/// rebases your branches while you are looking elsewhere, and that turns on whether
/// a *person* set the run in motion — not on which line of code spawns it. This
/// is the only thing that does.
pub async fn fix_pr(
    State(app): State<Arc<AppState>>,
    Path(number): Path<u64>,
    body: Option<Json<crate::triage::RunBody>>,
) -> ApiResult<serde_json::Value> {
    if let Some(how) = body.and_then(|b| b.0.dirty) {
        let head = {
            let inner = app.inner.read().await;
            pr_from_poll(&inner.prs, number)?.head_ref
        };
        // The guards first: settling commits or banks into the PR's tree, and a
        // run the table then refuses would have written there for nothing.
        crate::fix_pr::may_start(&app, number).await?;
        crate::triage::settle_dirty(&app, number, &head, how).await?;
    }
    let session = crate::fix_pr::start(&app, number).await?;
    // A sleeper on the branch was handed the command in its inbox; this wakes it.
    lifecycle::wake_for_a_message(&app, session).await;
    Ok(Json(json!({ "session": session })))
}

#[cfg(test)]
mod tests {
    /// Continue says `continue`, and names what the restart stopped so the agent
    /// starts it again rather than guessing.
    #[test]
    fn continue_names_the_work_the_restart_stopped() {
        let k = |xs: &[&str]| xs.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        assert_eq!(super::continue_text(&[], &[], false), "continue");
        assert_eq!(
            super::continue_text(&k(&["monitor"]), &[], false),
            "continue: the restart stopped your monitor, so start it again"
        );
        // What Claude Code said did not resume, in its own words, and not twice.
        assert_eq!(
            super::continue_text(
                &k(&["monitor"]),
                &k(&["Artifact comment monitor for X"]),
                false
            ),
            "continue: the restart stopped your Artifact comment monitor for X, so start it again"
        );
        assert_eq!(
            super::continue_text(
                &k(&["monitor", "background agent", "scheduled wake-up"]),
                &[],
                false
            ),
            "continue: the restart stopped your monitor, background agent and scheduled \
             wake-up, so start them again"
        );
        assert_eq!(
            super::continue_text(&[], &[], true),
            "continue: the restart stopped your background command, so start it again if you \
             still need it"
        );
        assert_eq!(
            super::continue_text(&k(&["monitor"]), &[], true),
            "continue: the restart stopped your monitor, so start it again. It also stopped \
             your background command, so start it again if you still need it"
        );
    }

    use super::{outside_folder, reveal_target};

    /// A `.plan` that links out of the checkout shows its folders in the file
    /// manager, and still opens none of its files and no app (#75).
    #[test]
    fn a_folder_behind_a_link_out_of_the_checkout_is_shown_and_a_file_is_not() {
        let root = std::env::temp_dir().join(format!("orchd-reveal-{}", uuid::Uuid::new_v4()));
        let checkout = root.join("repo");
        let plans = root.join("plans");
        std::fs::create_dir_all(checkout.join("src")).unwrap();
        std::fs::create_dir_all(plans.join("shots")).unwrap();
        std::fs::create_dir_all(root.join("Thing.app").join("Contents")).unwrap();
        std::fs::write(plans.join("plan.md"), "p").unwrap();
        std::fs::write(checkout.join("src").join("a.rs"), "a").unwrap();
        std::os::unix::fs::symlink(&plans, checkout.join(".plan")).unwrap();
        std::os::unix::fs::symlink(root.join("Thing.app"), checkout.join("thing")).unwrap();
        let real = |p: &std::path::Path| std::fs::canonicalize(p).unwrap();

        assert_eq!(
            reveal_target(&checkout, ".plan/shots", &checkout, false).unwrap(),
            real(&plans.join("shots")),
            "a folder link opens the folder"
        );
        assert_eq!(
            reveal_target(&checkout, ".plan/plan.md", &checkout, true).unwrap(),
            real(&plans),
            "and a file's folder opens too"
        );
        assert!(
            reveal_target(&checkout, ".plan/plan.md", &checkout, false).is_err(),
            "the file itself would open in its app, so it stays inside the checkout"
        );
        assert!(
            reveal_target(&checkout, "thing", &checkout, false).is_err(),
            "an app behind the link would run"
        );
        assert_eq!(
            reveal_target(&checkout, "src/a.rs", &checkout, false).unwrap(),
            real(&checkout.join("src").join("a.rs")),
            "a file in the checkout still opens"
        );
        assert!(reveal_target(&checkout, "../plans", &checkout, false).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A printed folder outside every workspace opens, and nothing else does: not
    /// a file, not a relative path, not a missing one, and not anything inside an
    /// app bundle, which `open` would run (#56).
    #[test]
    fn only_a_real_folder_outside_the_workspaces_is_opened() {
        let root = std::env::temp_dir().join(format!("orchd-folder-{}", uuid::Uuid::new_v4()));
        let dir = root.join("results");
        let app = root.join("Thing.app").join("Contents");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        let s = |p: &std::path::Path| p.to_string_lossy().into_owned();

        assert_eq!(
            outside_folder(&s(&dir)).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
        assert!(
            outside_folder(&format!("{}/", s(&dir))).is_ok(),
            "with its trailing slash too"
        );
        assert!(
            outside_folder(&s(&dir.join("a.txt"))).is_err(),
            "a file is not a folder"
        );
        assert!(
            outside_folder("results").is_err(),
            "a relative path is the workspace's business"
        );
        assert!(outside_folder(&s(&root.join("gone"))).is_err());
        assert!(
            outside_folder(&s(&root.join("Thing.app"))).is_err(),
            "an app runs when opened"
        );
        assert!(
            outside_folder(&s(&app)).is_err(),
            "and so does anything inside one"
        );
        let home = std::env::var("HOME").unwrap();
        assert_eq!(
            outside_folder("~/").unwrap(),
            std::fs::canonicalize(home).unwrap()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    use super::*;

    /// An install with no installer behind it must refuse, and say what to do.
    ///
    /// The test binary runs out of `target/`, so the install this resolves is
    /// `Checkout` — which is exactly the shape the refusal is for: nothing to ask,
    /// and upgrading anyway would install over some *other* copy of the app and
    /// report success. A cask and a `.deb` take the other branch and are covered in
    /// `update`'s own tests, where the install can be named without lying about the
    /// machine the suite is on.
    #[tokio::test]
    async fn an_install_with_no_installer_cannot_upgrade_itself() {
        use crate::model::{Offer, UpdateInfo};

        let (app, _dir) = crate::testutil::app("selfup");

        // Nothing found yet: nothing to install.
        assert!(upgrade_app(State(app.clone())).await.is_err());

        let mut info = UpdateInfo {
            current: "2026.9.1".into(),
            latest: "2026.9.2".into(),
            url: "https://example.invalid/r".into(),
            tool: None,
            offer: Offer::LinkOnly,
        };
        app.inner.write().await.update = Some(info.clone());
        let err = match upgrade_app(State(app.clone())).await {
            Ok(_) => panic!("an install with no installer must refuse"),
            Err(e) => e,
        };
        let said = format!("{}", err.0);
        assert!(
            said.contains("mise") && said.contains("Homebrew") && said.contains("apt"),
            "the refusal has to name the channels that could: {said}"
        );
        assert!(
            app.inner.read().await.self_upgrade_run.is_none(),
            "a refusal must not leave a run behind for the bar to report"
        );

        // A run in flight refuses the next press, because two `mise upgrade`s of one
        // tool race over the same install directory.
        //
        // Set here rather than by pressing the button: a real press spawns a real
        // `mise upgrade`, and a unit test that reaches the network — or worse,
        // installs something on the machine running it — is not a unit test. The
        // claim itself is three lines above this in the handler and is read there.
        info.tool = Some("github:kbarendrecht/orchestrator".into());
        app.inner.write().await.update = Some(info);
        app.inner.write().await.self_upgrade_run = Some(crate::model::UpgradeRun {
            to: "2026.9.2".into(),
            running: true,
            tail: String::new(),
            agent: None,
            restart_into: None,
        });
        assert!(
            upgrade_app(State(app.clone())).await.is_err(),
            "one run at a time"
        );
    }

    /// The route's own rules, which the pane cannot be trusted to keep.
    ///
    /// A snapshot is a moment old by the time you click it, and the route is
    /// reachable without the pane at all — so the path, the verb and "is anybody
    /// working in there" are all asked here rather than inferred from what the
    /// client sent.
    #[tokio::test]
    async fn a_file_verb_stays_in_its_workspace_and_off_a_working_tree() {
        use crate::model::{Session, State as S, MAIN};

        let (app, dir) = crate::testutil::app("fileverb-api");
        crate::testutil::git(&dir, &["init", "-q", "-b", "main"]);
        crate::testutil::git(&dir, &["config", "user.email", "t@t"]);
        crate::testutil::git(&dir, &["config", "user.name", "t"]);
        std::fs::write(dir.join("f.txt"), "committed\n").unwrap();
        crate::testutil::git(&dir, &["add", "-A"]);
        crate::testutil::git(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("f.txt"), "edited\n").unwrap();

        let go = |path: &str, verb: &str| {
            let (app, path, verb) = (app.clone(), path.to_string(), verb.to_string());
            async move {
                file_verb(
                    State(app),
                    Json(FileVerbBody {
                        workspace: MAIN.to_string(),
                        path,
                        verb,
                    }),
                )
                .await
            }
        };
        let said = |e: ApiError| format!("{:#}", e.0);

        // Out of the workspace, both spellings. `edit::resolve_in_workspace` is the
        // one rule, and this is the route that would otherwise hand git a path
        // somebody else's tree.
        assert!(go("../elsewhere/f.txt", "stage").await.is_err());
        assert!(go("/etc/passwd", "stage").await.is_err());
        // Not a verb at all.
        let e = said(go("f.txt", "delete").await.expect_err("not a verb"));
        assert!(e.contains("not a file verb"), "{e}");

        // Nothing to do is refused rather than silently succeeding: a button that
        // does nothing reads as broken.
        let e = said(go("f.txt", "unstage").await.expect_err("nothing staged"));
        assert!(e.contains("nothing to unstage"), "{e}");

        // The happy path, and then the guard that only this daemon needs.
        assert!(go("f.txt", "stage").await.is_ok());
        {
            let mut inner = app.inner.write().await;
            let id = Uuid::new_v4();
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.set_state(S::Working);
            inner.sessions.insert(id, s);
        }
        let e = said(
            go("f.txt", "unstage")
                .await
                .expect_err("an agent is working"),
        );
        assert!(e.contains("mid-turn"), "{e}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The drawer may hand a session text only when a keystroke means "a prompt".
    ///
    /// Every refusal here is a state where `Enter` means something else — a submit
    /// mid-turn, consent to a permission prompt, an answer to a question — so this
    /// walks them rather than testing the happy path alone. Driven against a real
    /// pty, because `type_and_send` is what the guards are protecting.
    #[tokio::test(flavor = "multi_thread")]
    async fn text_reaches_a_session_at_its_prompt_and_no_other_state() {
        use crate::model::{Session, State as S, TurnReason as R, MAIN};
        use crate::pty::PtyHandle;
        use std::time::SystemTime;

        let (app, dir) = crate::testutil::app("tell");
        let id = Uuid::new_v4();
        // `cat` echoes, so the pty is both alive and readable — the happy path can
        // assert the text actually arrived rather than that nothing complained.
        let spawned = PtyHandle::spawn(&["cat".to_string()], &dir, &[], &[], (24, 80))
            .expect("a pty to type into");
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.pty = Some(spawned.handle.clone());
            s.had_a_turn = true;
            inner.sessions.insert(id, s);
        }
        let set = |st: S| {
            let app = app.clone();
            async move { app.with_session(id, |s| s.set_state(st)).await }
        };
        let tell = |text: &str| {
            let (app, text) = (app.clone(), text.to_string());
            async move { tell_session(State(app), Path(id), Json(TellBody { text, from: None })).await }
        };

        // Mid-turn: a keystroke would be a stray line of input, so it waits in the
        // inbox for `Stop` rather than being typed or refused.
        set(S::Working).await;
        let said = |e: ApiError| format!("{:#}", e.0);
        let queued = match tell("ng-watch said: TS2345").await {
            Ok(Json(v)) => v,
            Err(e) => panic!("mid-turn queues: {}", said(e)),
        };
        assert_eq!(queued["queued"], true, "{queued}");
        let inbox = app
            .with_session(id, |s| std::mem::take(&mut s.inbox))
            .await
            .unwrap_or_default();
        assert_eq!(crate::sender::together(&inbox), "ng-watch said: TS2345");

        // Both of these read a keystroke as an *answer*.
        set(S::YourTurn {
            since: SystemTime::now(),
            reason: R::NeedsPermission,
        })
        .await;
        assert!(
            tell("x").await.is_err(),
            "a permission prompt takes it as consent"
        );
        set(S::YourTurn {
            since: SystemTime::now(),
            reason: R::AskedAQuestion,
        })
        .await;
        assert!(
            tell("x").await.is_err(),
            "a question takes it as the highlighted choice"
        );

        // Size, which is the other half of "a prompt is not a log".
        set(S::YourTurn {
            since: SystemTime::now(),
            reason: R::TurnComplete,
        })
        .await;
        assert!(
            tell(&"x".repeat(9 * 1024)).await.is_err(),
            "a buffer-sized paste is refused"
        );
        assert!(tell("   ").await.is_err(), "and so is nothing at all");

        // At its prompt: it goes, and `cat` hands it back.
        assert!(
            tell("ng-watch said: TS2345").await.is_ok(),
            "a session at its prompt takes it",
        );
        let seen = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let out = String::from_utf8_lossy(&spawned.handle.snapshot()).into_owned();
                if out.contains("TS2345") {
                    return out;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await;
        assert!(seen.is_ok(), "the text never reached the pty");

        // A session with no pty is a resume, not a target.
        app.with_session(id, |s| s.pty = None).await;
        let e = said(tell("x").await.expect_err("nothing to type into"));
        assert!(e.contains("resume it first"), "{e}");

        let _ = spawned.handle.kill();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole point of the channel: the agent's poll is released by the answer
    /// rather than by a timeout, and it comes back carrying the choice.
    /// Closing a sleeping row archives it: no process to kill, and no longer owed
    /// a resume. A live row with no process is still refused.
    #[tokio::test]
    async fn closing_a_sleeping_session_archives_it() {
        use crate::model::{Session, State, MAIN};

        let (app, dir) = crate::testutil::app("close-asleep");
        let (sleeper, ghost) = (Uuid::new_v4(), Uuid::new_v4());
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(sleeper, MAIN.to_string(), dir.clone(), None);
            s.set_state(State::Exited);
            s.had_a_turn = true;
            s.asleep = true;
            inner.sessions.insert(sleeper, s);
            let mut g = Session::new(ghost, MAIN.to_string(), dir.clone(), None);
            g.set_state(State::Working);
            inner.sessions.insert(ghost, g);
        }

        let Ok(Json(answer)) = kill_session(State(app.clone()), Path(sleeper)).await else {
            panic!("a sleeping row closes");
        };
        assert_eq!(answer["archived"], sleeper.to_string());
        // Read in a statement of its own: a guard held to the end of the test
        // would block the write lock the next close takes.
        let owed = {
            let inner = app.inner.read().await;
            let s = &inner.sessions[&sleeper];
            s.asleep || s.killed.is_some()
        };
        assert!(!owed, "and is owed no resume");
        assert!(
            kill_session(State(app.clone()), Path(ghost)).await.is_err(),
            "a live row with no process has nothing to close"
        );
    }

    /// A session in a queue test's app: its id and the headers its agent sends.
    async fn queue_session(
        app: &Arc<AppState>,
        dir: &std::path::Path,
        agent: crate::agent::Agent,
    ) -> (Uuid, axum::http::HeaderMap) {
        let id = Uuid::new_v4();
        let mut sess =
            crate::model::Session::new(id, crate::model::MAIN.to_string(), dir.to_path_buf(), None);
        sess.agent = agent;
        let token = sess.ask_token.clone();
        app.inner.write().await.sessions.insert(id, sess);
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-orch-ask", token.parse().unwrap());
        (id, headers)
    }

    fn item(source: &str, reference: &str, text: &str, now: bool) -> Json<QueueItemBody> {
        Json(QueueItemBody {
            source: source.into(),
            reference: reference.into(),
            text: text.into(),
            now,
        })
    }

    fn err(e: ApiError) -> String {
        format!("{:#}", e.0)
    }

    /// The whole loop: staged items wait for Send, a poll that started first is
    /// woken by it, the agent gets every item oldest first, and the queue and its
    /// file are empty after.
    #[tokio::test]
    async fn a_send_releases_the_wait_the_agent_is_sitting_in() {
        let (app, dir) = crate::testutil::app("queue-send");
        let (id, agent) = queue_session(&app, &dir, crate::agent::Agent::Claude).await;

        let mut wrong = axum::http::HeaderMap::new();
        wrong.insert("x-orch-ask", "not-the-token".parse().unwrap());
        assert!(
            queue_inbox(State(app.clone()), Path(id), wrong)
                .await
                .is_err(),
            "another agent read this queue"
        );

        let _ = queue_add(
            State(app.clone()),
            Path(id),
            item("refine", "q1", "In the daemon", false),
        )
        .await
        .map_err(err)
        .unwrap();
        let _ = queue_add(
            State(app.clone()),
            Path(id),
            item("preview", "#save", "say what it saves", false),
        )
        .await
        .map_err(err)
        .unwrap();
        let file = crate::config::Config::config_dir()
            .unwrap()
            .join("queue")
            .join(format!("{id}.json"));
        assert!(file.exists(), "a staged item was not written to disk");

        let waiter = tokio::spawn({
            let (app, agent) = (app.clone(), agent.clone());
            async move { queue_inbox(State(app), Path(id), agent).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!waiter.is_finished(), "the wait returned before Send");
        let seen = app.snapshot().await;
        let counts = seen.sessions.iter().find(|s| s.id == id).unwrap().queue;
        assert_eq!((counts.staged, counts.sent, counts.waiting), (2, 0, true));

        let sent = queue_send(State(app.clone()), Path(id))
            .await
            .map_err(err)
            .unwrap();
        assert_eq!(sent.0["sent"], 2);
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
            .await
            .expect("the wait was never released")
            .unwrap()
            .map_err(err)
            .unwrap();
        assert_eq!(got.0["released"], true);
        let refs: Vec<&str> = got.0["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["ref"].as_str().unwrap())
            .collect();
        assert_eq!(refs, ["q1", "#save"]);
        assert!(!file.exists(), "a delivered queue left its file behind");
        assert!(app.inner.read().await.queues.get(&id).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Send while the agent is busy is not lost: the next wait returns it at once.
    #[tokio::test]
    async fn a_send_before_the_wait_is_returned_by_the_next_one() {
        let (app, dir) = crate::testutil::app("queue-early");
        let (id, agent) = queue_session(&app, &dir, crate::agent::Agent::Codex).await;
        let _ = queue_add(
            State(app.clone()),
            Path(id),
            item("refine", "q2", "No", false),
        )
        .await
        .map_err(err)
        .unwrap();
        let _ = queue_send(State(app.clone()), Path(id))
            .await
            .map_err(err)
            .unwrap();
        let got = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            queue_inbox(State(app.clone()), Path(id), agent),
        )
        .await
        .expect("a sent item waited for a second Send")
        .map_err(err)
        .unwrap();
        assert_eq!(got.0["items"][0]["text"], "No");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Starting a skill while the agent waits cannot type into its terminal, so it
    /// goes through the queue at once — and must not take staged answers with it.
    #[tokio::test]
    async fn an_item_sent_now_needs_no_send_and_leaves_the_staged_ones() {
        let (app, dir) = crate::testutil::app("queue-now");
        let (id, agent) = queue_session(&app, &dir, crate::agent::Agent::Claude).await;
        let _ = queue_add(
            State(app.clone()),
            Path(id),
            item("refine", "q1", "staged", false),
        )
        .await
        .map_err(err)
        .unwrap();
        let waiter = tokio::spawn({
            let app = app.clone();
            async move { queue_inbox(State(app), Path(id), agent).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let _ = queue_add(
            State(app.clone()),
            Path(id),
            item("start", "refine", "/orchd:refine", true),
        )
        .await
        .map_err(err)
        .unwrap();
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
            .await
            .expect("an item sent now did not wake the wait")
            .unwrap()
            .map_err(err)
            .unwrap();
        assert_eq!(got.0["items"].as_array().unwrap().len(), 1);
        assert_eq!(got.0["items"][0]["source"], "start");
        let left = queue_get(State(app.clone()), Path(id))
            .await
            .map_err(err)
            .unwrap();
        assert_eq!(
            left.0["counts"]["staged"], 1,
            "the staged answer went with the start"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Send with nothing staged is a mistake to say, and a sent item is the agent's.
    #[tokio::test]
    async fn a_sent_item_stays_sent_and_an_empty_send_is_refused() {
        let (app, dir) = crate::testutil::app("queue-rules");
        let (id, _) = queue_session(&app, &dir, crate::agent::Agent::Claude).await;
        assert!(queue_send(State(app.clone()), Path(id)).await.is_err());
        let added = queue_add(
            State(app.clone()),
            Path(id),
            item("refine", "q1", "yes", false),
        )
        .await
        .map_err(err)
        .unwrap();
        let item_id: Uuid = serde_json::from_value(added.0["item"]["id"].clone()).unwrap();
        let _ = queue_send(State(app.clone()), Path(id))
            .await
            .map_err(err)
            .unwrap();
        assert!(
            queue_remove(State(app.clone()), Path((id, item_id)))
                .await
                .is_err(),
            "a sent item was taken back from the agent"
        );
        assert!(queue_get(State(app.clone()), Path(Uuid::new_v4()))
            .await
            .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The count of open waits goes back down when the agent's call is dropped,
    /// which is how a closed connection ends a handler — no line after it runs.
    #[tokio::test]
    async fn a_dropped_wait_stops_counting_as_waiting() {
        let (app, dir) = crate::testutil::app("queue-drop");
        let (id, agent) = queue_session(&app, &dir, crate::agent::Agent::Claude).await;
        let waiter = tokio::spawn({
            let (app, agent) = (app.clone(), agent.clone());
            async move { queue_inbox(State(app), Path(id), agent).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(app.waiting_on_queue(id), "the open wait was not counted");
        waiter.abort();
        let _ = waiter.await;
        // Synchronous: the drop counts itself out before `waiter.await` returns, so
        // nothing here waits — wherever in the handler the abort lands.
        assert!(
            !app.waiting_on_queue(id),
            "a dropped wait still reads as waiting"
        );

        // And an abort inside the notify the wait starts with. The first notify
        // after a new session writes the records, so holding their lock stops it
        // there, with the count already up. A guard built after that notify — the
        // shape this had — never exists to count the wait back out.
        let held = app.hold_persist().await;
        let (id2, agent2) = queue_session(&app, &dir, crate::agent::Agent::Claude).await;
        let waiter = tokio::spawn({
            let app = app.clone();
            async move { queue_inbox(State(app), Path(id2), agent2).await }
        });
        for _ in 0..200 {
            if app.waiting_on_queue(id2) {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            app.waiting_on_queue(id2),
            "the wait never reached its notify"
        );
        waiter.abort();
        let _ = waiter.await;
        drop(held);
        assert!(
            !app.waiting_on_queue(id2),
            "an abort inside the first notify left the session waiting"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Measured in phase 0: Codex hands a call back after about thirty seconds, so
    /// its poll ends well before that and the CLI hands it back; Claude Code polls
    /// on inside one call.
    #[test]
    fn codex_hands_the_wait_back_and_claude_code_keeps_it() {
        let (codex, back) = inbox_wait(crate::agent::Agent::Codex);
        assert!(codex < 30 && back, "{codex}s, hand back {back}");
        assert_eq!(inbox_wait(crate::agent::Agent::Claude), (WAIT_SECS, false));
    }

    /// What was staged survives a restart: a new daemon reading the records finds
    /// the queue on disk and puts it back under the same session.
    #[tokio::test]
    async fn a_staged_item_survives_a_restart() {
        let (app, dir) = crate::testutil::app("queue-restart");
        let (id, _) = queue_session(&app, &dir, crate::agent::Agent::Claude).await;
        let _ = queue_add(
            State(app.clone()),
            Path(id),
            item("refine", "q1", "In the daemon", false),
        )
        .await
        .map_err(err)
        .unwrap();
        let record = crate::store::SessionRecord::of(&app.inner.read().await.sessions[&id]);

        let again = crate::testutil::app_at(&dir, "");
        again.restore_sessions(vec![record]).await;
        let back = queue_get(State(again.clone()), Path(id))
            .await
            .map_err(err)
            .unwrap();
        assert_eq!(back.0["items"][0]["text"], "In the daemon");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn refine_question(id: &str) -> crate::refine::Question {
        serde_json::from_value(json!({
            "id": id,
            "title": format!("What about {id}?"),
            "options": [{"label": "Yes"}, {"label": "No"}],
            "recommended": 0
        }))
        .unwrap()
    }

    /// The whole refine loop over the real routes: the agent starts a round, the
    /// page stages an answer and a note, Send hands both to `orch wait`, the answer
    /// settles its question and the note does not, and a reply and a second round
    /// follow.
    #[tokio::test]
    async fn a_refine_round_trips_and_settles_what_was_answered() {
        let (app, dir) = crate::testutil::app("refine-loop");
        let (id, agent) = queue_session(&app, &dir, crate::agent::Agent::Claude).await;

        let started = refine_new(
            State(app.clone()),
            Path(id),
            agent.clone(),
            Json(crate::refine::NewBody {
                title: "placement".into(),
                questions: vec![refine_question("q1"), refine_question("q2")],
                replace: false,
            }),
        )
        .await
        .map_err(err)
        .unwrap();
        assert_eq!(started.0["refine"]["open"], 2);
        let seen = app.snapshot().await;
        let summary = seen
            .sessions
            .iter()
            .find(|s| s.id == id)
            .unwrap()
            .refine
            .clone()
            .unwrap();
        assert_eq!((summary.round, summary.open), (1, 2));

        let _ = queue_add(
            State(app.clone()),
            Path(id),
            item(crate::refine::ANSWER, "q1", "Yes", false),
        )
        .await
        .map_err(err)
        .unwrap();
        let _ = queue_add(
            State(app.clone()),
            Path(id),
            item(crate::refine::NOTE, "q2", "why not both?", false),
        )
        .await
        .map_err(err)
        .unwrap();
        let _ = queue_send(State(app.clone()), Path(id))
            .await
            .map_err(err)
            .unwrap();
        let got = queue_inbox(State(app.clone()), Path(id), agent.clone())
            .await
            .map_err(err)
            .unwrap();
        assert_eq!(got.0["items"].as_array().unwrap().len(), 2);

        let page = refine_get(State(app.clone()), Path(id))
            .await
            .map_err(err)
            .unwrap();
        assert_eq!(page.0["board"]["questions"][0]["answer"], "Yes");
        assert!(
            page.0["board"]["questions"][1]["answer"].is_null(),
            "a note settled q2"
        );

        let patched = refine_patch(
            State(app.clone()),
            Path(id),
            agent.clone(),
            Json(
                serde_json::from_value(json!({
                    "questions": [refine_question("q3")],
                    "replies": [{"id": "q2", "text": "both costs two routes"}]
                }))
                .unwrap(),
            ),
        )
        .await
        .map_err(err)
        .unwrap();
        assert_eq!(
            (
                patched.0["refine"]["round"].as_u64(),
                patched.0["refine"]["open"].as_u64()
            ),
            (Some(2), Some(2))
        );
        let page = refine_get(State(app.clone()), Path(id))
            .await
            .map_err(err)
            .unwrap();
        assert_eq!(
            page.0["board"]["questions"][1]["replies"][0],
            "both costs two routes"
        );

        let done = refine_finish(
            State(app.clone()),
            Path(id),
            agent.clone(),
            Json(RefineFinishBody {
                plan: Some(".plan/placement.md".into()),
            }),
        )
        .await
        .map_err(err)
        .unwrap();
        assert_eq!(done.0["refine"]["finished"], true);
        let page = refine_get(State(app.clone()), Path(id))
            .await
            .map_err(err)
            .unwrap();
        assert_eq!(page.0["board"]["finished"]["plan"], ".plan/placement.md");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The agent's refine routes take only this session's own token, and a refused round leaves the board as it was.
    #[tokio::test]
    async fn the_refine_routes_refuse_what_they_should() {
        let body = || {
            Json(crate::refine::NewBody {
                title: "t".into(),
                questions: vec![refine_question("q1")],
                replace: false,
            })
        };
        let (app, dir) = crate::testutil::app("refine-refuse");
        let (id, agent) = queue_session(&app, &dir, crate::agent::Agent::Claude).await;
        let mut wrong = axum::http::HeaderMap::new();
        wrong.insert("x-orch-ask", "not-the-token".parse().unwrap());
        assert!(refine_new(State(app.clone()), Path(id), wrong, body())
            .await
            .is_err());
        assert!(
            refine_patch(
                State(app.clone()),
                Path(id),
                agent.clone(),
                Json(serde_json::from_value(json!({"replies":[{"id":"q1","text":"x"}]})).unwrap())
            )
            .await
            .is_err(),
            "a patch with no refinement was taken"
        );
        let _ = refine_new(State(app.clone()), Path(id), agent.clone(), body())
            .await
            .map_err(err)
            .unwrap();
        let before = app.inner.read().await.refinements.get(&id).cloned();
        let bad = refine_patch(
            State(app.clone()),
            Path(id),
            agent.clone(),
            Json(serde_json::from_value(json!({"questions":[refine_question("q1")]})).unwrap()),
        )
        .await
        .map_err(err)
        .unwrap_err();
        assert!(bad.contains("used twice"), "{bad}");
        assert_eq!(app.inner.read().await.refinements.get(&id).cloned(), before);
        assert!(
            refine_new(State(app.clone()), Path(id), agent, body())
                .await
                .is_err(),
            "an open refinement was replaced"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tab's start while the agent waits goes through the queue at once, as the
    /// skill line for that agent. The
    /// start then shows in the snapshot, refuses a second, and clears on round 1.
    #[tokio::test]
    async fn a_start_while_the_agent_waits_travels_through_the_queue_and_shows_until_round_one() {
        let (app, dir) = crate::testutil::app("refine-start");
        let (id, agent) = queue_session(&app, &dir, crate::agent::Agent::Codex).await;
        let start = || {
            Json(RefineStartBody {
                topic: "the placement".into(),
            })
        };

        let waiter = tokio::spawn({
            let (app, agent) = (app.clone(), agent.clone());
            async move { queue_inbox(State(app), Path(id), agent).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let started = refine_start(State(app.clone()), Path(id), start())
            .await
            .map_err(err)
            .unwrap();
        assert_eq!(started.0["via"], "queue");
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
            .await
            .expect("the start did not wake the wait")
            .unwrap()
            .map_err(err)
            .unwrap();
        assert_eq!(got.0["items"][0]["source"], "start");
        assert_eq!(
            got.0["items"][0]["text"], "orchd:refine the placement",
            "Codex's skill line"
        );

        // Until round 1 lands the snapshot says it is starting, and a second start
        // is refused rather than typed on top of the first.
        let refine_of = |snap: crate::state::Snapshot| {
            snap.sessions
                .into_iter()
                .find(|s| s.id == id)
                .unwrap()
                .refine
        };
        let starting = refine_of(app.snapshot().await).expect("no refinement while starting");
        assert_eq!(starting.starting.as_deref(), Some("the placement"));
        assert!(refine_start(State(app.clone()), Path(id), start())
            .await
            .is_err());

        let _ = refine_new(
            State(app.clone()),
            Path(id),
            agent.clone(),
            Json(crate::refine::NewBody {
                title: "placement".into(),
                questions: vec![refine_question("q1")],
                replace: false,
            }),
        )
        .await
        .map_err(err)
        .unwrap();
        let landed = refine_of(app.snapshot().await).unwrap();
        assert_eq!(landed.starting, None, "round 1 did not clear the start");
        assert_eq!(landed.open, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_answer_releases_the_poll_the_agent_is_sitting_in() {
        use crate::model::{Interaction, InteractionOption, Session, MAIN};

        let (app, dir) = crate::testutil::app("ask");

        let id = Uuid::new_v4();
        let ask_id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut sess = Session::new(id, MAIN.to_string(), dir.clone(), None);
            sess.interaction = Some(Interaction {
                id: ask_id,
                thread_id: None,
                question: "rebase or stop?".into(),
                detail: None,
                options: vec![InteractionOption {
                    value: "rebase".into(),
                    label: "Rebase".into(),
                    sub: String::new(),
                    free: false,
                }],
                asked_at: std::time::SystemTime::now(),
                answer: None,
                answer_text: None,
            });
            inner.sessions.insert(id, sess);
        }

        let mut agent = axum::http::HeaderMap::new();
        let token = app.inner.read().await.sessions[&id].ask_token.clone();
        agent.insert("x-orch-ask", token.parse().unwrap());

        // Another session's agent, or any local process, must not be able to read
        // this one's answer.
        let mut wrong = axum::http::HeaderMap::new();
        wrong.insert("x-orch-ask", "not-the-token".parse().unwrap());
        assert!(
            ask_wait(State(app.clone()), Path((id, ask_id)), wrong)
                .await
                .is_err(),
            "a wrong ask token was let through"
        );

        // The agent is already waiting when the answer arrives, which is the
        // ordering that matters: a poll that started first must still be woken.
        let waiter = tokio::spawn({
            let app = app.clone();
            async move { ask_wait(State(app), Path((id, ask_id)), agent).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let _ = answer(
            State(app.clone()),
            Path(id),
            Json(AnswerBody {
                ask: ask_id,
                answer: "rebase".into(),
                text: None,
            }),
        )
        .await
        .map_err(|e| format!("{}", e.0))
        .expect("answer accepted");

        let got = tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
            .await
            .expect("the poll was never released")
            .unwrap()
            .map_err(|e| format!("{}", e.0))
            .expect("wait succeeded");
        assert_eq!(got.0["answered"], true);
        assert_eq!(got.0["answer"], "rebase");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The escape hatch: an option that asks for words is not answered by picking
    /// it, and the words travel beside the value rather than as it.
    #[tokio::test]
    async fn the_option_that_asks_for_words_is_not_answered_without_them() {
        use crate::model::{Interaction, InteractionOption, Session, MAIN};

        let (app, dir) = crate::testutil::app("ask3");
        let id = Uuid::new_v4();
        let ask_id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut sess = Session::new(id, MAIN.to_string(), dir.clone(), None);
            sess.interaction = Some(Interaction {
                id: ask_id,
                thread_id: None,
                question: "how should it be documented?".into(),
                detail: None,
                options: vec![InteractionOption {
                    value: "mine".into(),
                    label: "Let me write it…".into(),
                    sub: String::new(),
                    free: true,
                }],
                asked_at: std::time::SystemTime::now(),
                answer: None,
                answer_text: None,
            });
            inner.sessions.insert(id, sess);
        }

        let err = answer(
            State(app.clone()),
            Path(id),
            Json(AnswerBody {
                ask: ask_id,
                answer: "mine".into(),
                text: None,
            }),
        )
        .await
        .expect_err("refused with no words");
        assert!(format!("{}", err.0).contains("none were written"));

        let _ = answer(
            State(app.clone()),
            Path(id),
            Json(AnswerBody {
                ask: ask_id,
                answer: "mine".into(),
                text: Some("put it under Pushing, but say why".into()),
            }),
        )
        .await
        .map_err(|e| format!("{}", e.0))
        .expect("accepted with words");

        let inner = app.inner.read().await;
        let got = inner.sessions[&id].interaction.as_ref().unwrap();
        assert_eq!(got.answer.as_deref(), Some("mine"));
        assert_eq!(
            got.answer_text.as_deref(),
            Some("put it under Pushing, but say why")
        );
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An answer nobody offered would reach the agent as an instruction no branch
    /// was written for.
    #[tokio::test]
    async fn an_answer_that_was_not_offered_is_refused() {
        use crate::model::{Interaction, InteractionOption, Session, MAIN};

        let (app, dir) = crate::testutil::app("ask2");
        let id = Uuid::new_v4();
        let ask_id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut sess = Session::new(id, MAIN.to_string(), dir.clone(), None);
            sess.interaction = Some(Interaction {
                id: ask_id,
                thread_id: None,
                question: "rebase or stop?".into(),
                detail: None,
                options: vec![InteractionOption {
                    value: "rebase".into(),
                    label: "Rebase".into(),
                    sub: String::new(),
                    free: false,
                }],
                asked_at: std::time::SystemTime::now(),
                answer: None,
                answer_text: None,
            });
            inner.sessions.insert(id, sess);
        }
        let err = answer(
            State(app.clone()),
            Path(id),
            Json(AnswerBody {
                ask: ask_id,
                answer: "force-push".into(),
                text: None,
            }),
        )
        .await
        .expect_err("refused");
        assert!(format!("{}", err.0).contains("not one of the options"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_spas_own_origin_is_accepted() {
        assert!(origin_allowed("http://127.0.0.1:7777", 7777, None));
        assert!(origin_allowed("http://localhost:7777", 7777, None));
        assert!(!origin_allowed("http://evil.example", 7777, None));
        // A page on another port is still another origin.
        assert!(!origin_allowed("http://127.0.0.1:7778", 7777, None));
        // Guards against a DNS-rebinding host that merely contains the address.
        assert!(!origin_allowed(
            "http://127.0.0.1.evil.example:7777",
            7777,
            None
        ));
    }

    /// `(origin, is_hook, is_get, token_ok)` at port 7777.
    fn ok(origin: Option<&str>, is_hook: bool, is_get: bool, token_ok: bool) -> bool {
        origin_ok(origin, 7777, None, is_hook, is_get, token_ok)
    }

    #[test]
    fn a_present_origin_must_be_ours_whatever_else_is_true() {
        assert!(ok(Some("http://127.0.0.1:7777"), false, false, true));
        // A token does not buy a pass for a page on another origin: that is
        // exactly the request the check exists to stop.
        assert!(!ok(Some("http://evil.example"), false, false, true));
        assert!(!ok(Some("http://evil.example"), true, true, true));
    }

    #[test]
    fn a_tokened_post_with_no_origin_is_the_agents_own_shape() {
        // `skills/triage/SKILL.md` POSTs with curl, which sends no Origin. Without
        // this arm the one route an agent calls answered 403 to its only caller.
        assert!(ok(None, false, false, true));
        // Still nothing without the token.
        assert!(!ok(None, false, false, false));
    }

    /// A stray escape is not harmless, so the states that would misread it are
    /// refused by name.
    ///
    /// The two waiting ones are the point: mid-turn was driven against a real
    /// session and refused, but a question and a permission prompt cannot be
    /// arranged on demand, and those are exactly the two where the keystroke would
    /// *answer* — cancelling the one, declining the other — rather than do nothing.
    #[tokio::test]
    async fn rewind_refuses_every_state_that_would_read_an_escape_as_an_answer() {
        use crate::model::{Session, State as S, TurnReason as R, MAIN};

        let (app, dir) = crate::testutil::app("rewind");

        let at = |reason| S::YourTurn {
            since: std::time::SystemTime::now(),
            reason,
        };
        for (state, want) in [
            (at(R::AskedAQuestion), "cancel the question"),
            (at(R::NeedsPermission), "decline it"),
            (S::Working, "mid-turn"),
            (S::Starting, "still starting"),
        ] {
            let id = Uuid::new_v4();
            {
                let mut inner = app.inner.write().await;
                let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
                s.had_a_turn = true;
                s.state = state.clone();
                inner.sessions.insert(id, s);
            }
            match rewind_session(State(app.clone()), Path(id)).await {
                Err(e) => {
                    let said = format!("{:#}", e.0);
                    assert!(
                        said.contains(want),
                        "{state:?} said {said:?}, wanted {want:?}"
                    );
                }
                Ok(_) => panic!("{state:?} must not open the picker"),
            }
        }

        // And a session at the prompt with nothing behind it: the picker would
        // open on an empty conversation, which reads as a broken button.
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.state = at(R::TurnComplete);
            inner.sessions.insert(id, s); // had_a_turn stays false
        }
        let said = format!(
            "{:#}",
            rewind_session(State(app.clone()), Path(id))
                .await
                .expect_err("no conversation must refuse")
                .0
        );
        assert!(said.contains("no conversation to rewind"), "{said}");

        // And an agent whose two escapes the daemon never measured, at the one
        // state Claude Code would open its picker in.
        let id = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(id, MAIN.to_string(), dir.clone(), None);
            s.agent = crate::agent::Agent::Codex;
            s.had_a_turn = true;
            s.state = at(R::TurnComplete);
            inner.sessions.insert(id, s);
        }
        let said = format!(
            "{:#}",
            rewind_session(State(app.clone()), Path(id))
                .await
                .expect_err("codex must refuse")
                .0
        );
        assert!(said.contains("Codex has no rewind picker"), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole of what makes `orch kill` safe to put on the ask token: it ends
    /// the caller's own spawns unasked, and anything else only after the person
    /// said yes to the daemon's own question. Only the refusals and the ask are
    /// driven here, since accepting forgets a record and tears a worktree down,
    /// which is what the e2e flows are for.
    /// A daemon nobody hosts has no other projects, and says so rather than ask
    /// the person about a spawn it could never make.
    #[tokio::test]
    async fn spawn_in_another_project_is_refused_without_a_host() {
        use crate::model::{Session, MAIN};

        let (app, dir) = crate::testutil::app("elsewhere");
        let caller = Uuid::new_v4();
        app.inner
            .write()
            .await
            .sessions
            .insert(caller, Session::new(caller, MAIN.to_string(), dir, None));
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-orch-token", "t".parse().unwrap());
        let body = SpawnBody {
            workspace: None,
            worktree: false,
            name: None,
            project: Some("other".into()),
            prompt: None,
            model: None,
            effort: None,
        };
        let said = format!(
            "{:#}",
            spawn_from_session(State(app.clone()), Path(caller), headers, Json(body))
                .await
                .expect_err("must refuse")
                .0
        );
        assert!(said.contains("no other projects"), "{said}");
        assert!(app.inner.read().await.sessions[&caller]
            .interaction
            .is_none());
    }

    #[tokio::test]
    async fn discard_asks_before_ending_a_session_the_caller_did_not_spawn() {
        use crate::model::{Session, MAIN};

        let (app, dir) = crate::testutil::app("discard");

        let caller = Uuid::new_v4();
        let mine = Uuid::new_v4();
        let someone_elses = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            for id in [caller, mine, someone_elses] {
                let s = Session::new(id, MAIN.to_string(), dir.clone(), None);
                inner.sessions.insert(id, s);
            }
            // Spawned by a third session, not by the caller — the shape an agent
            // reaches by misreading a uuid out of `orch ls`.
            inner.sessions.get_mut(&someone_elses).unwrap().spawned_by = Some(Uuid::new_v4());
            inner.sessions.get_mut(&mine).unwrap().spawned_by = Some(caller);
        }

        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-orch-token", "t".parse().unwrap());
        let discard = |child: Uuid| {
            discard_spawned(State(app.clone()), Path((caller, child)), headers.clone())
        };

        for (child, want) in [
            // The caller could not wait on its own answer.
            (caller, "is this session"),
            (Uuid::new_v4(), "no such session"),
        ] {
            let said = format!("{:#}", discard(child).await.expect_err("must refuse").0);
            assert!(
                said.contains(want),
                "{child} said {said:?}, wanted {want:?}"
            );
        }

        // Someone else's session is a question, and nothing is ended yet.
        let asked = discard(someone_elses)
            .await
            .unwrap_or_else(|e| panic!("asks: {:#}", e.0))
            .0;
        assert_eq!(asked["asked"], true);
        let ask: Uuid = asked["ask"].as_str().unwrap().parse().unwrap();
        {
            let inner = app.inner.read().await;
            assert!(inner.sessions.contains_key(&someone_elses));
            let k = inner.sessions[&caller].approval_ask.clone().unwrap();
            assert_eq!(
                (k.id, k.act, k.granted),
                (ask, Approval::Kill(someone_elses), false)
            );
        }
        // A second ask while the first is open is refused, like any ask.
        let said = format!("{:#}", discard(someone_elses).await.expect_err("busy").0);
        assert!(said.contains("already asking"), "{said}");

        // A no grants nothing.
        let _ = answer(
            State(app.clone()),
            Path(caller),
            Json(AnswerBody {
                ask,
                answer: DECLINE.into(),
                text: None,
            }),
        )
        .await
        .unwrap_or_else(|e| panic!("answered: {:#}", e.0));
        assert!(
            !app.inner.read().await.sessions[&caller]
                .approval_ask
                .as_ref()
                .unwrap()
                .granted
        );

        // An agent's own `orch ask` offering the same value grants nothing either:
        // only the daemon's ask id counts.
        {
            let mut inner = app.inner.write().await;
            let s = inner.sessions.get_mut(&caller).unwrap();
            s.interaction = None;
        }
        let asked = discard(someone_elses)
            .await
            .unwrap_or_else(|e| panic!("asks again: {:#}", e.0))
            .0;
        let real: Uuid = asked["ask"].as_str().unwrap().parse().unwrap();
        let forged = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let s = inner.sessions.get_mut(&caller).unwrap();
            let mut i = s.interaction.clone().unwrap();
            i.id = forged;
            s.interaction = Some(i);
        }
        let _ = answer(
            State(app.clone()),
            Path(caller),
            Json(AnswerBody {
                ask: forged,
                answer: APPROVE.into(),
                text: None,
            }),
        )
        .await
        .unwrap_or_else(|e| panic!("answered: {:#}", e.0));
        let k = app.inner.read().await.sessions[&caller]
            .approval_ask
            .clone()
            .unwrap();
        assert_eq!((k.id, k.granted), (real, false));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `orch rename` names the caller's own spawns unasked, anything else only on
    /// a yes for that exact name, and a blank name clears it. Driven to the end,
    /// unlike the discard test above: a rename only writes a field, so the
    /// accepting path is cheap to prove.
    #[tokio::test]
    async fn rename_asks_before_naming_a_session_the_caller_did_not_spawn() {
        use crate::model::{Session, MAIN};

        let (app, dir) = crate::testutil::app("name-spawned");

        let caller = Uuid::new_v4();
        let mine = Uuid::new_v4();
        let someone_elses = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            for id in [caller, mine, someone_elses] {
                let s = Session::new(id, MAIN.to_string(), dir.clone(), None);
                inner.sessions.insert(id, s);
            }
            inner.sessions.get_mut(&someone_elses).unwrap().spawned_by = Some(Uuid::new_v4());
            inner.sessions.get_mut(&mine).unwrap().spawned_by = Some(caller);
        }

        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-orch-token", "t".parse().unwrap());
        let named = |n: &str| {
            Json(Rename {
                name: Some(n.to_string()),
            })
        };

        let said = format!(
            "{:#}",
            name_spawned(
                State(app.clone()),
                Path((caller, Uuid::new_v4())),
                headers.clone(),
                named("story 42"),
            )
            .await
            .expect_err("must refuse")
            .0
        );
        assert!(said.contains("no such session"), "{said}");

        let rename = |child: Uuid, n: &'static str| {
            name_spawned(
                State(app.clone()),
                Path((caller, child)),
                headers.clone(),
                named(n),
            )
        };
        let say_yes = |ask: &serde_json::Value| {
            let ask: Uuid = ask["ask"].as_str().unwrap().parse().unwrap();
            answer(
                State(app.clone()),
                Path(caller),
                Json(AnswerBody {
                    ask,
                    answer: APPROVE.into(),
                    text: None,
                }),
            )
        };
        // Someone else's row, and your own: nobody spawned you, so it is the
        // human's to name, and they are asked.
        for child in [someone_elses, caller] {
            let asked = rename(child, "story 42")
                .await
                .unwrap_or_else(|e| panic!("asks: {:#}", e.0))
                .0;
            assert_eq!(asked["asked"], true);
            assert_eq!(app.inner.read().await.sessions[&child].name, None);
            let _ = say_yes(&asked)
                .await
                .unwrap_or_else(|e| panic!("answered: {:#}", e.0));
            // A yes to "story 42" is not a yes to another name.
            let other = rename(child, "story 43")
                .await
                .unwrap_or_else(|e| panic!("asks again: {:#}", e.0))
                .0;
            assert_eq!(other["asked"], true, "{other}");
            let _ = say_yes(&other)
                .await
                .unwrap_or_else(|e| panic!("answered: {:#}", e.0));
            let done = rename(child, "story 43")
                .await
                .unwrap_or_else(|e| panic!("renames: {:#}", e.0))
                .0;
            assert_eq!(done["name"], "story 43");
            // Spent: the same rename again is a new question.
            let again = rename(child, "story 43")
                .await
                .unwrap_or_else(|e| panic!("asks: {:#}", e.0))
                .0;
            assert_eq!(again["asked"], true);
            app.inner
                .write()
                .await
                .sessions
                .get_mut(&caller)
                .unwrap()
                .interaction = None;
        }

        let out = name_spawned(
            State(app.clone()),
            Path((caller, mine)),
            headers.clone(),
            named("  story 42: invoice totals  "),
        )
        .await
        .unwrap_or_else(|e| panic!("its own spawn: {:#}", e.0))
        .0;
        assert_eq!(out["name"], "story 42: invoice totals");
        {
            let inner = app.inner.read().await;
            assert_eq!(
                inner.sessions[&mine].name.as_deref(),
                Some("story 42: invoice totals")
            );
            // The asked ones carry the name they were said yes to, not the one
            // asked about after.
            assert_eq!(
                inner.sessions[&someone_elses].name.as_deref(),
                Some("story 43")
            );
            assert_eq!(inner.sessions[&caller].name.as_deref(), Some("story 43"));
        }

        // The standing yes (#82): the next name of that session goes without a
        // question, another session still asks, and it ends when either of the two is
        // closed.
        for end in ["target closed", "caller closed"] {
            app.inner
                .write()
                .await
                .sessions
                .get_mut(&caller)
                .unwrap()
                .interaction = None;
            let asked = rename(someone_elses, "open")
                .await
                .unwrap_or_else(|e| panic!("{:#}", e.0))
                .0;
            assert_eq!(asked["asked"], true, "asks first: {end}");
            let _ = answer(
                State(app.clone()),
                Path(caller),
                Json(AnswerBody {
                    ask: asked["ask"].as_str().unwrap().parse().unwrap(),
                    answer: APPROVE_ALWAYS.into(),
                    text: None,
                }),
            )
            .await
            .unwrap_or_else(|e| panic!("{:#}", e.0));
            for name in ["open", "reviewed", "merged"] {
                let done = rename(someone_elses, name)
                    .await
                    .unwrap_or_else(|e| panic!("{:#}", e.0))
                    .0;
                assert_eq!(done["name"], name, "{end}");
            }
            let own = rename(caller, "me")
                .await
                .unwrap_or_else(|e| panic!("{:#}", e.0))
                .0;
            assert_eq!(own["asked"], true, "the yes was for one session: {end}");
            match end {
                "target closed" => app.inner.write().await.end_rename_grants(someone_elses),
                _ => app.inner.write().await.end_rename_grants(caller),
            }
            assert!(
                app.inner.read().await.sessions[&someone_elses]
                    .rename_grants
                    .is_empty(),
                "{end}"
            );
        }

        // Blank clears it, so the row falls back to the ai-title.
        let cleared = name_spawned(
            State(app.clone()),
            Path((caller, mine)),
            headers,
            named(" "),
        )
        .await
        .unwrap_or_else(|e| panic!("clearing is a rename too: {:#}", e.0))
        .0;
        assert!(cleared["name"].is_null(), "{cleared}");
        assert_eq!(app.inner.read().await.sessions[&mine].name, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **The router itself, walked: a session route is an ask route exactly when
    /// its handler checks the ask token.** The lists below are a person's memory
    /// of the routes; this reads the real ones. An ask route skips the origin and
    /// the app token, so an app route whose name happened to end in an ask suffix
    /// would answer anybody; and an ask route left off `ASK_ROUTES` answers
    /// "bad origin" to the agent it exists for. Both fail here, by name.
    #[test]
    fn a_session_route_is_an_ask_route_exactly_when_its_handler_checks_the_token() {
        const ROUTER: &str = include_str!("../../orchd-serve/src/lib.rs");
        // The modules whose handlers sit on a session route, by the prefix the
        // router names them with.
        const HERE: [(&str, &str); 3] = [
            ("review_tab_api::", include_str!("review_tab_api.rs")),
            ("api::", include_str!("api.rs")),
            ("trigger_api::", include_str!("trigger_api.rs")),
        ];
        // The body of `fn name` in its file, up to the next item at column 0.
        let body = |handler: &str| -> Option<&str> {
            let (src, name) = HERE
                .iter()
                .find_map(|(m, src)| Some((*src, handler.strip_prefix(m)?)))?;
            let at = ["pub async fn ", "pub(crate) async fn ", "async fn "]
                .iter()
                .find_map(|lead| src.find(&format!("\n{lead}{name}(")))?;
            let rest = &src[at + 1..];
            let end = rest[1..].find("\n}\n").map_or(rest.len(), |e| e + 1 + 3);
            Some(&rest[..end])
        };
        let mut seen = 0;
        for chunk in ROUTER.split(".route(").skip(1) {
            let Some(path) = chunk.split('"').nth(1) else {
                continue;
            };
            if !path.starts_with("/api/session/") {
                continue;
            }
            // `:id` and friends, as a request would name them.
            let concrete: String = path
                .split('/')
                .map(|seg| if seg.starts_with(':') { "x" } else { seg })
                .collect::<Vec<_>>()
                .join("/");
            let handlers: Vec<&str> = ["post(", "get("]
                .iter()
                .flat_map(|m| chunk.match_indices(m).map(|(i, _)| &chunk[i + m.len()..]))
                .map(|h| {
                    let end = h
                        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
                        .unwrap_or(h.len());
                    &h[..end]
                })
                .collect();
            for handler in handlers {
                seen += 1;
                let checks = body(handler).is_some_and(|b| b.contains("ask_token_ok("));
                assert_eq!(
                    is_ask_route(&concrete),
                    checks,
                    "{path} ({handler}): an ask route must check the ask token, and a route \
                     that checks it must be in ASK_ROUTES"
                );
            }
        }
        assert!(
            seen > 20,
            "the router was not read: only {seen} session handlers"
        );
    }

    #[test]
    fn every_route_the_vendored_prompts_call_on_the_ask_token_is_exempt() {
        // The literal paths the vendored prompts curl.
        for p in [
            "/api/session/<id>/ask",
            "/api/session/<id>/ask/<ask>/wait",
            "/api/session/<id>/spawn",
            // `orch run`. Named processes only, so this exemption widens what an
            // agent can start without widening it to arbitrary commands (§12).
            "/api/session/<id>/process",
            "/api/session/<id>/process-stop",
            "/api/session/<id>/spawned/<child>/at-rest",
            // `orch kill`. Only the caller's own spawns, which `discard_spawned`
            // enforces from the record — the exemption is what lets it be called at
            // all, not what decides which sessions it reaches.
            "/api/session/<id>/spawned/<child>/discard",
            // `orch rename`. The caller's own spawns, which `name_spawned` checks.
            "/api/session/<id>/spawned/<child>/name",
            // `orch teardown`. Any worktree, through the ordinary preflight.
            "/api/session/<id>/teardown",
            // `orch outside`, and the push guard's read of what it granted. The
            // guard is a `command` hook: it has the session's ask token and no
            // app token, so a missing entry here would make the grant unreadable
            // and the refusal permanent.
            "/api/session/<id>/outside",
            // `orch wait`, the agent's side of Refine's queue.
            "/api/session/<id>/inbox",
            "/api/session/<id>/refine-new",
            "/api/session/<id>/refine-patch",
            "/api/session/<id>/refine-finish",
            "/api/session/<id>/review-write",
            "/api/session/<id>/review-payload",
            // `orch done`, on the caller's own pass and nothing else.
            "/api/session/<id>/pass-done",
            // `orch automations`, each a question to the person first.
            "/api/session/<id>/rule-save",
            "/api/session/<id>/rule-delete",
            "/api/session/<id>/rule-run",
        ] {
            assert!(is_ask_route(p), "{p} must not need the app token");
        }
        // And nothing else on the session: these are the SPA's, on the app token.
        for p in [
            "/api/session/<id>/kill",
            "/api/session/<id>/answer",
            "/api/session/<id>/choose",
            "/api/session/<id>/interrupt",
            // What only the person may say on the Review tab, Post included.
            "/api/session/<id>/review/say",
            "/api/session/<id>/fork",
            // The unrestricted delete the rail's own button uses. `/discard` above
            // exists *because* this one must stay out of the agent's reach.
            "/api/session/<id>/delete",
            // The rail's rename, which reaches any session. `orch rename` is
            // `/spawned/<child>/name` precisely so this one stays out of reach.
            "/api/session/<id>/rename",
            "/api/state",
            // The drawer's own button, which restarts a *running* process. Named
            // the same thing, deliberately not the agent's.
            "/api/workspace/main/process/docker/restart",
            // The rail's teardown. Same verb as `orch teardown`, which is only safe
            // because this one is outside the `/api/session/` prefix.
            "/api/workspace/pr-1/teardown",
            // The page's own save and Run now, which ask nobody.
            "/api/automations",
            "/api/automations/rule/<id>/run",
        ] {
            assert!(!is_ask_route(p), "{p} is not the agent's to call");
        }
    }

    #[test]
    fn a_no_origin_get_or_hook_still_passes_untokened() {
        assert!(ok(None, false, true, false));
        assert!(ok(None, true, false, false));
    }

    #[test]
    fn host_must_be_loopback() {
        assert!(host_allowed("127.0.0.1:7777", 7777));
        assert!(host_allowed("localhost:7777", 7777));
        assert!(!host_allowed("evil.example:7777", 7777));
        assert!(!host_allowed("127.0.0.1", 7777));
    }

    /// A worktree whose session auto-resume has not reached yet is occupied, the
    /// way main is: a `+` in the stagger window used to start a second agent there.
    /// The session being resumed is the one thing that does not occupy its own tree.
    #[tokio::test]
    async fn a_session_waiting_to_resume_holds_its_worktree() {
        use std::sync::atomic::Ordering::SeqCst;

        let (app, _dir) = crate::testutil::app("waitwt");
        let waiting = Uuid::new_v4();
        {
            let mut inner = app.inner.write().await;
            let mut s = Session::new(
                waiting,
                "feat".to_string(),
                std::path::PathBuf::from("/tmp"),
                None,
            );
            s.set_state(crate::model::State::Exited);
            inner.sessions.insert(waiting, s);
        }
        app.pending_resume
            .lock()
            .expect("the pending set")
            .insert(waiting);
        app.auto_resuming.store(true, SeqCst);

        assert!(
            refuse_if_occupied(&app, "feat", None).await.is_err(),
            "a new session must not land beside one coming back"
        );
        assert!(
            refuse_if_occupied(&app, "feat", Some(waiting))
                .await
                .is_ok(),
            "resuming that session by hand is not a second one"
        );
        assert!(
            refuse_if_occupied(&app, "other", None).await.is_ok(),
            "another tree is not held by it"
        );

        // Over once auto-resume is, or a resume that failed would hold the tree.
        app.auto_resuming.store(false, SeqCst);
        assert!(
            refuse_if_occupied(&app, "feat", None).await.is_ok(),
            "a failed resume does not hold the tree for good"
        );
    }
}
