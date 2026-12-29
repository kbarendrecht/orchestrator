//! The Review tab: a pull request in chapters, the findings in them, the questions
//! about it, and the comments you let go.
//!
//! The agent writes it with `orch review`; the page draws it and speaks through the
//! session's queue ([`crate::queue`]), which the agent reads with `orch wait`. The
//! chapters carry line numbers and no code: the daemon cuts the code out of the diff
//! ([`crate::chapters`]).
//!
//! **What you say is one of two things, and never both.** An answer settles the
//! question; a chat line leaves it open. They are two verbs here ([`Say`]) and two
//! queue sources, so the agent cannot take one for the other either.
//!
//! **Nothing is posted by a finding or a verdict.** Finishing asks the agent for the
//! exact comments, and only [`Say::Post`] on that draft hands them out
//! ([`Board::payload`]). A change to a finding drops the draft, so what goes out is
//! what you read.
//!
//! A file per session, for the reason [`crate::refine`] gives.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::chapters::Place;
use crate::model::SessionId;

/// The queue sources the skill reads.
pub const ANSWER: &str = "review";
pub const CHAT: &str = "review-chat";
pub const FINISH: &str = "review-finish";
pub const POST: &str = "review-post";

const MAX_CHAPTERS: usize = 7;
const MAX_FINDINGS: usize = 60;
const MAX_CHAT: usize = 400;
const MAX_TEXT: usize = 8 * 1024;
/// What the first page takes, in characters. It is read before any code, to decide
/// whether the approach is right, and only a refusal keeps it short.
const MAX_LEAD: usize = 450;
const MAX_SIDE: usize = 240;
const MAX_CHOICES: usize = 3;
const MAX_CHOICE: usize = 80;
const MAX_REASON: usize = 160;
/// A chapter is one thing to judge: its words, the question, and the lines it takes. More
/// than this is a tour of the diff, which nobody reads.
const MAX_STEP: usize = 280;
const MAX_CHECK: usize = 140;
pub const MAX_ROWS: usize = 90;
const MAX_CAPTION: usize = 80;
/// What a webview draws and a screenshot is.
const IMAGES: [&str; 5] = ["png", "jpg", "jpeg", "webp", "gif"];

/// Where a chapter's code is seen in the running thing: an image, which is what any kind
/// of project can give, and the part of it that this is about.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewShot")
)]
pub struct Shot {
    /// An image in the worktree.
    pub show: String,
    /// What it is a picture of, and of which side: before or after the change.
    pub caption: String,
    /// Left, top, width and height of the part, in percent of the image.
    #[serde(default)]
    pub area: Option<[f64; 4]>,
}

impl Shot {
    fn check(&self) -> Result<(), String> {
        text("caption", &self.caption, true)?;
        short("caption", &self.caption, MAX_CAPTION)?;
        if let Some([x, y, w, h]) = self.area {
            // A hair over, for numbers that were rounded.
            let inside = x >= 0.0 && y >= 0.0 && x + w <= 100.5 && y + h <= 100.5;
            if !(inside && w > 0.0 && h > 0.0) {
                return Err("area is left, top, width and height in percent of the image".into());
            }
        }
        Ok(())
    }
}

/// Check the image of a shot as [`crate::refine::page_in`] does a page. By its first bytes
/// too: a download that needed a login is a page with an image's name.
pub fn image_in(cwd: &Path, asked: &str) -> Result<String, String> {
    use std::io::Read;
    let rel = crate::refine::file_in(cwd, asked, &IMAGES, "a png, jpg, webp or gif")?;
    let mut head = Vec::new();
    std::fs::File::open(cwd.join(&rel))
        .and_then(|f| f.take(12).read_to_end(&mut head))
        .map_err(|e| format!("{asked} cannot be read: {e}"))?;
    let known = head.starts_with(b"\x89PNG")
        || head.starts_with(b"\xff\xd8\xff")
        || head.starts_with(b"GIF8")
        || (head.starts_with(b"RIFF") && head.ends_with(b"WEBP"));
    if !known {
        return Err(format!(
            "{asked} holds no image; look at what was saved there"
        ));
    }
    Ok(rel)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewChapter")
)]
pub struct Chapter {
    pub title: String,
    /// What this step does and what it causes, in markdown.
    #[serde(default)]
    pub text: String,
    /// The one question the reader has to judge here. The intent has its own.
    #[serde(default)]
    pub check: String,
    /// The lines it is about. The intent has none.
    #[serde(default)]
    pub places: Vec<Place>,
    /// The change in one look, on the intent alone: how it went, and how it goes now.
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub now: String,
    /// What somebody could disagree with, and why it was chosen. On the intent alone.
    #[serde(default)]
    pub choices: Vec<Choice>,
    /// A page in the worktree that draws this step, as a refinement's question has.
    #[serde(default)]
    pub show: Option<String>,
    #[serde(default)]
    pub chart: Option<crate::refine::Chart>,
    /// Over the code, on the same step.
    #[serde(default)]
    pub shot: Option<Shot>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewFinding")
)]
pub struct Finding {
    /// The number the review gave it.
    pub n: u32,
    /// The chapter it belongs to, counted from 0; `None` gives it the page after them.
    #[serde(default)]
    pub chapter: Option<usize>,
    #[serde(default)]
    pub critical: bool,
    pub title: String,
    #[serde(default)]
    pub text: String,
    /// `path:line`, as the review wrote it.
    #[serde(default)]
    pub at: String,
    /// You took it out. Set by the page, never by the agent.
    #[serde(default)]
    pub dropped: bool,
    /// You said whether it goes in, so it is not asked as if you had not.
    #[serde(default)]
    pub decided: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewOption")
)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewQuestion")
)]
pub struct Question {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub options: Vec<Choice>,
    /// The option the agent recommends, counted from 0.
    #[serde(default)]
    pub recommended: Option<usize>,
    /// What you answered. Set by the page, never by the agent.
    #[serde(default)]
    pub answer: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewLine")
)]
pub struct Line {
    /// You wrote it, rather than the agent.
    pub mine: bool,
    pub text: String,
    /// The page it was said on, counted from 0.
    pub page: usize,
    /// The step of that page, in the page's own words for it (`steps` in `review.js`).
    #[serde(default)]
    pub step: String,
    /// A question was open when you said it, which this did not answer.
    pub aside: bool,
    /// What the agent draws with its answer, as a chapter has it.
    #[serde(default)]
    pub show: Option<String>,
    #[serde(default)]
    pub chart: Option<crate::refine::Chart>,
}

/// What the review says as a whole.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewVerdict")
)]
pub enum Verdict {
    Comment,
    RequestChanges,
    Approve,
}

impl Verdict {
    fn word(self) -> &'static str {
        match self {
            Verdict::Comment => "comment",
            Verdict::RequestChanges => "request changes",
            Verdict::Approve => "approve",
        }
    }
}

/// One inline comment, in the words that go out.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewComment")
)]
pub struct Comment {
    pub path: String,
    pub line: u32,
    /// The line is on the old side, a removed one.
    #[serde(default)]
    pub old: bool,
    pub body: String,
}

/// An answer to a thread that is already on the PR.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewReply")
)]
pub struct Reply {
    /// The thread in a few words, for the page to say which one this is.
    pub to: String,
    /// The GitHub id of the comment it answers.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub comment_id: u64,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub resolve: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewDraft")
)]
pub struct Draft {
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub comments: Vec<Comment>,
    #[serde(default)]
    pub replies: Vec<Reply>,
    /// Which draft this is. Set by the daemon; Post names the one you read.
    #[serde(default)]
    pub rev: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewBoard")
)]
pub struct Board {
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub pr: u64,
    /// The commits the chapters are about. Empty until the first chapter.
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub head: String,
    #[serde(default)]
    pub chapters: Vec<Chapter>,
    /// You reviewed this PR before: the chapters are its open points and what changed
    /// since, and there is no intent in front of them.
    #[serde(default)]
    pub again: bool,
    /// Every chapter is in, so what is left over is known.
    #[serde(default)]
    pub complete: bool,
    /// What the agent says about the files no chapter names.
    #[serde(default)]
    pub rest: String,
    /// How many files have changes no chapter names.
    #[serde(default)]
    pub rest_files: usize,
    /// `None` until the review has run; empty when it found nothing.
    #[serde(default)]
    pub findings: Option<Vec<Finding>>,
    #[serde(default)]
    pub questions: Vec<Question>,
    #[serde(default)]
    pub chat: Vec<Line>,
    /// The verdict you asked the comments for.
    #[serde(default)]
    pub verdict: Option<Verdict>,
    #[serde(default)]
    pub draft: Option<Draft>,
    /// You pressed Post on `draft`.
    #[serde(default)]
    pub approved: bool,
    #[serde(default)]
    pub posted: Option<Posted>,
    /// Goes up with every change, so the page knows when to read it again.
    #[serde(default)]
    pub version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewPosted")
)]
pub struct Posted {
    #[serde(default)]
    pub url: String,
}

/// What the snapshot carries.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ReviewSummary")
)]
pub struct Summary {
    pub version: u32,
    /// Questions with no answer yet.
    pub open: usize,
    /// The chapters and the findings are in and nothing is posted, so it is yours to read.
    pub ready: bool,
    /// The address of the posted review, empty when the agent gave none.
    pub posted: Option<String>,
}

/// What the agent writes, one of these per `orch review` call.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Write {
    /// Every chapter so far, in order. `more` while the last ones are being written.
    Chapters {
        chapters: Vec<Chapter>,
        #[serde(default)]
        rest: String,
        /// See [`Board::again`].
        #[serde(default)]
        again: bool,
        #[serde(default)]
        more: bool,
        /// The branch the PR goes into, from its `baseRefName`.
        #[serde(default)]
        base: Option<String>,
    },
    Ask {
        question: Question,
    },
    Findings {
        findings: Vec<Finding>,
    },
    Say {
        text: String,
        #[serde(default)]
        show: Option<String>,
        #[serde(default)]
        chart: Option<crate::refine::Chart>,
    },
    Draft {
        draft: Draft,
    },
    Posted {
        #[serde(default)]
        url: String,
    },
}

/// What you say on the tab.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Say {
    Answer {
        id: String,
        text: String,
    },
    Chat {
        text: String,
        page: usize,
        #[serde(default)]
        step: String,
    },
    Drop {
        n: u32,
        dropped: bool,
    },
    Finish {
        verdict: Verdict,
    },
    Post {
        rev: u32,
    },
}

/// An item for the agent: its queue source, what it is about, and the words.
pub type Told = (&'static str, String, String);

fn text(what: &str, s: &str, needed: bool) -> Result<(), String> {
    if needed && s.trim().is_empty() {
        return Err(format!("{what} is empty"));
    }
    if s.len() > MAX_TEXT {
        return Err(format!(
            "{what} is {} bytes; keep it under {MAX_TEXT}",
            s.len()
        ));
    }
    Ok(())
}

fn short(what: &str, s: &str, most: usize) -> Result<(), String> {
    match s.chars().count() {
        n if n > most => Err(format!("{what} is {n} characters; keep it under {most}")),
        _ => Ok(()),
    }
}

fn intent(c: &Chapter) -> Result<(), String> {
    short("chapter 0's text", &c.text, MAX_LEAD)?;
    if c.before.trim().is_empty() != c.now.trim().is_empty() {
        return Err("chapter 0 has one of before and now; give both or neither".into());
    }
    short("before", &c.before, MAX_SIDE)?;
    short("now", &c.now, MAX_SIDE)?;
    if c.choices.len() > MAX_CHOICES {
        return Err(format!(
            "{} choices; keep the {MAX_CHOICES} that shape the approach",
            c.choices.len()
        ));
    }
    for o in &c.choices {
        text("a choice's label", &o.label, true)?;
        short("a choice's label", &o.label, MAX_CHOICE)?;
        short("a choice's detail", &o.detail, MAX_REASON)?;
    }
    Ok(())
}

/// The chapters' own rules. That their places exist is checked against the diff.
pub fn check_chapters(chapters: &[Chapter], rest: &str, again: bool) -> Result<(), String> {
    if chapters.is_empty() || chapters.len() > MAX_CHAPTERS {
        return Err(format!(
            "{} chapters; give 1 to {MAX_CHAPTERS}",
            chapters.len()
        ));
    }
    for (i, c) in chapters.iter().enumerate() {
        text(&format!("chapter {i}'s title"), &c.title, true)?;
        text(&format!("chapter {i}'s text"), &c.text, true)?;
        // One look, or it is several things to read before the code.
        let visuals = [!c.before.is_empty(), c.show.is_some(), c.chart.is_some()];
        if visuals.iter().filter(|has| **has).count() > 1 {
            return Err(format!(
                "chapter {i} has more than one of before/now, show and chart; keep the one that shows it best"
            ));
        }
        if let Some(shot) = &c.shot {
            shot.check()
                .map_err(|e| format!("chapter {i}'s shot: {e}"))?;
            if visuals.contains(&true) || c.places.is_empty() {
                return Err(format!(
                    "chapter {i} has a shot, which goes over its code: give places, and no other visual"
                ));
            }
        }
        if let Some(chart) = &c.chart {
            crate::refine::check_chart(chart).map_err(|e| format!("chapter {i}'s chart {e}"))?;
        }
        let judged = again || i > 0;
        if judged {
            // An open point is what you asked, what they answered and how it is now.
            let most = if again { MAX_LEAD } else { MAX_STEP };
            short(&format!("chapter {i}'s text"), &c.text, most)?;
            short(&format!("chapter {i}'s check"), &c.check, MAX_CHECK)?;
            if c.check.trim().is_empty() {
                return Err(format!(
                    "chapter {i} has no `check`: the one question the reader judges there. \
                     Without one it is no chapter; leave its lines for the last page"
                ));
            }
        }
        if judged && !(c.before.is_empty() && c.now.is_empty() && c.choices.is_empty()) {
            return Err(format!(
                "chapter {i} has before, now or choices; those are the intent's"
            ));
        }
    }
    if !again {
        intent(&chapters[0])?;
    }
    text("rest", rest, false)
}

impl Board {
    pub fn new(pr: u64) -> Board {
        Board {
            pr,
            ..Board::default()
        }
    }

    pub fn summary(&self) -> Summary {
        Summary {
            version: self.version,
            open: self.open().count(),
            ready: self.complete && self.findings.is_some() && self.posted.is_none(),
            posted: self.posted.as_ref().map(|p| p.url.clone()),
        }
    }

    fn open(&self) -> impl Iterator<Item = &Question> {
        self.questions.iter().filter(|q| q.answer.is_none())
    }

    pub fn places(&self) -> Vec<Place> {
        self.chapters
            .iter()
            .flat_map(|c| c.places.iter().cloned())
            .collect()
    }

    /// Take the chapters, already checked, with the commits they are about.
    ///
    /// Another head is another diff: its findings and draft are about code that is
    /// not there any more. The chat and the answers stay.
    pub fn set_chapters(
        &mut self,
        chapters: Vec<Chapter>,
        rest: String,
        rest_files: Option<usize>,
        (base, head): (String, String),
    ) {
        if self.head != head {
            self.findings = None;
            self.undraft();
            self.verdict = None;
            self.posted = None;
        }
        self.complete = rest_files.is_some();
        self.rest_files = rest_files.unwrap_or(0);
        (self.base, self.head) = (base, head);
        (self.chapters, self.rest) = (chapters, rest);
        let last = self.chapters.len();
        for f in self.findings.iter_mut().flatten() {
            f.chapter = f.chapter.filter(|c| *c < last);
        }
        self.version += 1;
    }

    fn undraft(&mut self) {
        self.draft = None;
        self.approved = false;
    }

    pub fn ask(&mut self, mut q: Question) -> Result<(), String> {
        if let Some(open) = self.open().next() {
            return Err(format!(
                "{:?} is still open; run `orch wait` for its answer first",
                open.title
            ));
        }
        text("the question's id", &q.id, true)?;
        text("the question's title", &q.title, true)?;
        text("the question's body", &q.body, false)?;
        if self.questions.iter().any(|x| x.id == q.id) {
            return Err(format!("question id {} is used twice", q.id));
        }
        if q.options.len() < 2 || q.options.len() > 6 {
            return Err(format!("{} options; give 2 to 6", q.options.len()));
        }
        for c in &q.options {
            text("an option's label", &c.label, true)?;
            text("an option's detail", &c.detail, false)?;
        }
        if q.recommended.is_some_and(|r| r >= q.options.len()) {
            return Err("recommended is not one of the options; it counts from 0".into());
        }
        q.answer = None;
        self.questions.push(q);
        self.version += 1;
        Ok(())
    }

    pub fn set_findings(&mut self, mut findings: Vec<Finding>) -> Result<(), String> {
        if !self.complete {
            return Err("the chapters are not all in yet; send them without `more` first".into());
        }
        if findings.len() > MAX_FINDINGS {
            return Err(format!(
                "{} findings; at most {MAX_FINDINGS}",
                findings.len()
            ));
        }
        let mut seen = HashSet::new();
        for f in &mut findings {
            text(&format!("finding {}'s title", f.n), &f.title, true)?;
            text(&format!("finding {}'s text", f.n), &f.text, false)?;
            if !seen.insert(f.n) {
                return Err(format!("finding {} is there twice", f.n));
            }
            if f.chapter.is_some_and(|c| c >= self.chapters.len()) {
                return Err(format!(
                    "finding {} is in chapter {}, and the last one is {}; they count from 0",
                    f.n,
                    f.chapter.unwrap_or(0),
                    self.chapters.len() - 1
                ));
            }
            // Written again after a talk about it, it stays as you left it.
            let old = self.findings.iter().flatten().find(|old| old.n == f.n);
            (f.dropped, f.decided) = old.map_or((false, false), |o| (o.dropped, o.decided));
        }
        self.findings = Some(findings);
        self.undraft();
        self.verdict = None;
        self.version += 1;
        Ok(())
    }

    /// The agent's answer, with one visual at most: a page already checked, or a chart.
    pub fn say(
        &mut self,
        words: String,
        show: Option<String>,
        chart: Option<crate::refine::Chart>,
    ) -> Result<(), String> {
        text("the message", &words, true)?;
        if show.is_some() && chart.is_some() {
            return Err("an answer has show or chart, not both".into());
        }
        if let Some(chart) = &chart {
            crate::refine::check_chart(chart).map_err(|e| format!("the answer's chart {e}"))?;
        }
        // Where you last spoke, because that is where you look for the answer.
        let (page, step) = self
            .chat
            .iter()
            .rev()
            .find(|l| l.mine)
            .map_or((0, String::new()), |l| (l.page, l.step.clone()));
        self.line(false, words, page, step);
        if let Some(said) = self.chat.last_mut() {
            (said.show, said.chart) = (show, chart);
        }
        Ok(())
    }

    fn line(&mut self, mine: bool, text: String, page: usize, step: String) {
        let aside = mine && self.open().next().is_some();
        self.chat.push(Line {
            mine,
            text,
            page,
            step,
            aside,
            show: None,
            chart: None,
        });
        if self.chat.len() > MAX_CHAT {
            self.chat.remove(0);
        }
        self.version += 1;
    }

    /// Take the exact comments. That their lines take one is checked against the diff.
    pub fn set_draft(&mut self, mut draft: Draft) -> Result<(), String> {
        let Some(verdict) = self.verdict else {
            return Err("no verdict yet: it comes with `review-finish` from `orch wait`".into());
        };
        if self.posted.is_some() {
            return Err("this review is posted already".into());
        }
        // GitHub refuses the other two without words of their own. A reply is no part
        // of the review it takes, so replies alone still need them.
        let needed = verdict == Verdict::RequestChanges
            || (verdict == Verdict::Comment && draft.comments.is_empty());
        text("the review's body", &draft.body, needed)?;
        for c in &draft.comments {
            text(&format!("the comment on {}", c.path), &c.body, true)?;
        }
        for r in &draft.replies {
            text(&format!("the reply to {}", r.to), &r.body, !r.resolve)?;
        }
        self.version += 1;
        draft.rev = self.version;
        self.draft = Some(draft);
        self.approved = false;
        Ok(())
    }

    /// What `gh` posts: GitHub's own shape, and only what you pressed Post on.
    pub fn payload(&self) -> Result<serde_json::Value, String> {
        let (Some(draft), Some(verdict), true) = (&self.draft, self.verdict, self.approved) else {
            return Err("not approved: Post has not been pressed on this draft".into());
        };
        if self.posted.is_some() {
            return Err("this review is posted already".into());
        }
        let comments: Vec<_> = draft
            .comments
            .iter()
            .map(|c| {
                let side = if c.old { "LEFT" } else { "RIGHT" };
                serde_json::json!({ "path": c.path, "line": c.line, "side": side, "body": c.body })
            })
            .collect();
        Ok(serde_json::json!({
            "commit_id": self.head,
            "event": verdict,
            "body": draft.body,
            "comments": comments,
        }))
    }

    pub fn set_posted(&mut self, url: String) -> Result<(), String> {
        if !self.approved {
            return Err("nothing was approved for posting".into());
        }
        self.posted = Some(Posted { url });
        self.version += 1;
        Ok(())
    }

    /// What you said, and what the agent has to hear of it, if anything.
    pub fn hear(&mut self, said: Say) -> Result<Option<Told>, String> {
        let told = match said {
            Say::Answer { id, text: words } => {
                text("the answer", &words, true)?;
                let q = self
                    .questions
                    .iter_mut()
                    .find(|q| q.id == id && q.answer.is_none())
                    .ok_or("that question is not open any more")?;
                q.answer = Some(words.clone());
                Some((ANSWER, id, words))
            }
            Say::Chat {
                text: words,
                page,
                step,
            } => {
                text("the message", &words, true)?;
                short("the step", &step, 40)?;
                let about = self.page_name(page);
                self.line(true, words.clone(), page, step);
                Some((CHAT, about, words))
            }
            Say::Drop { n, dropped } => {
                if self.approved {
                    return Err("you already pressed Post".into());
                }
                let f = self
                    .findings
                    .iter_mut()
                    .flatten()
                    .find(|f| f.n == n)
                    .ok_or_else(|| format!("no finding {n}"))?;
                let changed = f.dropped != dropped;
                (f.dropped, f.decided) = (dropped, true);
                // Saying the same again leaves the comments you read as they are.
                if changed {
                    self.undraft();
                    self.verdict = None;
                }
                None
            }
            Say::Finish { verdict } => {
                if self.approved {
                    return Err("you already pressed Post".into());
                }
                let Some(findings) = &self.findings else {
                    return Err("the review is still running".into());
                };
                let numbers = |dropped: bool| {
                    let n: Vec<String> = findings
                        .iter()
                        .filter(|f| f.dropped == dropped)
                        .map(|f| f.n.to_string())
                        .collect();
                    if n.is_empty() {
                        "none".to_string()
                    } else {
                        n.join(", ")
                    }
                };
                let words = format!(
                    "Verdict: {}. Keep: {}. Dropped: {}. Draft it with `orch review draft`; post nothing yet.",
                    verdict.word(),
                    numbers(false),
                    numbers(true)
                );
                self.undraft();
                self.verdict = Some(verdict);
                Some((FINISH, String::new(), words))
            }
            Say::Post { rev } => {
                if self.approved {
                    return Err("you already pressed Post".into());
                }
                if self.draft.as_ref().is_none_or(|d| d.rev != rev) {
                    return Err("the comments changed since you read them; read them again".into());
                }
                self.approved = true;
                Some((
                    POST,
                    String::new(),
                    "Approved as drafted. Post what `orch review payload` prints.".into(),
                ))
            }
        };
        self.version += 1;
        Ok(told)
    }

    fn page_name(&self, page: usize) -> String {
        match self.chapters.get(page) {
            Some(c) => format!("chapter {page}: {}", c.title),
            None if self.chapters.is_empty() => String::new(),
            None if page == self.chapters.len() => "after the chapters".into(),
            None => "the last page".into(),
        }
    }
}

fn dir() -> Result<PathBuf> {
    Ok(crate::config::Config::config_dir()?.join("review"))
}

/// Write one session's review. Under the global write lock, on the terms
/// [`crate::queue::save`] gives.
pub fn save(id: SessionId, board: &Board) -> Result<()> {
    let path = dir()?.join(format!("{id}.json"));
    let bytes = serde_json::to_vec_pretty(board)?;
    orchd_base::atomic::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))
}

/// The reviews of the sessions that exist. Reads only; [`prune`] is the sweep.
pub fn load_all(known: &HashSet<SessionId>) -> HashMap<SessionId, Board> {
    match dir() {
        Ok(d) => load_from(&d, known),
        Err(e) => {
            tracing::warn!("no config dir for the reviews: {e:#}");
            HashMap::new()
        }
    }
}

fn load_from(dir: &Path, known: &HashSet<SessionId>) -> HashMap<SessionId, Board> {
    let mut out = HashMap::new();
    for id in known {
        let path = dir.join(format!("{id}.json"));
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        match serde_json::from_slice::<Board>(&bytes) {
            Ok(b) => {
                out.insert(*id, b);
            }
            Err(e) => orchd_base::atomic::set_aside(&path, &e),
        }
    }
    out
}

/// Delete the files of sessions that are gone. See [`crate::queue::prune`].
pub fn prune(known: &HashSet<SessionId>) {
    if let Ok(d) = dir() {
        crate::queue::prune_in(&d, known, "review");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chapter(title: &str) -> Chapter {
        Chapter {
            title: title.into(),
            text: "what it does".into(),
            check: "is it right?".into(),
            places: Vec::new(),
            before: String::new(),
            now: String::new(),
            choices: Vec::new(),
            show: None,
            chart: None,
            shot: None,
        }
    }

    #[test]
    fn a_shot_goes_over_code_and_is_an_image() {
        let mut c = chapter("list");
        c.shot = Some(Shot {
            show: "a.png".into(),
            caption: "the list, after".into(),
            area: Some([10.0, 20.0, 30.0, 5.0]),
        });
        let says = |c: &Chapter| check_chapters(&[chapter("why"), c.clone()], "", false);
        assert!(says(&c).unwrap_err().contains("over its code"));
        c.places = vec![serde_json::from_str(r#"{"path":"a.html"}"#).unwrap()];
        assert_eq!(says(&c), Ok(()));
        let mut wide = c.clone();
        wide.shot.as_mut().unwrap().area = Some([90.0, 0.0, 30.0, 5.0]);
        assert!(says(&wide).unwrap_err().contains("in percent"));
        c.show = Some("flow.html".into());
        assert!(says(&c).unwrap_err().contains("no other visual"));

        let cwd = std::env::temp_dir().join(format!("orchd-shot-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(cwd.join("a.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
        std::fs::write(cwd.join("login.png"), "<!doctype html>").unwrap();
        assert_eq!(image_in(&cwd, "a.png").unwrap(), "a.png");
        assert!(image_in(&cwd, "login.png")
            .unwrap_err()
            .contains("no image"));
        assert!(image_in(&cwd, "../a.png").unwrap_err().contains("leaves"));
        assert!(image_in(&cwd, "a.svg").unwrap_err().contains("not a png"));
        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// The first page is read before any code, so what makes it long is refused.
    #[test]
    fn the_intent_stays_one_short_page() {
        let says = |c: Chapter| check_chapters(&[c], "", false).unwrap_err();
        let choice = |detail: String| Choice {
            label: "five minutes".into(),
            detail,
        };
        let mut good = chapter("why");
        (good.before, good.now) = ("fetched each time".into(), "é".repeat(MAX_SIDE));
        good.choices = vec![choice("r".repeat(MAX_REASON)); MAX_CHOICES];
        assert_eq!(check_chapters(&[good.clone()], "", false), Ok(()));

        let mut long = good.clone();
        long.text = "w".repeat(MAX_LEAD + 1);
        assert!(says(long).contains("451 characters"));
        let mut many = good.clone();
        many.choices.push(choice(String::new()));
        assert!(says(many).contains("4 choices"));
        let mut half = good.clone();
        half.now.clear();
        assert!(says(half).contains("both or neither"));
        let mut two = good.clone();
        two.show = Some("a.html".into());
        assert!(says(two).contains("more than one of"));
        let mut tour = chapter("tour");
        tour.check.clear();
        let refused = check_chapters(&[chapter("why"), tour.clone()], "", false).unwrap_err();
        assert!(refused.contains("no `check`"), "{refused}");
        (tour.check, tour.text) = ("right?".into(), "w".repeat(MAX_STEP + 1));
        let refused = check_chapters(&[chapter("why"), tour], "", false).unwrap_err();
        assert!(refused.contains("281 characters"), "{refused}");
        let later = check_chapters(&[chapter("why"), good], "", false).unwrap_err();
        assert!(later.contains("those are the intent's"), "{later}");
    }

    /// A second round starts on its first open point, held to what a chapter is.
    #[test]
    fn a_second_round_has_no_intent() {
        let says = |c: Chapter| check_chapters(&[c], "", true).unwrap_err();
        assert_eq!(check_chapters(&[chapter("point")], "", true), Ok(()));
        let mut asks_nothing = chapter("point");
        asks_nothing.check.clear();
        assert!(says(asks_nothing).contains("no `check`"));
        let mut overview = chapter("point");
        (overview.before, overview.now) = ("a".into(), "b".into());
        assert!(says(overview).contains("those are the intent's"));
    }

    #[test]
    fn replies_alone_are_no_review_github_takes() {
        let mut b = reviewed();
        let _ = b
            .hear(Say::Finish {
                verdict: Verdict::Comment,
            })
            .unwrap();
        let mut d = draft("");
        d.replies = vec![Reply {
            to: "the thread about x".into(),
            comment_id: 1,
            body: "fixed in y".into(),
            resolve: true,
        }];
        assert!(b.set_draft(d.clone()).is_err());
        d.body = "all handled".into();
        assert_eq!(b.set_draft(d), Ok(()));
    }

    fn finding(n: u32, chapter: Option<usize>) -> Finding {
        Finding {
            n,
            chapter,
            critical: false,
            title: format!("finding {n}"),
            text: String::new(),
            at: String::new(),
            dropped: false,
            decided: false,
        }
    }

    fn question(id: &str) -> Question {
        let choice = |label: &str| Choice {
            label: label.into(),
            detail: String::new(),
        };
        Question {
            id: id.into(),
            title: "Inline or deep?".into(),
            body: String::new(),
            options: vec![choice("Inline"), choice("Deep")],
            recommended: Some(1),
            answer: None,
        }
    }

    fn at(head: &str) -> (String, String) {
        ("base".into(), head.into())
    }

    fn reviewed() -> Board {
        let mut b = Board::new(7);
        let chapters = vec![chapter("why"), chapter("core")];
        b.set_chapters(chapters, String::new(), Some(0), at("h1"));
        b.set_findings(vec![finding(1, Some(1)), finding(2, None)])
            .unwrap();
        b
    }

    fn draft(body: &str) -> Draft {
        Draft {
            body: body.into(),
            ..Draft::default()
        }
    }

    fn chat(text: &str) -> Say {
        Say::Chat {
            text: text.into(),
            page: 1,
            step: "look".into(),
        }
    }

    #[test]
    fn a_message_while_a_question_is_open_does_not_answer_it() {
        let mut b = reviewed();
        b.ask(question("q1")).unwrap();
        let told = b.hear(chat("Deep")).unwrap().unwrap();
        assert_eq!((told.0, told.1.as_str()), (CHAT, "chapter 1: core"));
        assert_eq!(b.summary().open, 1, "a message settled the question");
        assert!(b.chat[0].aside);
        b.say("it reads the callers too".into(), None, None)
            .unwrap();
        assert_eq!(
            (b.chat[1].page, b.chat[1].step.as_str()),
            (1, "look"),
            "the answer is where you asked"
        );

        let answer = || Say::Answer {
            id: "q1".into(),
            text: "Deep".into(),
        };
        assert_eq!(b.hear(answer()).unwrap().unwrap().0, ANSWER);
        assert_eq!(b.summary().open, 0);
        assert!(b.hear(answer()).is_err(), "answered twice");
        assert!(b.ask(question("q1")).is_err(), "an id asked twice");
        let _ = b.hear(chat("thanks")).unwrap();
        assert!(!b.chat[2].aside);
    }

    #[test]
    fn nothing_goes_out_without_a_post_on_the_draft_you_read() {
        let mut b = reviewed();
        assert!(b.set_draft(draft("x")).is_err(), "a draft with no verdict");
        let _ = b
            .hear(Say::Drop {
                n: 2,
                dropped: true,
            })
            .unwrap();
        let finish = |verdict| Say::Finish { verdict };
        let told = b.hear(finish(Verdict::Comment)).unwrap().unwrap();
        assert!(told.2.contains("Keep: 1. Dropped: 2."), "{}", told.2);
        b.set_draft(draft("first")).unwrap();
        let read = b.draft.as_ref().unwrap().rev;
        assert!(b.payload().is_err(), "handed out before Post");

        b.set_draft(draft("second")).unwrap();
        assert!(b.hear(Say::Post { rev: read }).is_err(), "an old draft");
        let rev = b.draft.as_ref().unwrap().rev;
        let _ = b.hear(Say::Post { rev }).unwrap();
        let out = b.payload().unwrap();
        assert_eq!(
            (&out["event"], &out["body"]),
            (&"COMMENT".into(), &"second".into())
        );
        assert_eq!(out["commit_id"], "h1");
        b.set_posted(String::new()).unwrap();
        assert!(b.payload().is_err(), "posted twice");
    }

    #[test]
    fn a_change_of_mind_or_of_the_pr_takes_the_draft_back() {
        let mut b = reviewed();
        let finish = |verdict| Say::Finish { verdict };
        let _ = b.hear(finish(Verdict::Approve)).unwrap();
        b.set_draft(draft("")).unwrap();
        let _ = b
            .hear(Say::Drop {
                n: 1,
                dropped: true,
            })
            .unwrap();
        assert_eq!((b.draft.clone(), b.verdict), (None, None));

        b.set_findings(vec![finding(1, Some(1)), finding(3, None)])
            .unwrap();
        let dropped: Vec<bool> = b.findings.iter().flatten().map(|f| f.dropped).collect();
        assert_eq!(dropped, [true, false], "a finding you dropped came back");
        let decided: Vec<bool> = b.findings.iter().flatten().map(|f| f.decided).collect();
        assert_eq!(decided, [true, false], "what you decided was asked again");

        let _ = b.hear(finish(Verdict::RequestChanges)).unwrap();
        assert!(b.set_draft(draft(" ")).is_err(), "GitHub wants a body here");
        b.set_draft(draft("why")).unwrap();
        b.set_chapters(vec![chapter("why")], String::new(), Some(0), at("h2"));
        assert_eq!((b.draft, b.findings), (None, None));
    }

    #[test]
    fn findings_wait_for_the_last_chapter_and_name_a_real_one() {
        let mut b = Board::new(7);
        b.set_chapters(vec![chapter("why")], String::new(), None, at("h1"));
        assert!(b.set_findings(Vec::new()).is_err());
        b.set_chapters(vec![chapter("why")], String::new(), Some(2), at("h1"));
        assert!(b.set_findings(vec![finding(1, Some(1))]).is_err());
        assert!(b
            .set_findings(vec![finding(1, None), finding(1, None)])
            .is_err());
        b.set_findings(Vec::new()).unwrap();
        assert!(b
            .hear(Say::Finish {
                verdict: Verdict::Approve
            })
            .is_ok());
    }
}
