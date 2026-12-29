//! The Review tab's routes: the page's read and its one verb, and the agent's
//! (`orch review`). The board itself is [`crate::review_tab`].

use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

use crate::api::{ask_token_ok, refuse, ApiError, ApiResult};
use crate::chapters::{self, Changed, Place};
use crate::diff::FileDiff;
use crate::review_tab::{Board, Say, Write};
use crate::state::AppState;

const NONE_HERE: &str = "this session has no Review tab";

fn said_no(e: String) -> ApiError {
    ApiError(anyhow::anyhow!(e))
}

/// The board as the page draws it.
pub async fn read(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    let inner = app.inner.read().await;
    if !inner.sessions.contains_key(&id) {
        return Err(crate::state::no_such_session(id).into());
    }
    Ok(Json(json!({ "board": inner.review_tabs.get(&id) })))
}

/// The session's worktree and the commits its chapters are about.
async fn board_at(app: &AppState, id: Uuid) -> Result<(std::path::PathBuf, Board), ApiError> {
    let (workspace, board) = {
        let inner = app.inner.read().await;
        let s = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        let board = inner
            .review_tabs
            .get(&id)
            .cloned()
            .ok_or_else(|| said_no(NONE_HERE.into()))?;
        (s.workspace.clone(), board)
    };
    let at = app
        .workspace_path(&workspace)
        .await
        .ok_or_else(|| anyhow::anyhow!("unknown workspace {workspace}"))?;
    Ok((at, board))
}

#[derive(Deserialize)]
pub struct CodeQuery {
    /// The chapter, counted from 0; the number after the last one is what no
    /// chapter names.
    pub chapter: usize,
    /// The lines around this finding instead, by its number.
    #[serde(default)]
    pub finding: Option<u32>,
}

/// How many lines on each side of a finding its code shows.
const AROUND: u32 = 6;

/// A finding's `path:line` as the lines around it. `None` when it names no line.
fn around(at: &str) -> Option<Place> {
    let (path, line) = at.rsplit_once(':')?;
    let digits = line.split(|c: char| !c.is_ascii_digit()).next()?;
    let line: u32 = digits.parse().ok()?;
    Some(Place {
        path: path.into(),
        from: line.saturating_sub(AROUND).max(1),
        to: line.saturating_add(AROUND),
        old: false,
    })
}

/// The image of a chapter's shot. The board has its path, so the page names a chapter and
/// never a file. It may stand behind a link, as a `.plan` that worktrees share.
pub async fn shot(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(q): Query<CodeQuery>,
    method: axum::http::Method,
    asked: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::{http::StatusCode, response::IntoResponse};
    let Ok((at, board)) = board_at(&app, id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let shot = board.chapters.get(q.chapter).and_then(|c| c.shot.as_ref());
    let Some((show, kind)) =
        shot.and_then(|s| Some((s.show.clone(), crate::preview::media_type(&s.show)?)))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let found = crate::proc::run_blocking("finding a chapter's shot", move || {
        // Again, for a file that changed since the board was written.
        let rel = crate::review_tab::image_in(&at, &show).ok()?;
        let real = std::fs::canonicalize(at.join(rel)).ok()?;
        let in_git = real.components().any(|c| c.as_os_str() == ".git");
        (!in_git).then_some(real)
    })
    .await;
    crate::preview::media_answer(kind, found.ok().flatten(), &method, &asked).await
}

/// One chapter's code, or a finding's, cut from the PR's own diff.
pub async fn code(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(q): Query<CodeQuery>,
) -> ApiResult<Vec<FileDiff>> {
    let (at, board) = board_at(&app, id).await?;
    let files = crate::proc::run_blocking("a chapter's code", move || {
        let (base, head) = (&board.base, &board.head);
        if let Some(n) = q.finding {
            let found = board.findings.iter().flatten().find(|f| f.n == n);
            let Some(place) = found.and_then(|f| around(&f.at)) else {
                return Ok(Vec::new());
            };
            let places = [place];
            let files = chapters::read(&at, base, head, Some(&places))?;
            return Ok(chapters::named(&files, &places));
        }
        if let Some(c) = board.chapters.get(q.chapter) {
            if c.places.is_empty() {
                return Ok(Vec::new());
            }
            let files = chapters::read(&at, base, head, Some(&c.places))?;
            return Ok(chapters::named(&files, &c.places));
        }
        if !board.complete {
            return Ok(Vec::new());
        }
        let files = chapters::read(&at, base, head, None)?;
        let mut rest = chapters::left_over(&files, &board.places());
        for f in &mut rest {
            // A lockfile's thousands of lines are not what anybody came to read.
            let rows: usize = f.hunks.iter().map(|h| h.rows.len()).sum();
            if f.generated || rows > crate::diff::EAGER_LINE_CAP {
                f.hunks.clear();
                f.truncated = true;
            }
        }
        Ok::<_, anyhow::Error>(rest)
    })
    .await??;
    Ok(Json(files))
}

/// Everything you do on the tab: an answer, a message, a finding taken out or back,
/// the verdict, and Post.
pub async fn say(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<Say>,
) -> ApiResult<serde_json::Value> {
    let told = {
        let mut inner = app.inner.write().await;
        if inner
            .queues
            .get(&id)
            .is_some_and(|q| q.items.len() >= crate::queue::MAX_ITEMS)
        {
            refuse!("the agent has too much waiting for it; let it catch up first");
        }
        let told = inner
            .with_review(id, |b| b.hear(body))
            .ok_or_else(|| said_no(NONE_HERE.into()))?
            .map_err(said_no)?;
        if let Some((source, about, words)) = &told {
            inner
                .with_queue(id, "the Review tab", |q| {
                    let r = q.add(source, about, words, true, crate::state::now_ms());
                    let changed = r.is_ok();
                    (r, changed)
                })
                .map_err(said_no)?;
        }
        told.is_some()
    };
    if told {
        app.queue_sent.notify_waiters();
        app.tell_unread_soon(id);
        crate::lifecycle::wake_for_a_message(&app, id).await;
    }
    app.notify().await;
    Ok(Json(json!({ "sent": told })))
}

/// You are finished with this PR: the page's `orch done`, which closes the session too.
pub async fn done(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<serde_json::Value> {
    crate::api::end_pass(&app, id).await?;
    crate::api::kill_session(State(app), Path(id)).await
}

/// How long a posted review stays open: the agent hears that it went, and the page sees
/// it posted before the session is gone.
const LINGER: std::time::Duration = std::time::Duration::from_secs(2);

/// A posted review has nothing left to do, so its session closes by itself.
fn close_soon(app: &Arc<AppState>, id: Uuid) {
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(LINGER).await;
        if let Err(e) = done(State(app), Path(id)).await {
            tracing::warn!(session = %id, "could not close a posted review: {:#}", e.0);
        }
    });
}

/// Read the PR's diff and check what the agent says about it. Off the runtime: a
/// `git diff` per file.
async fn diff_of(
    at: std::path::PathBuf,
    upstream: String,
    base: Option<String>,
    pinned: Option<(String, String)>,
) -> Result<(Vec<Changed>, (String, String)), ApiError> {
    Ok(crate::proc::run_blocking("reading a PR's diff", move || {
        let commits = match pinned {
            Some(commits) => commits,
            None => (
                crate::diff::resolve_base(
                    &at,
                    crate::diff::Base::PrBase,
                    &upstream,
                    base.as_deref(),
                )?,
                crate::git::head_sha(&at)?,
            ),
        };
        let files = chapters::read(&at, &commits.0, &commits.1, None)?;
        Ok::<_, anyhow::Error>((files, commits))
    })
    .await??)
}

/// `orch review`: whatever the agent puts on the tab.
pub async fn agent_write(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Write>,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    {
        // Typed by hand, in a session nobody started as a walkthrough.
        let mut inner = app.inner.write().await;
        let s = inner
            .sessions
            .get(&id)
            .ok_or_else(|| crate::state::no_such_session(id))?;
        let pr = s.pass.as_ref().map(|p| p.pr).or(s.pr);
        if !inner.review_tabs.contains_key(&id) {
            let Some(pr) = pr else {
                refuse!("this session is about no PR; link it with `orch pr --add <n>` first");
            };
            inner.set_review(id, Some(Board::new(pr)));
        }
    }
    let (at, board) = board_at(&app, id).await?;
    let mut note = String::new();
    let written: Result<(), String> = match body {
        Write::Chapters {
            chapters: mut list,
            rest,
            again,
            more,
            base,
        } => {
            crate::review_tab::check_chapters(&list, &rest, again).map_err(said_no)?;
            let cwd = at.clone();
            list = crate::proc::run_blocking("checking a chapter's page", move || {
                for (i, c) in list.iter_mut().enumerate() {
                    if let Some(show) = &mut c.show {
                        *show = crate::refine::page_in(&cwd, show)
                            .map_err(|e| format!("chapter {i}: {e}"))?;
                    }
                    if let Some(shot) = &mut c.shot {
                        shot.show = crate::review_tab::image_in(&cwd, &shot.show)
                            .map_err(|e| format!("chapter {i}'s shot: {e}"))?;
                    }
                }
                Ok::<_, String>(list)
            })
            .await?
            .map_err(said_no)?;
            let upstream = app.cfg.upstream_ref.clone();
            let (files, commits) = diff_of(at, upstream, base, None).await?;
            let places: Vec<Place> = list.iter().flat_map(|c| c.places.clone()).collect();
            if let Some(p) = chapters::missing(&files, &places) {
                refuse!(
                    "{} holds no change of this PR; read its lines off `gh pr diff` again",
                    p.name()
                );
            }
            for (i, c) in list.iter().enumerate() {
                let shown = chapters::named(&files, &c.places);
                let rows: usize = shown
                    .iter()
                    .flat_map(|f| &f.hunks)
                    .map(|h| h.rows.len())
                    .sum();
                if rows > crate::review_tab::MAX_ROWS {
                    refuse!(
                        "chapter {i} shows {rows} lines; name only the ones its `check` is judged by, at most {}",
                        crate::review_tab::MAX_ROWS
                    );
                }
            }
            let left = (!more).then(|| chapters::left_over(&files, &places));
            if let Some(left) = left.as_ref().filter(|l| !l.is_empty()) {
                let names: Vec<&str> = left.iter().take(20).map(|f| f.path.as_str()).collect();
                note = format!(
                    "{} file(s) have changes in no chapter, folded on the last page: {}",
                    left.len(),
                    names.join(", ")
                );
            }
            let count = left.map(|l| l.len());
            write(&app, id, |b| {
                b.set_chapters(list, rest, count, commits);
                b.again = again;
                Ok(())
            })
            .await
        }
        Write::Ask { question } => write(&app, id, |b| b.ask(question)).await,
        Write::Findings { findings } => write(&app, id, |b| b.set_findings(findings)).await,
        Write::Say { text, show, chart } => {
            let show = match show {
                Some(page) => Some(
                    crate::proc::run_blocking("checking an answer's page", move || {
                        crate::refine::page_in(&at, &page)
                    })
                    .await?
                    .map_err(said_no)?,
                ),
                None => None,
            };
            write(&app, id, |b| b.say(text, show, chart)).await
        }
        Write::Draft { draft } => {
            let pinned = Some((board.base, board.head));
            let (files, _) = diff_of(at, String::new(), None, pinned).await?;
            // GitHub refuses the whole review for one of these, after you pressed Post.
            let lost = draft
                .comments
                .iter()
                .find(|c| !chapters::takes_comment(&files, &c.path, c.line, c.old));
            if let Some(c) = lost {
                refuse!(
                    "{}:{} is in no hunk of this PR, so GitHub takes no comment there; put it in the body",
                    c.path,
                    c.line
                );
            }
            write(&app, id, |b| b.set_draft(draft)).await
        }
        Write::Posted { url } => {
            let posted = write(&app, id, |b| b.set_posted(url)).await;
            if posted.is_ok() {
                close_soon(&app, id);
            }
            posted
        }
    };
    written.map_err(said_no)?;
    app.notify().await;
    Ok(Json(json!({ "ok": true, "note": note })))
}

async fn write(
    app: &AppState,
    id: Uuid,
    f: impl FnOnce(&mut Board) -> Result<(), String>,
) -> Result<(), String> {
    let mut inner = app.inner.write().await;
    inner
        .with_review(id, f)
        .unwrap_or_else(|| Err(NONE_HERE.into()))
}

/// `orch review payload`: the approved review as GitHub takes it, so what goes out is
/// what you read and not what the agent typed again.
pub async fn agent_payload(
    State(app): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
) -> ApiResult<serde_json::Value> {
    ask_token_ok(&app, id, &headers).await?;
    let (_, board) = board_at(&app, id).await?;
    Ok(Json(board.payload().map_err(said_no)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git;

    #[test]
    fn a_finding_names_the_lines_around_it() {
        let lines = |at: &str| around(at).map(|p| (p.path, p.from, p.to));
        assert_eq!(lines("src/a.rs:130"), Some(("src/a.rs".into(), 124, 136)));
        assert_eq!(lines("a.rs:2-9"), Some(("a.rs".into(), 1, 8)));
        assert_eq!(lines("src/a.rs"), None);
        assert_eq!(lines("the config: all of it"), None);
    }

    /// A PR of two changes, driven over the routes: a chapter with wrong lines is
    /// refused, the code comes from the diff, what is left over is found, and Post is
    /// what hands the review out.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_walkthrough_from_the_first_chapter_to_post() {
        let (app, dir) = crate::testutil::app("review-tab");
        let run = |args: &[&str]| git(&dir, args).unwrap();
        run(&["init", "-q", "-b", "trunk"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@example.com"]);
        let lines = |edit: &str| (1..=40).map(|n| format!("{edit}{n}\n")).collect::<String>();
        std::fs::write(dir.join("a.rs"), lines("a")).unwrap();
        run(&["add", "a.rs"]);
        run(&["commit", "-qm", "base"]);
        run(&["checkout", "-qb", "pr"]);
        std::fs::write(dir.join("a.rs"), lines("a").replace("a5\n", "five\n")).unwrap();
        std::fs::write(dir.join("b.rs"), "new\n").unwrap();
        run(&["add", "a.rs", "b.rs"]);
        run(&["commit", "-qm", "change"]);

        let id = Uuid::new_v4();
        let mut s = crate::model::Session::new(id, crate::model::MAIN.into(), dir.clone(), None);
        s.pr = Some(7);
        let mut agent = axum::http::HeaderMap::new();
        agent.insert("x-orch-ask", s.ask_token.parse().unwrap());
        app.inner.write().await.sessions.insert(id, s);

        let put = |body: serde_json::Value| {
            let (app, agent) = (app.clone(), agent.clone());
            async move {
                agent_write(
                    State(app),
                    Path(id),
                    agent,
                    Json(serde_json::from_value(body).unwrap()),
                )
                .await
                .map(|r| r.0["note"].as_str().unwrap_or_default().to_string())
                .map_err(|e| format!("{:#}", e.0))
            }
        };
        let speak = |body: serde_json::Value| {
            let app = app.clone();
            async move {
                say(
                    State(app),
                    Path(id),
                    Json(serde_json::from_value(body).unwrap()),
                )
                .await
                .map_err(|e| format!("{:#}", e.0))
            }
        };
        let chapters = |from: u32| {
            json!({ "do": "chapters", "base": "trunk", "chapters": [
                { "title": "why", "text": "because" },
                { "title": "core", "text": "five", "check": "five?", "places": [{ "path": "a.rs", "from": from }] },
            ]})
        };
        let refused = put(chapters(20)).await.unwrap_err();
        assert!(refused.contains("a.rs:20"), "{refused}");
        let note = put(chapters(5)).await.unwrap();
        assert!(note.contains("b.rs"), "{note}");

        let shown = |chapter: usize| {
            let app = app.clone();
            async move {
                let q = Query(CodeQuery {
                    chapter,
                    finding: None,
                });
                let files = code(State(app), Path(id), q).await;
                files.map_err(|e| format!("{:#}", e.0)).unwrap().0
            }
        };
        assert!(shown(0).await.is_empty());
        assert_eq!(shown(1).await[0].path, "a.rs");
        let rest = shown(2).await;
        assert_eq!((rest.len(), rest[0].path.as_str()), (1, "b.rs"));

        put(json!({ "do": "findings", "findings": [{ "n": 1, "chapter": 1, "title": "x" }] }))
            .await
            .unwrap();
        let _ = speak(json!({ "do": "finish", "verdict": "COMMENT" }))
            .await
            .unwrap();
        let draft = |line: u32| {
            json!({ "do": "draft", "draft": { "comments": [
                { "path": "a.rs", "line": line, "body": "why five?" },
            ]}})
        };
        assert!(put(draft(30)).await.unwrap_err().contains("in no hunk"));
        put(draft(5)).await.unwrap();

        let payload = || agent_payload(State(app.clone()), Path(id), agent.clone());
        assert!(payload().await.is_err(), "handed out before Post");
        let rev = app.inner.read().await.review_tabs[&id]
            .draft
            .as_ref()
            .unwrap()
            .rev;
        let _ = speak(json!({ "do": "post", "rev": rev })).await.unwrap();
        let out = payload().await.map_err(|e| format!("{:#}", e.0)).unwrap();
        assert_eq!(out.0["comments"][0]["side"], "RIGHT");

        // The agent hears it all from `orch wait`, and a restart keeps the board.
        let sent = app.inner.read().await.queues[&id].items.clone();
        let sources: Vec<&str> = sent.iter().map(|i| i.source.as_str()).collect();
        assert_eq!(sources, ["review-finish", "review-post"]);
        let known = std::collections::HashSet::from([id]);
        let kept = crate::review_tab::load_all(&known);
        assert!(kept[&id].approved);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
