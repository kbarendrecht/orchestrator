//! A refinement: the agent's questions in rounds, each with a recommendation.
//!
//! The agent writes the board (`orch refine new | patch | finish`); the page draws it
//! and stages your answers in the session's queue ([`crate::queue`]); Send hands
//! them to the agent's `orch wait`, and each answer settles its question here as it
//! is delivered. So the board says what was asked and what was decided, and the
//! queue says what is on its way — two stores, because one is the agent's and the
//! other is yours (`docs/refine.md`).
//!
//! **One board per session.** A second `new` while questions are open is refused
//! rather than stacked: two refinements at once is a UI that hides which one the agent
//! is waiting on, the same reason the ask box holds one question.
//!
//! **A file per session**, for the reason the queue has one: a resume rebuilds the
//! session record and drops what it does not carry, and a resumed agent needs its
//! refinement back.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use crate::model::SessionId;

/// The queue source an answer travels under. It settles its question on delivery.
pub const ANSWER: &str = "refine";
/// The queue source of a note sent without an answer: a question back to the
/// agent, which leaves the question open for its reply.
pub const NOTE: &str = "refine-note";

/// Bounds on what an agent may write, so a runaway cannot make the board a page
/// nobody can read or a file the snapshot has to summarise every hook.
const MAX_QUESTIONS: usize = 60;
const MAX_OPTIONS: usize = 6;
const MAX_TEXT: usize = 4 * 1024;
const MAX_BARS: usize = 12;
const MAX_LINES: usize = 4;
const MAX_POINTS: usize = 400;
/// The most characters a bar or a line may be named with: it is drawn on one row.
const MAX_NAME: usize = 40;

/// One answer the human may pick.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RefineChoice")
)]
pub struct Choice {
    pub label: String,
    /// What picking it means or costs, one line under the label.
    #[serde(default)]
    pub detail: String,
    /// A page in the session's worktree that shows this answer, for a question
    /// about how something looks. The Refine tab draws it on the question's card
    /// while the answer is marked.
    #[serde(default)]
    pub show: Option<String>,
    /// What the code would be with this answer, in a fenced block.
    #[serde(default)]
    pub code: Option<String>,
}

/// Numbers for the page to draw: bars that compare, or lines over something that
/// runs. Numbers and never a drawing, because a bar placed by hand can be the wrong
/// length and still look right.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RefineChart")
)]
pub struct Chart {
    /// Where the numbers come from: the command, the file, the run. Required, so a
    /// chart cannot show a guess as a measurement.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub unit: String,
    /// What the lines run along. Unused by bars.
    #[serde(default)]
    pub x_unit: String,
    #[serde(default)]
    pub bars: Vec<Bar>,
    #[serde(default)]
    pub lines: Vec<Line>,
}

/// One bar. Named after an option, it lights up while that option is marked.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RefineBar")
)]
pub struct Bar {
    pub label: String,
    pub value: f64,
}

/// One line, as `[x, y]` points from left to right.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RefineLine")
)]
pub struct Line {
    pub label: String,
    pub points: Vec<(f64, f64)>,
}

/// One question on the board.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RefineQuestion")
)]
pub struct Question {
    /// The agent's own id, `q1`. The answer comes back under it.
    pub id: String,
    /// Which round asked it. Set by the daemon, never by the agent.
    #[serde(default)]
    pub round: u32,
    pub title: String,
    /// The context a reader needs to decide, in a sentence or two.
    #[serde(default)]
    pub body: String,
    /// Why the recommendation: `file:line`, a measurement, a precedent.
    #[serde(default)]
    pub evidence: String,
    pub options: Vec<Choice>,
    /// The page for an option that shows none of its own: how it looks now.
    #[serde(default)]
    pub show: Option<String>,
    /// A CSS selector in those pages, for the card to zoom in on. The whole screen
    /// without one, or on a page that has no such element.
    #[serde(default)]
    pub focus: Option<String>,
    /// The code for an option that names none of its own: how it is now.
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub chart: Option<Chart>,
    /// The option the agent recommends, by index. The page marks it, and Enter
    /// takes it, so a reader who agrees answers in one key.
    #[serde(default)]
    pub recommended: Option<usize>,
    /// Who raised it, when not the agent itself: a reviewer, say.
    #[serde(default)]
    pub from: Option<String>,
    /// What was decided, once delivered. Set by the daemon on delivery.
    #[serde(default)]
    pub answer: Option<String>,
    /// The agent's answers to notes sent on this question, oldest first.
    #[serde(default)]
    pub replies: Vec<String>,
}

/// How a refinement ended.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RefineFinished")
)]
pub struct Finished {
    /// Where the agent wrote the plan, for the closing card to name. Never opened:
    /// it is the agent's memory, not a page for you.
    #[serde(default)]
    pub plan: Option<String>,
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub at_ms: u64,
}

/// A session's refinement.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RefineBoard")
)]
pub struct Board {
    pub title: String,
    /// The latest round. Starts at 1.
    pub round: u32,
    pub questions: Vec<Question>,
    #[serde(default)]
    pub finished: Option<Finished>,
}

/// What the snapshot carries: enough for the tab's count and the rail's line, and
/// not the questions, which only the page that shows them asks for.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RefineSummary")
)]
pub struct Summary {
    pub title: String,
    pub round: u32,
    /// Questions with no answer yet.
    pub open: usize,
    /// How many replies the agent has written. The page rereads the board when this
    /// summary changes, and a reply changes nothing else in it.
    pub replies: usize,
    pub finished: bool,
    /// The topic of a refinement the page started whose round 1 the agent has not
    /// written yet. The rest describes the board before it: a finished one, or none
    /// (`round` 0).
    pub starting: Option<String>,
}

impl Summary {
    /// What the snapshot says: the board, a start in flight, both or neither.
    pub fn of(board: Option<&Board>, starting: Option<&String>) -> Option<Summary> {
        match (board, starting) {
            (Some(b), _) => Some(Summary {
                starting: starting.cloned(),
                ..b.summary()
            }),
            (None, Some(topic)) => Some(Summary {
                title: topic.clone(),
                round: 0,
                open: 0,
                replies: 0,
                finished: false,
                starting: Some(topic.clone()),
            }),
            (None, None) => None,
        }
    }
}

/// What the agent hands `orch refine new`.
#[derive(Debug, Deserialize)]
pub struct NewBody {
    pub title: String,
    pub questions: Vec<Question>,
    /// Throw away an open refinement rather than refuse.
    #[serde(default)]
    pub replace: bool,
}

/// What the agent hands `orch refine patch`: a new round, replies to notes, or both.
#[derive(Debug, Deserialize)]
pub struct PatchBody {
    #[serde(default)]
    pub questions: Vec<Question>,
    #[serde(default)]
    pub replies: Vec<Reply>,
}

#[derive(Debug, Deserialize)]
pub struct Reply {
    pub id: String,
    pub text: String,
}

fn short_text(what: &str, s: &str) -> Result<(), String> {
    if s.len() > MAX_TEXT {
        return Err(format!(
            "{what} is {} bytes; keep it under {MAX_TEXT}",
            s.len()
        ));
    }
    Ok(())
}

/// Check new questions against the board they join. Every rule is checked before
/// anything is written, so a refused round changes nothing.
fn check_questions(existing: &[Question], new: &[Question]) -> Result<(), String> {
    if new.is_empty() {
        return Err("no questions".into());
    }
    if existing.len() + new.len() > MAX_QUESTIONS {
        return Err(format!(
            "a refinement holds at most {MAX_QUESTIONS} questions; finish this one and start another"
        ));
    }
    let mut ids: HashSet<&str> = existing.iter().map(|q| q.id.as_str()).collect();
    for q in new {
        let id = q.id.as_str();
        if id.is_empty()
            || id.len() > 32
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(format!(
                "question id {id:?}: use a short word of letters, digits, - or _, like q1"
            ));
        }
        if !ids.insert(id) {
            return Err(format!("question id {id} is used twice"));
        }
        if q.title.trim().is_empty() {
            return Err(format!("question {id} has no title"));
        }
        for (what, text) in [
            ("title", &q.title),
            ("body", &q.body),
            ("evidence", &q.evidence),
        ] {
            short_text(&format!("question {id}'s {what}"), text)?;
        }
        if q.options.len() < 2 || q.options.len() > MAX_OPTIONS {
            return Err(format!(
                "question {id} has {} options; give 2 to {MAX_OPTIONS}",
                q.options.len()
            ));
        }
        let mut labels = HashSet::new();
        for c in &q.options {
            if c.label.trim().is_empty() {
                return Err(format!("question {id} has an option with no label"));
            }
            if !labels.insert(c.label.trim()) {
                return Err(format!("question {id} offers {:?} twice", c.label));
            }
            short_text(&format!("an option of {id}"), &c.label)?;
            short_text(&format!("an option of {id}"), &c.detail)?;
        }
        check_visual(q)?;
        if let Some(focus) = &q.focus {
            if q.show.is_none() && q.options.iter().all(|c| c.show.is_none()) {
                return Err(format!(
                    "question {id} has a focus and no page to find it on"
                ));
            }
            short_text(&format!("question {id}'s focus"), focus)?;
        }
        if q.recommended.is_some_and(|r| r >= q.options.len()) {
            return Err(format!(
                "question {id} recommends option {} of {}; it counts from 0",
                q.recommended.unwrap_or(0),
                q.options.len()
            ));
        }
        if q.answer.is_some() || !q.replies.is_empty() {
            return Err(format!(
                "question {id} arrives answered; answers and replies come from the human and from patch"
            ));
        }
    }
    Ok(())
}

/// One visual a question, and that one whole: a card with a picture, code and a
/// chart is three things to read before the question, and one that is empty on some
/// of the answers looks broken on them.
fn check_visual(q: &Question) -> Result<(), String> {
    let id = &q.id;
    let mut has = Vec::new();
    for (what, own, each) in [
        (
            "show",
            &q.show,
            q.options.iter().map(|c| &c.show).collect::<Vec<_>>(),
        ),
        ("code", &q.code, q.options.iter().map(|c| &c.code).collect()),
    ] {
        let given = each.iter().filter(|v| v.is_some()).count();
        if own.is_none() && given > 0 && given < each.len() {
            return Err(format!(
                "question {id} has a `{what}` on {given} of its {} options; give each one its \
                 own, or the question a `{what}` for the rest",
                each.len()
            ));
        }
        if own.is_some() || given > 0 {
            has.push(what);
        }
    }
    if q.chart.is_some() {
        has.push("chart");
    }
    if has.len() > 1 {
        return Err(format!(
            "question {id} has {}; give it the one that decides it",
            has.join(" and ")
        ));
    }
    for code in q.options.iter().map(|c| &c.code).chain([&q.code]).flatten() {
        short_text(&format!("question {id}'s code"), code)?;
        if code.matches("```").count() < 2 {
            return Err(format!(
                "question {id}'s code is not in a fenced block (```rust src/a.rs:120)"
            ));
        }
    }
    q.chart.as_ref().map_or(Ok(()), |c| {
        check_chart(c).map_err(|e| format!("question {id}'s chart {e}"))
    })
}

pub(crate) fn check_chart(c: &Chart) -> Result<(), String> {
    if c.source.trim().is_empty() {
        return Err("names no source; say what measured the numbers".into());
    }
    short_text("source", &c.source)?;
    if c.bars.is_empty() == c.lines.is_empty() {
        return Err("needs `bars` or `lines`, one of the two".into());
    }
    let names = c
        .bars
        .iter()
        .map(|b| &b.label)
        .chain(c.lines.iter().map(|l| &l.label))
        .chain([&c.unit, &c.x_unit]);
    for name in names {
        if name.chars().count() > MAX_NAME {
            return Err(format!("has a name over {MAX_NAME} characters: {name:?}"));
        }
    }
    if c.bars.len() == 1 || c.bars.len() > MAX_BARS {
        return Err(format!("has {} bars; give 2 to {MAX_BARS}", c.bars.len()));
    }
    if c.bars.iter().any(|b| b.value < 0.0) {
        return Err("has a bar below zero; use a line".into());
    }
    if c.lines.len() > MAX_LINES {
        return Err(format!("has {} lines; at most {MAX_LINES}", c.lines.len()));
    }
    for l in &c.lines {
        if l.points.len() < 2 || l.points.len() > MAX_POINTS {
            return Err(format!(
                "line {:?} has {} points; give 2 to {MAX_POINTS}",
                l.label,
                l.points.len()
            ));
        }
        if l.points
            .windows(2)
            .any(|w| matches!(w, [a, b] if a.0 >= b.0))
        {
            return Err(format!("line {:?} does not run left to right", l.label));
        }
    }
    Ok(())
}

/// Check a path an agent asked to show, against the directory its session runs in,
/// and answer it relative to that directory.
///
/// Refused: anything that is not an `.html` file that exists, and anything that
/// leaves the directory — the card is served from the worktree, and a path out of it
/// would be a way to put any file on the machine in front of the page.
pub(crate) fn page_in(cwd: &Path, asked: &str) -> Result<String, String> {
    file_in(cwd, asked, &["html", "htm"], "an .html file")
}

/// The same for a file with one of `kinds` as its extension, which `what` names.
pub(crate) fn file_in(
    cwd: &Path,
    asked: &str,
    kinds: &[&str],
    what: &str,
) -> Result<String, String> {
    let asked = asked.trim();
    if asked.is_empty() {
        return Err("no file named".into());
    }
    let p = Path::new(asked);
    let rel: PathBuf = if p.is_absolute() {
        p.strip_prefix(cwd)
            .map_err(|_| {
                format!(
                    "{asked} is outside this session's worktree ({})",
                    cwd.display()
                )
            })?
            .to_path_buf()
    } else {
        p.to_path_buf()
    };
    if rel
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!("{asked} leaves this session's worktree"));
    }
    if !rel
        .extension()
        .is_some_and(|e| kinds.iter().any(|k| e.eq_ignore_ascii_case(k)))
    {
        return Err(format!("{asked} is not {what}"));
    }
    if !cwd.join(&rel).is_file() {
        return Err(format!("{asked} does not exist in this session's worktree"));
    }
    Ok(rel.to_string_lossy().into_owned())
}

/// Check every page the questions show, and write each as the path the Refine tab
/// asks for: relative to the session's directory, on the terms of [`page_in`]. A stat per page, so off the worker.
pub fn check_pages(cwd: &Path, questions: &mut [Question]) -> Result<(), String> {
    for q in questions {
        let shows = q
            .options
            .iter_mut()
            .map(|c| &mut c.show)
            .chain(std::iter::once(&mut q.show));
        for show in shows.flatten() {
            *show = page_in(cwd, show).map_err(|e| format!("question {}: {e}", q.id))?;
        }
    }
    Ok(())
}

impl Board {
    /// A new board, round 1. `existing` is the session's current board, if any.
    pub fn start(existing: Option<&Board>, body: NewBody) -> Result<Board, String> {
        if let Some(b) = existing {
            if b.finished.is_none() && b.summary().open > 0 && !body.replace {
                return Err(format!(
                    "a refinement is already open here ({:?}, {} open); finish it, or pass --replace to drop it",
                    b.title,
                    b.summary().open
                ));
            }
        }
        if body.title.trim().is_empty() {
            return Err("a refinement needs a title".into());
        }
        short_text("the title", &body.title)?;
        check_questions(&[], &body.questions)?;
        let mut questions = body.questions;
        for q in &mut questions {
            q.round = 1;
        }
        Ok(Board {
            title: body.title,
            round: 1,
            questions,
            finished: None,
        })
    }

    /// Add a round, reply to notes, or both. Refused on a finished refinement, and whole:
    /// a bad reply refuses the round that came with it.
    pub fn patch(&mut self, body: PatchBody) -> Result<(), String> {
        if self.finished.is_some() {
            return Err(
                "this refinement is finished; start a new one with `orch refine new`".into(),
            );
        }
        if body.questions.is_empty() && body.replies.is_empty() {
            return Err("a patch with no questions and no replies".into());
        }
        if !body.questions.is_empty() {
            check_questions(&self.questions, &body.questions)?;
        }
        for r in &body.replies {
            if !self.questions.iter().any(|q| q.id == r.id) {
                return Err(format!(
                    "a reply to {}, which this refinement never asked",
                    r.id
                ));
            }
            if r.text.trim().is_empty() {
                return Err(format!("an empty reply to {}", r.id));
            }
            short_text(&format!("the reply to {}", r.id), &r.text)?;
        }
        for r in body.replies {
            if let Some(q) = self.questions.iter_mut().find(|q| q.id == r.id) {
                q.replies.push(r.text);
            }
        }
        if !body.questions.is_empty() {
            self.round += 1;
            for mut q in body.questions {
                q.round = self.round;
                self.questions.push(q);
            }
        }
        Ok(())
    }

    pub fn finish(&mut self, plan: Option<String>, at_ms: u64) -> Result<(), String> {
        if self.finished.is_some() {
            return Err("this refinement is already finished".into());
        }
        self.finished = Some(Finished { plan, at_ms });
        Ok(())
    }

    /// Settle every question an answer was just delivered for. Answers to
    /// questions the board does not have are ignored: the board may have been
    /// replaced while they travelled.
    pub fn settle(&mut self, items: &[crate::queue::Item]) -> bool {
        let mut changed = false;
        for item in items.iter().filter(|i| i.source == ANSWER) {
            if let Some(q) = self.questions.iter_mut().find(|q| q.id == item.reference) {
                q.answer = Some(item.text.clone());
                changed = true;
            }
        }
        changed
    }

    pub fn summary(&self) -> Summary {
        Summary {
            title: self.title.clone(),
            round: self.round,
            open: self.questions.iter().filter(|q| q.answer.is_none()).count(),
            replies: self.questions.iter().map(|q| q.replies.len()).sum(),
            finished: self.finished.is_some(),
            starting: None,
        }
    }
}

fn dir() -> Result<PathBuf> {
    Ok(crate::config::Config::config_dir()?.join("refine"))
}

fn path_in(dir: &Path, id: SessionId) -> PathBuf {
    dir.join(format!("{id}.json"))
}

/// Write one session's board. Under the global write lock, on the terms the queue
/// gives (`crate::queue::save`): a few kilobytes at most, and in order.
pub fn save(id: SessionId, board: &Board) -> Result<()> {
    let path = path_in(&dir()?, id);
    let bytes = serde_json::to_vec_pretty(board)?;
    orchd_base::atomic::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))
}

/// The boards of the sessions that exist. Reads only, for the reason
/// [`crate::queue::load_all`] gives; [`prune`] is the sweep.
pub fn load_all(known: &HashSet<SessionId>) -> HashMap<SessionId, Board> {
    match dir() {
        Ok(d) => {
            adopt_old(&d);
            load_from(&d, known)
        }
        Err(e) => {
            tracing::warn!("no config dir for the refinements: {e:#}");
            HashMap::new()
        }
    }
}

/// Boards were kept in `grill/` when the feature had that name. Moved once, and only
/// while there is no directory of the new name to overwrite.
fn adopt_old(dir: &Path) {
    let old = dir.with_file_name("grill");
    if old.is_dir() && !dir.exists() {
        if let Err(e) = std::fs::rename(&old, dir) {
            tracing::warn!("could not move {} to {}: {e}", old.display(), dir.display());
        }
    }
}

/// Delete the board files of sessions that are gone. See [`crate::queue::prune`].
pub fn prune(known: &HashSet<SessionId>) {
    if let Ok(d) = dir() {
        crate::queue::prune_in(&d, known, "refine");
    }
}

fn load_from(dir: &Path, known: &HashSet<SessionId>) -> HashMap<SessionId, Board> {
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
            .and_then(|b| serde_json::from_slice::<Board>(&b).map_err(anyhow::Error::from))
        {
            Ok(b) => {
                out.insert(id, b);
            }
            Err(e) => orchd_base::atomic::set_aside(&path, &e),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(id: &str) -> Question {
        Question {
            id: id.into(),
            round: 0,
            title: format!("Where does {id} go?"),
            body: String::new(),
            evidence: "api.rs:908".into(),
            options: vec![
                Choice {
                    label: "Here".into(),
                    detail: String::new(),
                    code: None,
                    show: None,
                },
                Choice {
                    label: "There".into(),
                    detail: "costs a route".into(),
                    code: None,
                    show: None,
                },
            ],
            show: None,
            focus: None,
            code: None,
            chart: None,
            recommended: Some(0),
            from: None,
            answer: None,
            replies: Vec::new(),
        }
    }

    /// A picture for some answers and none for the rest would leave the card empty
    /// on the others, and a page is held to what [`page_in`] allows.
    #[test]
    fn pictures_cover_every_answer_and_stay_in_the_worktree() {
        let mut q = question("q1");
        q.options[0].show = Some("a.html".into());
        assert!(check_questions(&[], std::slice::from_ref(&q)).is_err());
        q.show = Some("./now.html".into());
        assert!(check_questions(&[], std::slice::from_ref(&q)).is_ok());

        let mut bare = question("q2");
        bare.focus = Some("#save".into());
        assert!(check_questions(&[], &[bare]).is_err(), "a focus on no page");

        let dir = crate::testutil::scratch_repo("refine-pages");
        let e = check_pages(&dir, std::slice::from_mut(&mut q)).unwrap_err();
        assert!(e.contains("q1") && e.contains("a.html"), "{e}");
        std::fs::write(dir.join("a.html"), "a").unwrap();
        std::fs::write(dir.join("now.html"), "now").unwrap();
        q.options[0].show = Some(dir.join("a.html").to_string_lossy().into_owned());
        check_pages(&dir, std::slice::from_mut(&mut q)).unwrap();
        assert_eq!(
            q.options[0].show.as_deref(),
            Some("a.html"),
            "made relative"
        );
        q.show = Some("../now.html".into());
        assert!(check_pages(&dir, std::slice::from_mut(&mut q)).is_err());
    }

    /// One visual a question, whole on every answer, and a chart that says where
    /// its numbers are from.
    #[test]
    fn a_question_has_one_visual_and_a_chart_names_its_source() {
        let check = |q: &Question| check_questions(&[], std::slice::from_ref(q));
        let fenced = Some("```rust\nlet a = 1;\n```".to_string());
        let mut q = question("q1");
        q.options[0].code = fenced.clone();
        assert!(check(&q).is_err(), "one answer without code");
        q.code = fenced;
        check(&q).unwrap();
        q.options[1].code = Some("let a = 1;".into());
        assert!(check(&q).is_err(), "code without a fence");
        q.options[1].code = None;

        let chart = |json: serde_json::Value| serde_json::from_value::<Chart>(json).unwrap();
        let bars = chart(serde_json::json!({
            "source": "hyperfine, 20 runs", "unit": "ms",
            "bars": [{"label": "Here", "value": 84}, {"label": "There", "value": 4700}]
        }));
        q.chart = Some(bars.clone());
        assert!(check(&q).unwrap_err().contains("code and chart"));
        q.code = None;
        q.options[0].code = None;
        check(&q).unwrap();

        q.chart = Some(Chart {
            source: " ".into(),
            ..bars.clone()
        });
        assert!(check(&q).unwrap_err().contains("source"));
        for bad in [
            serde_json::json!({"source": "x"}),
            serde_json::json!({"source": "x", "bars": [{"label": "a", "value": 1}]}),
            serde_json::json!({"source": "x", "bars": [{"label": "a", "value": 1}, {"label": "b", "value": -1}]}),
            serde_json::json!({"source": "x", "lines": [{"label": "a", "points": [[1, 1], [1, 2]]}]}),
        ] {
            q.chart = Some(chart(bad.clone()));
            assert!(check(&q).is_err(), "{bad}");
        }
    }

    fn new_body(ids: &[&str]) -> NewBody {
        NewBody {
            title: "placement".into(),
            questions: ids.iter().map(|i| question(i)).collect(),
            replace: false,
        }
    }

    fn answer(reference: &str, text: &str, source: &str) -> crate::queue::Item {
        crate::queue::Item {
            id: uuid::Uuid::new_v4(),
            source: source.into(),
            reference: reference.into(),
            text: text.into(),
            state: crate::queue::ItemState::Sent,
            at_ms: 0,
        }
    }

    #[test]
    fn rounds_count_up_and_answers_settle_on_delivery() {
        let mut b = Board::start(None, new_body(&["q1", "q2"])).unwrap();
        assert_eq!((b.round, b.questions[1].round), (1, 1));
        assert_eq!(b.summary().open, 2);

        assert!(b.settle(&[
            answer("q1", "Here", ANSWER),
            answer("q2", "why not both?", NOTE)
        ]));
        assert_eq!(b.questions[0].answer.as_deref(), Some("Here"));
        assert_eq!(b.questions[1].answer, None, "a note settled its question");

        b.patch(PatchBody {
            questions: vec![question("q3")],
            replies: vec![Reply {
                id: "q2".into(),
                text: "both costs two routes".into(),
            }],
        })
        .unwrap();
        assert_eq!(b.round, 2);
        assert_eq!(b.questions[2].round, 2);
        assert_eq!(b.questions[1].replies, ["both costs two routes"]);
        assert_eq!(b.summary().open, 2);
    }

    #[test]
    fn a_bad_question_refuses_the_whole_round() {
        let mut b = Board::start(None, new_body(&["q1"])).unwrap();
        let before = b.clone();
        let mut bad = question("q2");
        bad.recommended = Some(2);
        let e = b
            .patch(PatchBody {
                questions: vec![question("q3"), bad],
                replies: vec![],
            })
            .unwrap_err();
        assert!(e.contains("counts from 0"), "{e}");
        assert_eq!(b, before, "a refused round changed the board");

        for (q, why) in [
            (
                {
                    let mut q = question("q1");
                    q.id = "q1".into();
                    q
                },
                "used twice",
            ),
            (
                {
                    let mut q = question("x");
                    q.options.truncate(1);
                    q
                },
                "options",
            ),
            (
                {
                    let mut q = question("y");
                    q.options[1].label = "Here".into();
                    q
                },
                "twice",
            ),
            (
                {
                    let mut q = question("z z");
                    q.title = "t".into();
                    q
                },
                "question id",
            ),
            (
                {
                    let mut q = question("w");
                    q.answer = Some("yes".into());
                    q
                },
                "arrives answered",
            ),
        ] {
            let e = b
                .patch(PatchBody {
                    questions: vec![q],
                    replies: vec![],
                })
                .unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
        let e = b
            .patch(PatchBody {
                questions: vec![],
                replies: vec![Reply {
                    id: "nope".into(),
                    text: "x".into(),
                }],
            })
            .unwrap_err();
        assert!(e.contains("never asked"), "{e}");
    }

    #[test]
    fn an_open_refine_is_not_replaced_by_accident() {
        let b = Board::start(None, new_body(&["q1"])).unwrap();
        let e = Board::start(Some(&b), new_body(&["a1"])).unwrap_err();
        assert!(e.contains("--replace"), "{e}");
        let mut again = new_body(&["a1"]);
        again.replace = true;
        assert_eq!(Board::start(Some(&b), again).unwrap().questions[0].id, "a1");

        let mut done = b.clone();
        done.finish(Some(".plan/x.md".into()), 1).unwrap();
        assert!(
            Board::start(Some(&done), new_body(&["a1"])).is_ok(),
            "a finished refinement blocked a new one"
        );
        assert!(done
            .patch(PatchBody {
                questions: vec![question("q9")],
                replies: vec![]
            })
            .is_err());
        assert!(done.finish(None, 2).is_err());
    }

    #[test]
    fn only_an_html_file_inside_the_worktree_is_shown() {
        let cwd = std::env::temp_dir().join(format!("orchd-shown-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(cwd.join(".plan/refine/settings")).unwrap();
        std::fs::write(cwd.join(".plan/refine/settings/index.html"), "<p>x</p>").unwrap();
        std::fs::write(cwd.join("notes.txt"), "x").unwrap();

        assert_eq!(
            page_in(&cwd, ".plan/refine/settings/index.html").unwrap(),
            ".plan/refine/settings/index.html"
        );
        let abs = cwd.join(".plan/refine/settings/index.html");
        assert_eq!(
            page_in(&cwd, &abs.to_string_lossy()).unwrap(),
            ".plan/refine/settings/index.html"
        );
        for (asked, why) in [
            ("notes.txt", "not an .html"),
            ("gone.html", "does not exist"),
            ("../elsewhere.html", "leaves"),
            ("/etc/passwd.html", "outside"),
            ("", "no file"),
        ] {
            let e = page_in(&cwd, asked).unwrap_err();
            assert!(e.contains(why), "{asked}: {e}");
        }
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn boards_from_before_the_rename_move_along_once() {
        let root = std::env::temp_dir().join(format!("orchd-refine-old-{}", uuid::Uuid::new_v4()));
        let (old, new) = (root.join("grill"), root.join("refine"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.json"), "old").unwrap();
        adopt_old(&new);
        assert_eq!(std::fs::read_to_string(new.join("a.json")).unwrap(), "old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.json"), "older build").unwrap();
        adopt_old(&new);
        assert_eq!(
            std::fs::read_to_string(new.join("a.json")).unwrap(),
            "old",
            "a second move overwrote what is there"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_board_file_survives_and_a_gone_session_loses_its_own() {
        let dir = std::env::temp_dir().join(format!("orchd-refine-{}", uuid::Uuid::new_v4()));
        let (kept, gone) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let b = Board::start(None, new_body(&["q1"])).unwrap();
        for id in [kept, gone] {
            orchd_base::atomic::write(&path_in(&dir, id), &serde_json::to_vec(&b).unwrap())
                .unwrap();
        }
        let loaded = load_from(&dir, &HashSet::from([kept]));
        assert_eq!(loaded.get(&kept), Some(&b));
        crate::queue::prune_in(&dir, &HashSet::from([kept]), "refine");
        assert!(!path_in(&dir, gone).exists());
        assert!(path_in(&dir, kept).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
