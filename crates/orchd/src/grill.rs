//! A grill: the agent's questions in rounds, each with a recommendation.
//!
//! The agent writes the board (`orch grill new | patch | finish`); the page draws it
//! and stages your answers in the session's queue ([`crate::queue`]); Send hands
//! them to the agent's `orch wait`, and each answer settles its question here as it
//! is delivered. So the board says what was asked and what was decided, and the
//! queue says what is on its way — two stores, because one is the agent's and the
//! other is yours (`docs/grill-preview.md`).
//!
//! **One board per session.** A second `new` while questions are open is refused
//! rather than stacked: two grills at once is a UI that hides which one the agent
//! is waiting on, the same reason the ask box holds one question.
//!
//! **A file per session**, for the reason the queue has one: a resume rebuilds the
//! session record and drops what it does not carry, and a resumed agent needs its
//! grill back.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::model::SessionId;

/// The queue source an answer travels under. It settles its question on delivery.
pub const ANSWER: &str = "grill";
/// The queue source of a note sent without an answer: a question back to the
/// agent, which leaves the question open for its reply.
pub const NOTE: &str = "grill-note";

/// Bounds on what an agent may write, so a runaway cannot make the board a page
/// nobody can read or a file the snapshot has to summarise every hook.
const MAX_QUESTIONS: usize = 60;
const MAX_OPTIONS: usize = 6;
const MAX_TEXT: usize = 4 * 1024;

/// One answer the human may pick.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "GrillChoice")
)]
pub struct Choice {
    pub label: String,
    /// What picking it means or costs, one line under the label.
    #[serde(default)]
    pub detail: String,
    /// A page in the session's worktree that shows this answer, for a question
    /// about how something looks. The Grill tab draws it on the question's card
    /// while the answer is marked.
    #[serde(default)]
    pub show: Option<String>,
}

/// One question on the board.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "GrillQuestion")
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

/// How a grill ended.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "GrillFinished")
)]
pub struct Finished {
    /// Where the agent wrote the plan, for the closing card to name. Never opened:
    /// it is the agent's memory, not a page for you.
    #[serde(default)]
    pub plan: Option<String>,
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub at_ms: u64,
}

/// A session's grill.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "GrillBoard")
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
    ts(export, export_to = "snapshot.d.ts", rename = "GrillSummary")
)]
pub struct Summary {
    pub title: String,
    pub round: u32,
    /// Questions with no answer yet.
    pub open: usize,
    pub finished: bool,
    /// The topic of a grill the page started whose round 1 the agent has not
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
                finished: false,
                starting: Some(topic.clone()),
            }),
            (None, None) => None,
        }
    }
}

/// What the agent hands `orch grill new`.
#[derive(Debug, Deserialize)]
pub struct NewBody {
    pub title: String,
    pub questions: Vec<Question>,
    /// Throw away an open grill rather than refuse.
    #[serde(default)]
    pub replace: bool,
}

/// What the agent hands `orch grill patch`: a new round, replies to notes, or both.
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
            "a grill holds at most {MAX_QUESTIONS} questions; finish this one and start another"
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
        let pictured = q.options.iter().filter(|c| c.show.is_some()).count();
        if q.show.is_none() && pictured > 0 && pictured < q.options.len() {
            return Err(format!(
                "question {id} shows {pictured} of its {} options; give each one a page, or the \
                 question a `show` for the rest",
                q.options.len()
            ));
        }
        if let Some(focus) = &q.focus {
            if q.show.is_none() && pictured == 0 {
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

/// Check every page the questions show, and write each as the path the Grill tab
/// asks for: relative to the session's directory, on the terms of `orch preview
/// open` ([`crate::shown::check`]). A stat per page, so off the worker.
pub fn check_pages(cwd: &Path, questions: &mut [Question]) -> Result<(), String> {
    for q in questions {
        let shows = q
            .options
            .iter_mut()
            .map(|c| &mut c.show)
            .chain(std::iter::once(&mut q.show));
        for show in shows.flatten() {
            *show =
                crate::shown::check(cwd, show).map_err(|e| format!("question {}: {e}", q.id))?;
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
                    "a grill is already open here ({:?}, {} open); finish it, or pass --replace to drop it",
                    b.title,
                    b.summary().open
                ));
            }
        }
        if body.title.trim().is_empty() {
            return Err("a grill needs a title".into());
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

    /// Add a round, reply to notes, or both. Refused on a finished grill, and whole:
    /// a bad reply refuses the round that came with it.
    pub fn patch(&mut self, body: PatchBody) -> Result<(), String> {
        if self.finished.is_some() {
            return Err("this grill is finished; start a new one with `orch grill new`".into());
        }
        if body.questions.is_empty() && body.replies.is_empty() {
            return Err("a patch with no questions and no replies".into());
        }
        if !body.questions.is_empty() {
            check_questions(&self.questions, &body.questions)?;
        }
        for r in &body.replies {
            if !self.questions.iter().any(|q| q.id == r.id) {
                return Err(format!("a reply to {}, which this grill never asked", r.id));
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
            return Err("this grill is already finished".into());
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
            finished: self.finished.is_some(),
            starting: None,
        }
    }
}

fn dir() -> Result<PathBuf> {
    Ok(crate::config::Config::config_dir()?.join("grill"))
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
        Ok(d) => load_from(&d, known),
        Err(e) => {
            tracing::warn!("no config dir for the grills: {e:#}");
            HashMap::new()
        }
    }
}

/// Delete the board files of sessions that are gone. See [`crate::queue::prune`].
pub fn prune(known: &HashSet<SessionId>) {
    if let Ok(d) = dir() {
        crate::queue::prune_in(&d, known, "grill");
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
                    show: None,
                },
                Choice {
                    label: "There".into(),
                    detail: "costs a route".into(),
                    show: None,
                },
            ],
            show: None,
            focus: None,
            recommended: Some(0),
            from: None,
            answer: None,
            replies: Vec::new(),
        }
    }

    /// A picture for some answers and none for the rest would leave the card empty
    /// on the others, and a page is held to what `orch preview open` allows.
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

        let dir = crate::testutil::scratch_repo("grill-pages");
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
    fn an_open_grill_is_not_replaced_by_accident() {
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
            "a finished grill blocked a new one"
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
    fn a_board_file_survives_and_a_gone_session_loses_its_own() {
        let dir = std::env::temp_dir().join(format!("orchd-grill-{}", uuid::Uuid::new_v4()));
        let (kept, gone) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let b = Board::start(None, new_body(&["q1"])).unwrap();
        for id in [kept, gone] {
            orchd_base::atomic::write(&path_in(&dir, id), &serde_json::to_vec(&b).unwrap())
                .unwrap();
        }
        let loaded = load_from(&dir, &HashSet::from([kept]));
        assert_eq!(loaded.get(&kept), Some(&b));
        crate::queue::prune_in(&dir, &HashSet::from([kept]), "grill");
        assert!(!path_in(&dir, gone).exists());
        assert!(path_in(&dir, kept).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
