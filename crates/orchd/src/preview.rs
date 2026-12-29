//! A workspace's HTML, served to the file pane's preview frame.
//!
//! **The page cannot render HTML itself, and that is deliberate.** It carries the
//! app token on `window.__ORCH__`, no CSP applies to it, and ESLint refuses every
//! HTML sink for that reason (`tools/eslint.config.mjs`). So a preview is an
//! iframe with `sandbox="allow-scripts"` and no `allow-same-origin`: its scripts
//! run in an opaque origin that can read neither the page nor the token, and every
//! API call it makes arrives with `Origin: null`, which [`crate::api::guard`]
//! refuses.
//!
//! **The frame loads from here rather than from `srcdoc`**, so the page's own
//! `<link href="app.css">` and `<script src="app.js">` resolve. The token is in
//! the *path* for the same reason: a relative URL keeps the path and drops the
//! query. The frame's scripts can read it off `location`, so it grants nothing
//! the app token does — only reads, only in one workspace, and only files that
//! pass [`servable`].

use axum::extract::{Json, Path as AxPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;

use crate::api::{refuse, ApiError, ApiResult};
use crate::model::PreviewGrant;
use crate::state::AppState;

/// Largest file the route serves. A page's assets, not a video archive.
const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Largest audio or video file the pane plays: ten minutes of CD-quality wav.
/// **WebKit asks for a whole video in one range**, and [`media_answer`] holds the
/// range it answers in memory, so a higher limit needs a streamed answer first.
const PLAYED_MAX: u64 = 100 * 1024 * 1024;

#[derive(Deserialize)]
pub struct OpenBody {
    #[serde(default)]
    pub workspace: String,
    pub path: String,
    /// `path` is a file no workspace holds, absolute or `~/`, and `workspace` is
    /// ignored. See [`outside_file`].
    #[serde(default)]
    pub outside: bool,
    /// For a picture on a refinement's question: serve the page with the card's script in it. Never
    /// with `outside`, which is the file pane's.
    #[serde(default)]
    pub picture: bool,
}

#[derive(Serialize)]
pub struct Opened {
    /// The page builds the URL, `/preview/<token>/<path>`, because it already
    /// encodes paths segment by segment and the daemon would only do it again.
    pub token: String,
}

/// Mint (or reuse) the token that lets the frame read this page's workspace.
pub async fn open(State(app): State<Arc<AppState>>, Json(b): Json<OpenBody>) -> ApiResult<Opened> {
    let lower = b.path.to_ascii_lowercase();
    if !(lower.ends_with(".html") || lower.ends_with(".htm")) {
        refuse!("only an .html file can be previewed");
    }
    if b.outside {
        let raw = b.path.clone();
        let Some(file) =
            crate::proc::run_blocking("checking a page to preview", move || outside_file(&raw))
                .await?
        else {
            refuse!("{} cannot be read", b.path);
        };
        return Ok(Json(Opened {
            token: mint(
                &app,
                PreviewGrant {
                    workspace: String::new(),
                    page: b.path,
                    page_ignored: false,
                    outside: Some(file),
                    picture: false,
                    linked: None,
                },
            ),
        }));
    }
    let Some(root) = app.workspace_path(&b.workspace).await else {
        refuse!("unknown workspace {}", b.workspace);
    };
    /* **The checkout, not a list of shared directories.** This took
    `shared_worktree_paths` — the per-repo exception list that let a symlink out
    of a worktree stay writable — and that setting is gone: `resolve_in_workspace`
    bounds at the *checkout* now, so a path shared in from main resolves inside
    the bound without anybody naming it (#34). Preview reads rather than writes,
    and the bound it wants is the same one. */
    let (page, shared) = (b.path.clone(), app.cfg.main_checkout.clone());
    let picture = b.picture;
    let (page_ignored, linked) =
        crate::proc::run_blocking("checking a page to preview", move || {
            let at = match crate::edit::resolve_in_workspace(&root, &page, &shared) {
                Ok(at) => at,
                Err(e) => match picture.then(|| linked_folder(&root, &page)).flatten() {
                    Some(folder) => return Ok((true, Some(folder))),
                    None => return Err(e),
                },
            };
            if !at.is_file() {
                anyhow::bail!("{page} is not a file");
            }
            anyhow::Ok((crate::search::is_ignored(&root, &page), None))
        })
        .await??;

    let grant = PreviewGrant {
        workspace: b.workspace,
        page: b.path,
        page_ignored,
        outside: None,
        picture,
        linked,
    };
    Ok(Json(Opened {
        token: mint(&app, grant),
    }))
}

/// The token for `grant`, reused when the same page was opened before, so
/// opening it again is not a new entry.
fn mint(app: &AppState, grant: PreviewGrant) -> String {
    let mut previews = app.previews.lock().unwrap_or_else(|e| e.into_inner());
    previews
        .iter()
        .find(|(_, g)| **g == grant)
        .map(|(t, _)| t.clone())
        .unwrap_or_else(|| {
            let t = crate::secret::random_token();
            previews.insert(t.clone(), grant);
            t
        })
}

/// One file of a previewed page.
///
/// A refusal is a bare `404` with no reason: the reader is a script in a sandbox,
/// and telling it *why* a path was refused tells it what exists.
pub async fn serve(
    State(app): State<Arc<AppState>>,
    AxPath((token, rel)): AxPath<(String, String)>,
) -> Response {
    let grant = {
        let previews = app.previews.lock().unwrap_or_else(|e| e.into_inner());
        previews.get(&token).cloned()
    };
    let Some(grant) = grant else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Taken before the grant moves into the read below.
    let picture_page = grant.picture.then(|| grant.page.clone());
    let read = if let Some(file) = grant.outside.clone() {
        // The page alone, by its own name: nothing beside it is served.
        let own = file.file_name().and_then(|n| n.to_str()) == Some(rel.as_str());
        crate::proc::run_blocking("serving a preview file", move || {
            own.then(|| read_capped(&file)).flatten()
        })
        .await
    } else {
        serve_from_workspace(&app, grant, rel.clone()).await
    };
    let Ok(Some(bytes)) = read else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let bytes = if picture_page.as_deref() == Some(rel.as_str()) {
        with_picture(bytes)
    } else {
        bytes
    };
    preview_response(&rel, bytes)
}

/// The bytes at `at` when it is a regular file no larger than [`MAX_BYTES`].
/// What a refinement's picture runs inside its page (`web/frame/picture.js`).
const PICTURE: &str = include_str!("../../../web/frame/picture.js");

/// The page with the card's script added, for a refinement's picture.
///
/// **One inline `<script>`, at serve time, and nothing else.** The file on disk is
/// the agent's and stays exactly as it wrote it — Lavish's rule, and the one that
/// keeps a page openable without orchd. Inline rather than a second route, because
/// the frame is an opaque origin and a script it fetched would need the CORS answer
/// this route already gives everything; inline needs nothing. Before `</body>` when
/// there is one, so the page's own DOM exists when it runs; at the end otherwise.
pub fn with_picture(page: Vec<u8>) -> Vec<u8> {
    let tag = format!("<script data-orch-picture>{PICTURE}</script>");
    let text = String::from_utf8_lossy(&page);
    let at = text.to_ascii_lowercase().rfind("</body>");
    let mut out = String::with_capacity(text.len() + tag.len());
    match at {
        Some(at) => {
            out.push_str(&text[..at]);
            out.push_str(&tag);
            out.push_str(&text[at..]);
        }
        None => {
            out.push_str(&text);
            out.push_str(&tag);
        }
    }
    out.into_bytes()
}

fn read_capped(at: &Path) -> Option<Vec<u8>> {
    let md = std::fs::metadata(at).ok()?;
    if !md.is_file() || md.len() > MAX_BYTES {
        return None;
    }
    std::fs::read(at).ok()
}

/// One file of a page a workspace holds, under [`servable`]'s rules.
async fn serve_from_workspace(
    app: &AppState,
    grant: PreviewGrant,
    rel: String,
) -> anyhow::Result<Option<Vec<u8>>> {
    let Some(root) = app.workspace_path(&grant.workspace).await else {
        return Ok(None);
    };
    // The checkout is the bound; see `open` above.
    let shared = app.cfg.main_checkout.clone();
    let path = rel;
    crate::proc::run_blocking("serving a preview file", move || {
        if !servable(&path, &grant, |p| crate::search::is_ignored(&root, p)) {
            return None;
        }
        let at = match &grant.linked {
            Some(folder) => in_linked(folder, &grant.page, &path)?,
            None => crate::edit::resolve_in_workspace(&root, &path, &shared).ok()?,
        };
        read_capped(&at)
    })
    .await
}

/// The real folder of a picture's page that a link in the worktree leads out of the
/// checkout to. **Pictures only**: an agent writes one under `.plan/`, which a repo may
/// link to a folder all its worktrees share, and names it to the card itself.
fn linked_folder(root: &Path, page: &str) -> Option<std::path::PathBuf> {
    let named = Path::new(page);
    if !named
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    let at = std::fs::canonicalize(root.join(named)).ok()?;
    if !at.is_file() || at.components().any(|c| c.as_os_str() == ".git") {
        return None;
    }
    at.parent().map(Path::to_path_buf)
}

/// `rel` in a [`linked_folder`]: beside the page or below it, wherever its own links lead.
fn in_linked(folder: &Path, page: &str, rel: &str) -> Option<std::path::PathBuf> {
    let own = Path::new(rel)
        .strip_prefix(Path::new(page).parent()?)
        .ok()?;
    let at = std::fs::canonicalize(folder.join(own)).ok()?;
    at.starts_with(folder).then_some(at)
}

/// A preview file's answer, with the headers that keep it sandboxed.
fn preview_response(rel: &str, bytes: Vec<u8>) -> Response {
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type(rel)),
    );
    /* **Sandboxed by the response too, not only by the frame.** Opened in a tab of
    its own, a preview URL would otherwise run with this daemon's origin, where a
    `fetch` sends a same-origin Origin and the guard lets it through. */
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox allow-scripts"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // An edit and a reload should show the edit.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    /* A `<script type="module">` loads in CORS mode, and from an opaque origin it
    asks as `null`. `*` rather than `null`, because a sandboxed frame is not the
    only opaque origin and this carries no credentials anyway. */
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

#[derive(Deserialize)]
pub struct MediaQuery {
    pub workspace: String,
    pub path: String,
}

/// Whether the pane plays a file of this type, rather than showing it whole.
fn is_played(kind: &str) -> bool {
    kind.starts_with("audio/") || kind.starts_with("video/")
}

/// The type of a file the pane shows through an element of its own, an `<img>`, an
/// `<audio>` or a `<video>`, or `None` for one it reads as text.
pub(crate) fn media_type(rel: &str) -> Option<&'static str> {
    let kind = content_type(rel);
    (kind.starts_with("image/") || is_played(kind)).then_some(kind)
}

/// The largest file at `at` a pane is handed.
fn largest(at: &Path) -> u64 {
    if is_played(content_type(&at.to_string_lossy())) {
        PLAYED_MAX
    } else {
        MAX_BYTES
    }
}

/// One image, audio or video file, for the file pane's own element.
///
/// **Here rather than in `/api/file`**, which answers JSON with text in it and
/// refuses a binary file on purpose. None of those elements can send the app token,
/// and none needs one: this is a GET, which the guard serves without one, the same
/// as the text the pane already reads.
///
/// **Those three only, and sandboxed.** The page is trusted, so this has none of
/// [`servable`]'s rules; what it must not be is a way to serve a workspace's HTML
/// from this daemon's origin. An SVG opened in a tab of its own runs its scripts,
/// so every answer carries a CSP that forbids them, and any other type is a 404.
pub async fn media(
    State(app): State<Arc<AppState>>,
    method: Method,
    asked: HeaderMap,
    Query(q): Query<MediaQuery>,
) -> Response {
    let Some(kind) = media_type(&q.path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(root) = app.workspace_path(&q.workspace).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // The bound the file pane reads text under, so an image a shared folder
    // links in opens like the notes beside it. No such element runs anything.
    let shared = app.cfg.main_checkout.clone();
    let found = crate::proc::run_blocking("finding a media file", move || {
        let (at, _) = crate::edit::resolve_to_read(&root, &q.path, &shared).ok()?;
        Some(at)
    })
    .await;
    media_answer(kind, found.ok().flatten(), &method, &asked).await
}

/// What a `Range` header asks of a file `total` bytes long.
#[derive(Debug, PartialEq)]
enum Asked {
    /// No range, or one this does not read, which the RFC answers with the file.
    Whole,
    /// `from..to`, `to` past the last byte.
    Part(u64, u64),
    /// A range that starts past the end.
    Nothing,
}

/// Read a `Range` header: one range of bytes, which is all a media element sends.
fn range_of(header: Option<&str>, total: u64) -> Asked {
    let Some((from, to)) = header
        .and_then(|h| h.strip_prefix("bytes="))
        .and_then(|r| r.split_once('-'))
    else {
        return Asked::Whole;
    };
    if from.is_empty() {
        // `-500` is the last 500 bytes.
        return match to.parse::<u64>() {
            Ok(0) => Asked::Nothing,
            Ok(_) if total == 0 => Asked::Nothing,
            Ok(n) => Asked::Part(total.saturating_sub(n), total),
            Err(_) => Asked::Whole,
        };
    }
    let Ok(from) = from.parse::<u64>() else {
        return Asked::Whole;
    };
    let to = match to {
        "" => total,
        // The header's end is the last byte itself, not one past it.
        n => match n.parse::<u64>() {
            Ok(n) if n >= from => n.saturating_add(1).min(total),
            _ => return Asked::Whole,
        },
    };
    if from >= total {
        Asked::Nothing
    } else {
        Asked::Part(from, to)
    }
}

/// The answer for a resolved media file, or a 404 without one. Shared by
/// every media route, so they cannot drift apart on what makes serving them safe.
///
/// **It answers byte ranges**, which Apple asks of a server that feeds a media
/// element in WebKit, and which is how a seek reads only the part it lands on.
///
/// A HEAD reads nothing: the page's underline check is one per printed path.
pub(crate) async fn media_answer(
    kind: &'static str,
    at: Option<std::path::PathBuf>,
    method: &Method,
    asked: &HeaderMap,
) -> Response {
    let head = *method == Method::HEAD;
    let range = asked
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let read = crate::proc::run_blocking("reading a media file", move || {
        use std::io::{Read, Seek, SeekFrom};
        let at = at?;
        let md = std::fs::metadata(&at).ok()?;
        if !md.is_file() || md.len() > largest(&at) {
            return None;
        }
        let total = md.len();
        let part = range_of(range.as_deref(), total);
        let (from, to) = match part {
            Asked::Whole => (0, total),
            Asked::Part(from, to) => (from, to),
            Asked::Nothing => (0, 0),
        };
        let mut bytes = Vec::new();
        if !head {
            let mut file = std::fs::File::open(&at).ok()?;
            file.seek(SeekFrom::Start(from)).ok()?;
            file.take(to - from).read_to_end(&mut bytes).ok()?;
        }
        Some((part, total, bytes))
    })
    .await;
    let Ok(Some((part, total, bytes))) = read else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if head {
        return StatusCode::OK.into_response();
    }
    let (status, says) = match part {
        Asked::Whole => (StatusCode::OK, None),
        // From the bytes read, so a file cut short underneath still adds up.
        Asked::Part(from, _) if !bytes.is_empty() => (
            StatusCode::PARTIAL_CONTENT,
            Some(format!(
                "bytes {from}-{}/{total}",
                from + bytes.len() as u64 - 1
            )),
        ),
        Asked::Part(..) | Asked::Nothing => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            Some(format!("bytes */{total}")),
        ),
    };
    let mut response = (status, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Some(v) = says.and_then(|s| HeaderValue::from_str(&s).ok()) {
        headers.insert(header::CONTENT_RANGE, v);
    }
    // An SVG opened in a tab of its own runs its scripts, so none may.
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // A screenshot an agent just rewrote is the one you are opening it to see.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
pub struct ScratchpadQuery {
    pub session: uuid::Uuid,
    /// As the agent printed it: absolute, or `scratchpad/<file>`.
    pub path: String,
}

/// One image, audio or video file out of a session's Claude Code scratchpad, for the file pane.
///
/// **Outside every workspace, so the workspace bound cannot answer for it.** An
/// agent writes its screenshots to `<tmp>/claude-<uid>/<slug>/<session>/scratchpad`,
/// prints that path, and the path was refused before it was ever underlined. This
/// serves that one folder for the session it belongs to and nothing else: the
/// file is resolved first, links and all, and only then checked against
/// [`in_scratchpad`], so a link inside the scratchpad pointing out of it is a 404.
///
/// The layout is Claude Code's, not a contract. If it moves, these links stop
/// working; they cannot start reading anything else. Answered as [`media`] is.
pub async fn scratchpad_media(
    State(app): State<Arc<AppState>>,
    method: Method,
    asked: HeaderMap,
    Query(q): Query<ScratchpadQuery>,
) -> Response {
    let Some(kind) = media_type(&q.path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    media_answer(kind, scratchpad_at(&app, q).await, &method, &asked).await
}

/// A text file out of a session's scratchpad, as `/api/file` answers one: the
/// handoffs and notes an agent writes there, under the same bound as its images.
/// Refused when it is not UTF-8, the way `/api/file` refuses a binary file.
pub async fn scratchpad_file(
    State(app): State<Arc<AppState>>,
    method: Method,
    Query(q): Query<ScratchpadQuery>,
) -> Response {
    if media_type(&q.path).is_some() {
        return StatusCode::NOT_FOUND.into_response();
    }
    // The page's underline check is a HEAD, one per path an agent prints. axum
    // answers HEAD through this handler, so without this each check read the
    // whole file and encoded it to throw the body away.
    if method == Method::HEAD {
        return match scratchpad_at(&app, q).await {
            Some(_) => StatusCode::OK.into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    let at = scratchpad_at(&app, q).await;
    let read = crate::proc::run_blocking("reading a scratchpad file", move || {
        String::from_utf8(std::fs::read(at?).ok()?).ok()
    })
    .await;
    let Ok(Some(content)) = read else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = Json(serde_json::json!({ "content": content })).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Deserialize)]
pub struct OutsideQuery {
    /// As the agent printed it: absolute, or `~/`.
    pub path: String,
}

/// `raw` as a file no workspace holds that the file pane may show: absolute or
/// `~/`, resolved through links, a regular file, and no larger than
/// [`largest`] allows. `None` for anything else.
///
/// **Read-only, and only ever shown.** An agent leaves a plan or a report outside
/// every workspace (`~/development/claude-plans/...`) and prints the path; the
/// pane used to refuse it as "outside this workspace". Nothing here writes, runs
/// or hands a file to another program, and the page reading it is the trusted
/// one, behind the same origin guard as every other route. The editor cannot
/// open it: it writes to a workspace.
pub(crate) fn outside_file(raw: &str) -> Option<std::path::PathBuf> {
    let path = crate::api::absolute_or_home(raw.trim()).ok()?;
    let at = std::fs::canonicalize(path).ok()?;
    let md = std::fs::metadata(&at).ok()?;
    (md.is_file() && md.len() <= largest(&at)).then_some(at)
}

/// A text file no workspace holds, as `/api/file` answers one. See
/// [`outside_file`] for the bound. Refused when it is not UTF-8.
pub async fn outside_text(method: Method, Query(q): Query<OutsideQuery>) -> Response {
    if media_type(&q.path).is_some() {
        return StatusCode::NOT_FOUND.into_response();
    }
    // The underline check is a HEAD, one per printed path: answered without a read.
    let head = method == Method::HEAD;
    let read = crate::proc::run_blocking("reading a file outside the workspaces", move || {
        let at = outside_file(&q.path)?;
        if head {
            return Some(String::new());
        }
        String::from_utf8(std::fs::read(at).ok()?).ok()
    })
    .await;
    let Ok(Some(content)) = read else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if head {
        return StatusCode::OK.into_response();
    }
    let mut response = Json(serde_json::json!({ "content": content })).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// An image, audio or video file no workspace holds, under [`outside_file`]'s bound and
/// answered as [`media`] is.
pub async fn outside_media(
    method: Method,
    asked: HeaderMap,
    Query(q): Query<OutsideQuery>,
) -> Response {
    let Some(kind) = media_type(&q.path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let found =
        crate::proc::run_blocking("finding a media file outside the workspaces", move || {
            outside_file(&q.path)
        })
        .await;
    media_answer(kind, found.ok().flatten(), &method, &asked).await
}

/// The uid a scratchpad folder is named for. Claude Code names its folder for
/// the user's uid, and `HOME` is the user's.
fn scratchpad_uid() -> std::io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    let home = std::env::var_os("HOME").unwrap_or_else(|| "/".into());
    Ok(std::fs::metadata(&home)?.uid())
}

/// Where the scratchpad file `q` names is, or `None` for anything else.
///
/// The file is resolved first, links and all, and only then checked against
/// [`in_scratchpad`]. **`scratchpad/<file>` is taken too**: an agent names its
/// own scratchpad that way in prose, so it is resolved against this session's
/// folder rather than the workspace, and then held to the same check.
async fn scratchpad_at(app: &AppState, q: ScratchpadQuery) -> Option<std::path::PathBuf> {
    let cwd = {
        let inner = app.inner.read().await;
        inner.sessions.get(&q.session).map(|s| s.cwd.clone())
    }?;
    let session = q.session;
    crate::proc::run_blocking("finding a scratchpad file", move || {
        let named = match q.path.strip_prefix("scratchpad/") {
            // The same folder `drop_file` writes to.
            Some(rest) => drop_path(
                Path::new("/tmp"),
                scratchpad_uid().ok()?,
                &cwd,
                session,
                "x",
                0,
            )
            .with_file_name(rest),
            None => q.path.into(),
        };
        let at = std::fs::canonicalize(&named).ok()?;
        /* Both bases resolved the way the file was. On macOS `/tmp` is a link to
        `/private/tmp`, so a resolved file never started with the plain `/tmp`
        and its own image answered 404, caught by `check` on macos-14. */
        let bases: Vec<std::path::PathBuf> = [std::env::temp_dir(), "/tmp".into()]
            .iter()
            .filter_map(|b| std::fs::canonicalize(b).ok())
            .collect();
        if !in_scratchpad(&at, &bases, &cwd, session) {
            return None;
        }
        let md = std::fs::metadata(&at).ok()?;
        (md.is_file() && md.len() <= largest(&at)).then_some(at)
    })
    .await
    .ok()
    .flatten()
}

/// Whether `at`, already resolved, is inside this session's scratchpad:
/// `<tmp>/claude-<digits>/<slug of cwd>/<session>/scratchpad/…`.
///
/// Pure, so the shape is tested rather than trusted. `bases` are the resolved temp
/// folder and the resolved `/tmp`: Claude Code puts it there even on a machine
/// whose `TMPDIR` points elsewhere.
pub fn in_scratchpad(
    at: &Path,
    bases: &[std::path::PathBuf],
    cwd: &Path,
    session: uuid::Uuid,
) -> bool {
    let slug = crate::config::transcript_slug(cwd);
    bases.iter().any(|base| {
        let Ok(rest) = at.strip_prefix(base) else {
            return false;
        };
        let mut parts = rest.components().map(|c| c.as_os_str().to_string_lossy());
        let user = parts.next();
        let ok_user = user
            .as_deref()
            .and_then(|u| u.strip_prefix("claude-"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        ok_user
            && parts.next().as_deref() == Some(slug.as_str())
            && parts.next().as_deref() == Some(session.to_string().as_str())
            && parts.next().as_deref() == Some("scratchpad")
            && parts.next().is_some()
    })
}

/// Whether a preview may read `rel`, before it is resolved on disk.
///
/// **Not the whole workspace**, because the frame runs the page's scripts and a
/// script can send what it reads anywhere — a CSP cannot stop a frame navigating
/// itself to `https://…?secret`. So a dot anywhere in the path is refused (`.env`,
/// `.git`, `..`), and so is anything git ignores, which is where a repo keeps what
/// must not be committed. Unless the page is ignored itself: that is build output,
/// `dist/index.html`, and its own directory is served, or it could not load its
/// own bundle.
///
/// **The page's own folder may start with a dot.** A plan an agent writes to
/// `.plan/` was refused as its own first request, and the pane stayed blank. You
/// opened that file, so the folder holding it is no secret; a dot below it, and
/// every dot anywhere else, is still refused, and `.git` never gets that far
/// because the open refuses it.
fn servable(rel: &str, grant: &PreviewGrant, ignored: impl Fn(&str) -> bool) -> bool {
    let dir = Path::new(&grant.page).parent().unwrap_or(Path::new(""));
    let own = Path::new(rel)
        .strip_prefix(dir)
        .ok()
        .filter(|_| !dir.as_os_str().is_empty())
        .and_then(|rest| rest.to_str());
    let checked = own.unwrap_or(rel);
    if rel.is_empty()
        || rel
            .split('/')
            .any(|c| c.is_empty() || c == ".." || c == ".")
        || checked
            .split('/')
            .any(|c| c.is_empty() || c.starts_with('.'))
    {
        return false;
    }
    if !ignored(rel) {
        return true;
    }
    grant.page_ignored && Path::new(rel).starts_with(dir)
}

/// The type a browser needs to use the file. `nosniff` means a wrong or missing
/// one is refused rather than guessed, so the common web types are all here.
fn content_type(rel: &str) -> &'static str {
    let ext = Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "ogv" => "video/ogg",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// A file dropped on a session's terminal: the bytes, and the name it had.
#[derive(Deserialize)]
pub struct DropQuery {
    pub session: uuid::Uuid,
    pub name: String,
}

/// The largest file a drop carries. A screenshot or a log, not a disk image.
pub const DROP_MAX: usize = 50 * 1024 * 1024;

/// Save a dropped file into the session's scratchpad and say where.
///
/// **Only when the webview gave no path.** A drop from a Linux file manager
/// carries the file's own path and the page types that; a Mac webview hands the
/// page the file's bytes and no path at all. Those bytes land in the scratchpad
/// because it is the one folder outside the workspace the agent may read without
/// asking, and the page types that path instead.
pub async fn drop_file(
    State(app): State<Arc<AppState>>,
    Query(q): Query<DropQuery>,
    body: axum::body::Bytes,
) -> ApiResult<serde_json::Value> {
    let cwd = {
        let inner = app.inner.read().await;
        inner.sessions.get(&q.session).map(|s| s.cwd.clone())
    };
    let Some(cwd) = cwd else {
        return Err(anyhow::anyhow!("no session {}", q.session).into());
    };
    let session = q.session;
    let path = crate::proc::run_blocking("saving a dropped file", move || {
        let uid = scratchpad_uid()?;
        let mut at = drop_path(Path::new("/tmp"), uid, &cwd, session, &q.name, 0);
        std::fs::create_dir_all(at.parent().unwrap_or(Path::new("/tmp")))?;
        // A second drop of `screenshot.png` must not overwrite the first, which
        // the agent may still be reading.
        let mut n = 0;
        while at.exists() && n < 1000 {
            n += 1;
            at = drop_path(Path::new("/tmp"), uid, &cwd, session, &q.name, n);
        }
        std::fs::write(&at, &body)?;
        anyhow::Ok(at)
    })
    .await??;
    Ok(Json(serde_json::json!({ "path": path })))
}

/// Where a dropped file goes: this session's scratchpad, under the name it had,
/// stripped of any folder, with `-n` before the extension for the `n`th copy.
fn drop_path(
    base: &Path,
    uid: u32,
    cwd: &Path,
    session: uuid::Uuid,
    name: &str,
    n: u32,
) -> std::path::PathBuf {
    let leaf = Path::new(name)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let clean: String = leaf
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .collect();
    let clean = clean.trim_start_matches('.');
    let clean = if clean.is_empty() { "dropped" } else { clean };
    let file = if n == 0 {
        clean.to_string()
    } else {
        match clean.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => format!("{stem}-{n}.{ext}"),
            _ => format!("{clean}-{n}"),
        }
    };
    base.join(format!("claude-{uid}"))
        .join(crate::config::transcript_slug(cwd))
        .join(session.to_string())
        .join("scratchpad")
        .join(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dropped file lands where the scratchpad reader looks, under a name with
    /// no folder in it, and a second copy does not take the first one's place.
    #[test]
    fn a_dropped_file_lands_in_the_scratchpad_by_its_own_name() {
        let id = uuid::Uuid::parse_str("f8452082-4dc5-4a96-836f-02f7ee3a2250").unwrap();
        let cwd = Path::new("/home/me/dev/repo");
        let base = Path::new("/tmp");
        let at = drop_path(base, 501, cwd, id, "Screen Shot.png", 0);
        assert!(
            in_scratchpad(&at, &[base.to_path_buf()], cwd, id),
            "{}",
            at.display()
        );
        assert!(at.ends_with("scratchpad/Screen Shot.png"));
        assert!(drop_path(base, 501, cwd, id, "Screen Shot.png", 2)
            .ends_with("scratchpad/Screen Shot-2.png"));
        assert!(drop_path(base, 501, cwd, id, "../../etc/passwd", 0).ends_with("scratchpad/passwd"));
        assert!(drop_path(base, 501, cwd, id, ".env", 0).ends_with("scratchpad/env"));
        assert!(drop_path(base, 501, cwd, id, "", 0).ends_with("scratchpad/dropped"));
    }

    /// The one folder a scratchpad link may read: this session's, under the temp
    /// folder, below `scratchpad/`. Each refusal is a path an agent could print.
    #[test]
    fn only_the_sessions_own_scratchpad_is_readable() {
        let id = uuid::Uuid::parse_str("f8452082-4dc5-4a96-836f-02f7ee3a2250").unwrap();
        let other = uuid::Uuid::parse_str("2b0cf0c7-dc0a-4dac-832d-ee69ac9b0478").unwrap();
        let cwd = Path::new("/home/k/dev/monorepo/.claude/worktrees/story-53860");
        let tmp = [
            std::path::PathBuf::from("/var/tmp-elsewhere"),
            std::path::PathBuf::from("/tmp"),
        ];
        let tmp = tmp.as_slice();
        let slug = "-home-k-dev-monorepo--claude-worktrees-story-53860";
        let at = |s: &str| std::path::PathBuf::from(s);
        let mine = format!("/tmp/claude-1000/{slug}/{id}/scratchpad/kanban.png");
        assert!(
            in_scratchpad(&at(&mine), tmp, cwd, id),
            "its own file, under /tmp"
        );
        let via_tmpdir = format!("/var/tmp-elsewhere/claude-1000/{slug}/{id}/scratchpad/a.png");
        assert!(
            in_scratchpad(&at(&via_tmpdir), tmp, cwd, id),
            "under TMPDIR too"
        );
        assert!(
            !in_scratchpad(&at(&mine), tmp, cwd, other),
            "another session's scratchpad"
        );
        let wrong_slug = format!("/tmp/claude-1000/-home-k-other/{id}/scratchpad/a.png");
        assert!(
            !in_scratchpad(&at(&wrong_slug), tmp, cwd, id),
            "another project"
        );
        let not_scratch = format!("/tmp/claude-1000/{slug}/{id}/tasks/out.png");
        assert!(
            !in_scratchpad(&at(&not_scratch), tmp, cwd, id),
            "beside the scratchpad"
        );
        let bare = format!("/tmp/claude-1000/{slug}/{id}/scratchpad");
        assert!(
            !in_scratchpad(&at(&bare), tmp, cwd, id),
            "the folder itself is no file"
        );
        let user = format!("/tmp/claude-x/{slug}/{id}/scratchpad/a.png");
        assert!(!in_scratchpad(&at(&user), tmp, cwd, id), "not a uid");
        assert!(!in_scratchpad(&at("/etc/passwd"), tmp, cwd, id));
        // macOS: `/tmp` resolves to `/private/tmp`, and the route resolves both
        // the file and its bases, so the two still agree.
        let mac = [std::path::PathBuf::from("/private/tmp")];
        let resolved = format!("/private/tmp/claude-501/{slug}/{id}/scratchpad/kanban.png");
        assert!(
            in_scratchpad(&at(&resolved), &mac, cwd, id),
            "a resolved /tmp"
        );
    }

    fn grant(page: &str, page_ignored: bool) -> PreviewGrant {
        PreviewGrant {
            workspace: "wt".into(),
            page: page.into(),
            page_ignored,
            outside: None,
            picture: false,
            linked: None,
        }
    }

    /// A picture's page carries the script once, before `</body>`; a page without a
    /// body gets it at the end; nothing else of the page changes.
    #[test]
    fn a_picture_gets_the_cards_script_and_nothing_else_changes() {
        let page = b"<html><body><p>kept</p></body></html>".to_vec();
        let out = String::from_utf8(with_picture(page)).unwrap();
        assert!(
            out.starts_with("<html><body><p>kept</p><script data-orch-picture>"),
            "{}",
            &out[..60]
        );
        assert!(out.ends_with("</script></body></html>"));
        assert_eq!(out.matches("<script").count(), 1);
        let bare = String::from_utf8(with_picture(b"<p>no body</p>".to_vec())).unwrap();
        assert!(bare.starts_with("<p>no body</p><script data-orch-picture>"));
    }

    /// The ranges a media element sends, and what a wrong one falls back to.
    #[test]
    fn a_range_is_read_as_the_bytes_it_names() {
        for (header, want) in [
            (None, Asked::Whole),
            (Some("bytes=0-1"), Asked::Part(0, 2)),
            (Some("bytes=0-"), Asked::Part(0, 10)),
            (Some("bytes=4-"), Asked::Part(4, 10)),
            (Some("bytes=4-99"), Asked::Part(4, 10)),
            (Some("bytes=-3"), Asked::Part(7, 10)),
            (Some("bytes=-99"), Asked::Part(0, 10)),
            (Some("bytes=10-"), Asked::Nothing),
            (Some("bytes=-0"), Asked::Nothing),
            // Two ranges, a backwards one and nonsense are all answered whole.
            (Some("bytes=0-1,4-5"), Asked::Whole),
            (Some("bytes=5-2"), Asked::Whole),
            (Some("lines=1-2"), Asked::Whole),
        ] {
            assert_eq!(range_of(header, 10), want, "{header:?}");
        }
        assert_eq!(range_of(Some("bytes=0-"), 0), Asked::Nothing);
    }

    /// A part is a 206 naming itself, a range past the end a 416, and a HEAD has no
    /// body.
    #[tokio::test]
    async fn a_media_file_is_answered_in_parts() {
        let root = std::env::temp_dir().join(format!("orchd-media-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("clip.ogg");
        std::fs::write(&file, b"0123456789").unwrap();
        let ask = |method: Method, range: Option<&'static str>| {
            let mut asked = HeaderMap::new();
            if let Some(r) = range {
                asked.insert(header::RANGE, HeaderValue::from_static(r));
            }
            let at = Some(file.clone());
            async move {
                let kind = media_type("clip.ogg").unwrap();
                let answer = media_answer(kind, at, &method, &asked).await;
                let (parts, body) = answer.into_parts();
                let said = parts
                    .headers
                    .get(header::CONTENT_RANGE)
                    .map(|v| v.to_str().unwrap().to_owned());
                let bytes = axum::body::to_bytes(body, 1024).await.unwrap();
                (parts.status.as_u16(), said, bytes.to_vec())
            }
        };
        assert_eq!(
            ask(Method::GET, None).await,
            (200, None, b"0123456789".to_vec())
        );
        assert_eq!(
            ask(Method::GET, Some("bytes=2-4")).await,
            (206, Some("bytes 2-4/10".into()), b"234".to_vec())
        );
        assert_eq!(
            ask(Method::GET, Some("bytes=10-")).await,
            (416, Some("bytes */10".into()), Vec::new())
        );
        assert_eq!(ask(Method::HEAD, None).await, (200, None, Vec::new()));
        assert_eq!(media_type("page.html"), None, "never a workspace's HTML");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// What each kind of file is served as, and how large it may be: a video plays
    /// under the audio limit, not the picture one.
    #[test]
    fn a_video_is_media_under_the_limit_for_what_is_played() {
        for (name, kind) in [
            ("a.mp4", "video/mp4"),
            ("a.MP4", "video/mp4"),
            ("a.m4v", "video/mp4"),
            ("a.mov", "video/quicktime"),
            ("a.webm", "video/webm"),
            ("a.mkv", "video/x-matroska"),
            ("a.avi", "video/x-msvideo"),
            ("a.ogv", "video/ogg"),
        ] {
            assert_eq!(media_type(name), Some(kind), "{name}");
            assert_eq!(largest(Path::new(name)), PLAYED_MAX, "{name}");
        }
        assert_eq!(largest(Path::new("a.png")), MAX_BYTES);
        assert_eq!(media_type("a.zip"), None);
    }

    /// A file no workspace holds opens when it is a regular file, by an absolute
    /// path or a `~/` one, and never when it is a folder, relative, or missing.
    #[test]
    fn an_outside_file_is_a_real_file_named_absolutely() {
        let root = std::env::temp_dir().join(format!("orchd-outside-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("plan.html");
        std::fs::write(&file, "<p>plan</p>").unwrap();
        let real = std::fs::canonicalize(&file).unwrap();
        assert_eq!(super::outside_file(file.to_str().unwrap()), Some(real));
        assert_eq!(
            super::outside_file(root.to_str().unwrap()),
            None,
            "a folder is not a file"
        );
        assert_eq!(
            super::outside_file("plan.html"),
            None,
            "relative to nothing"
        );
        assert_eq!(
            super::outside_file(root.join("gone.md").to_str().unwrap()),
            None
        );
        // `~/` is expanded by the daemon, because the page has no HOME.
        let home = std::fs::canonicalize(std::env::var_os("HOME").unwrap()).unwrap();
        let mut entries = std::fs::read_dir(&home).unwrap().flatten();
        if let Some(f) = entries.find(|e| e.path().is_file()) {
            let name = f.file_name().into_string().unwrap();
            assert!(super::outside_file(&format!("~/{name}")).is_some());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// `.plan` may be a link to a folder every worktree shares. The picture's own folder
    /// is served through it, and nothing above that or linked out of it.
    #[test]
    fn a_picture_behind_a_link_serves_its_own_folder() {
        let base = std::env::temp_dir().join(format!("orchd-linked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (root, plans) = (base.join("wt"), base.join("plans"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(plans.join("review/7")).unwrap();
        std::fs::create_dir_all(plans.join(".git")).unwrap();
        for f in [
            "review/7/flow.html",
            "review/7/a.css",
            "review/other.md",
            ".git/x.html",
        ] {
            std::fs::write(plans.join(f), "x").unwrap();
        }
        std::os::unix::fs::symlink(&plans, root.join(".plan")).unwrap();
        std::os::unix::fs::symlink("../other.md", plans.join("review/7/out.md")).unwrap();
        let page = ".plan/review/7/flow.html";
        let folder = super::linked_folder(&root, page).unwrap();
        let read = |rel: &str| super::in_linked(&folder, page, rel).is_some();
        assert!(read(page) && read(".plan/review/7/a.css"));
        assert!(!read(".plan/review/other.md"), "above the page");
        assert!(!read(".plan/review/7/../other.md"), "climbing out");
        assert!(!read(".plan/review/7/out.md"), "linked out");
        assert!(super::linked_folder(&root, ".plan/.git/x.html").is_none());
        assert!(super::linked_folder(&root, "../plans/review/7/flow.html").is_none());
        assert!(
            super::linked_folder(&root, ".plan/review").is_none(),
            "a folder"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_dot_anywhere_is_refused() {
        let g = grant("site/index.html", false);
        let none = |_: &str| false;
        assert!(servable("site/app.css", &g, none));
        assert!(
            servable("assets/logo.png", &g, none),
            "the rest of the workspace"
        );
        for bad in [
            ".env",
            "site/.env",
            ".git/config",
            "../x",
            "site/../.env",
            "a//b",
            "",
        ] {
            assert!(!servable(bad, &g, none), "{bad}");
        }
    }

    /// A page in a dot folder is served with what sits beside it, and nothing
    /// with a dot of its own, there or anywhere else.
    #[test]
    fn a_page_in_a_dot_folder_is_served() {
        let g = grant(".plan/plan.html", true);
        let ignored = |p: &str| p.starts_with(".plan/");
        assert!(servable(".plan/plan.html", &g, ignored), "the page itself");
        assert!(servable(".plan/plan.css", &g, ignored), "beside it");
        for bad in [
            ".plan/.env",
            ".plan/../.env",
            ".other/x.html",
            ".env",
            ".plan/a/.git/config",
        ] {
            assert!(!servable(bad, &g, ignored), "{bad}");
        }
    }

    #[test]
    fn an_ignored_file_is_refused_unless_the_page_is_build_output() {
        let ignored = |p: &str| p.starts_with("dist/") || p == "secrets.json";
        let tracked = grant("site/index.html", false);
        assert!(!servable("secrets.json", &tracked, ignored));
        assert!(!servable("dist/app.js", &tracked, ignored));

        let built = grant("dist/index.html", true);
        assert!(servable("dist/app.js", &built, ignored), "its own bundle");
        assert!(servable("dist/chunks/a.js", &built, ignored));
        assert!(
            !servable("secrets.json", &built, ignored),
            "not every ignored file"
        );
    }
}
