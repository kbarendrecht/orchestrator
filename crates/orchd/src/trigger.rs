//! Automations: rules that start an agent when a pull request or a review changes, or
//! at a time.
//!
//! **Called `trigger` because `automation` is taken**: `PrAutomation` and
//! `with_automation` are the record of a running `fix-pr`. The page says
//! Automations.
//!
//! A rule has one or more triggers, conditions that must all hold, and one action.
//! This module decides and never starts: it is a function of two polls and of
//! [`Facts`], so all of it is testable without an agent. `crate::trigger_run` collects
//! the facts and starts the session.
//!
//! An event is the difference between two *successful* polls. What was last seen is
//! kept on disk, so a change that happened while the app was closed is an event at
//! the next poll, and a restart does not turn every open PR into a new one.
//!
//! The clock ([`Store::saw_clock`]) and the tracker ([`Store::saw_stories`]) are the
//! other sources. What an event is about differs per [`Source`], so a rule listens to
//! one of them.
//!
//! **A condition that does not hold ends the event**: the rule does not start for it
//! later, and the run says which condition it was. Two things wait. A story, because
//! thirty can arrive in one minute and a rule works on them one at a time. And a review
//! for [`Kind::ReviewWaiting`], which is not a change but the queue as it is, looked at
//! after every poll ([`Store::next_review`]).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use crate::agent::{Agent, Launch};
use crate::forge::{Checks, Pr, PrOutcome};
use crate::model::{Pass, Session, State, TurnReason};
use crate::proc::LocalTime;
use crate::reviews::Review;
use crate::tracker::{List, Owner, Story};
use crate::trigger_date;
use crate::usage::Reading;

/// The most rules a checkout holds. They and their runs ride in every snapshot.
const MAX_RULES: usize = 50;
/// The most triggers, and the most conditions, in one rule.
const MAX_PARTS: usize = 20;
/// The longest prompt a rule may type, the bound `queue::MAX_TEXT` has.
const MAX_PROMPT: usize = 8 * 1024;
/// The longest of every other text in a rule.
const MAX_FIELD: usize = 200;
/// How many runs are kept for a rule.
const MAX_RUNS: usize = 20;
/// How many PRs that left the list are remembered, so one the search dropped for a
/// poll does not come back as new.
const MAX_GONE: usize = 500;

/// How many failed tries a rule on red checks makes when it does not say.
const TRIES: u32 = 3;
/// How many reviews may wait before a rule on them starts, when it does not say.
const PILE: u32 = 3;
/// How often a rule starts for one PR or one story in a day. Not a setting: it is there
/// for the loop nobody meant, a rule and a bot that answer each other.
const MAX_A_DAY: u32 = 10;

/// How many stories wait for their turn at one rule.
const MAX_WAITING: usize = 100;
/// How many epics and states a checkout watches. Each is a request a minute.
const MAX_LISTS: usize = 30;

/// How many minutes late a time may start when nobody watched the clock: a restart of
/// the app over eight o'clock is not a morning missed.
const LATE: u16 = 2;

/// What a rule listens for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "TriggerKind")
)]
pub enum Kind {
    /// A PR of yours, or one assigned to you, is on the list for the first time, or
    /// stopped being a draft.
    #[serde(rename = "pr.opened")]
    PrOpened,
    /// The checks failed on a commit they had not failed on before.
    #[serde(rename = "pr.checks_red")]
    PrChecksRed,
    /// `Pr::needs_you` went from no to yes.
    #[serde(rename = "pr.needs_you")]
    PrNeedsYou,
    #[serde(rename = "pr.conflict")]
    PrConflict,
    /// Only a PR with a worktree or a session here: those are the ones the poller
    /// asks the forge about once they leave the open list.
    #[serde(rename = "pr.merged")]
    PrMerged,
    /// One that a PR of yours is built on merged, directly or further down. The event is
    /// about yours, once for each.
    #[serde(rename = "pr.parent_merged")]
    PrParentMerged,
    #[serde(rename = "review.requested")]
    ReviewRequested,
    /// More reviews wait on you than a number, and from then on until none does. **The
    /// one that is not a change**: it looks at the queue as it is, so it also starts for
    /// what was there before the rule, and it keeps only a few open at once.
    #[serde(rename = "review.waiting")]
    ReviewWaiting,
    /// At one time of the day.
    #[serde(rename = "clock.at")]
    ClockAt,
    /// Every few hours between two times of the day.
    #[serde(rename = "clock.every")]
    ClockEvery,
    /// On a day of the month.
    #[serde(rename = "clock.month")]
    ClockMonth,
    /// On one date.
    #[serde(rename = "clock.once")]
    ClockOnce,
    /// The session limit of Claude starts again, by what a session here last said.
    #[serde(rename = "clock.limit")]
    ClockLimit,
    /// A story is in the epic that was not in it a minute ago.
    #[serde(rename = "story.added")]
    StoryAdded,
    #[serde(rename = "story.assigned")]
    StoryAssigned,
    #[serde(rename = "story.state")]
    StoryState,
    /// The open stories in an epic went over a number. **The one that takes a batch**:
    /// one run for all of them, where the others start one for each story.
    #[serde(rename = "epic.over")]
    EpicOver,
}

/// What an event is about, which decides the variables, the conditions, the skills and
/// the places a rule has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Prs,
    Clock,
    Stories,
    Epic,
}

impl Source {
    /// The variables its events have a value for.
    fn variables(self) -> &'static [&'static str] {
        match self {
            Source::Prs => &["{pr}"],
            Source::Clock => &[],
            Source::Stories => &["{story}"],
            Source::Epic => &["{epic}", "{stories}"],
        }
    }
}

impl Kind {
    pub fn source(self) -> Source {
        match self {
            Kind::ClockAt
            | Kind::ClockEvery
            | Kind::ClockMonth
            | Kind::ClockOnce
            | Kind::ClockLimit => Source::Clock,
            Kind::StoryAdded | Kind::StoryAssigned | Kind::StoryState => Source::Stories,
            Kind::EpicOver => Source::Epic,
            _ => Source::Prs,
        }
    }

    /// Whether it is about a review that is asked of you, and not about a PR of yours.
    fn is_review(self) -> bool {
        matches!(self, Kind::ReviewRequested | Kind::ReviewWaiting)
    }

    pub fn is_clock(self) -> bool {
        self.source() == Source::Clock
    }
}

/// The epic or the state a trigger watches. The name is for the page, which cannot ask
/// the tracker for each rule it draws.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleWatch")
)]
pub struct Watch {
    pub id: String,
    pub name: String,
    /// For [`Kind::EpicOver`]: more open stories than this.
    #[serde(default)]
    pub over: u32,
}

/// When a clock trigger starts, on the clock of this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleSchedule")
)]
pub struct Schedule {
    /// From Monday to Sunday.
    pub days: [bool; 7],
    /// `HH:MM`: the time, or the first of them.
    pub from: String,
    /// The last time a [`Kind::ClockEvery`] may start.
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub hours: u16,
    /// For the kinds with days: every so many weeks, counted from the week `date` is in.
    #[serde(default = "every_week")]
    pub weeks: u8,
    /// `2026-12-25`: the day of a [`Kind::ClockOnce`], or the start of the count above.
    #[serde(default)]
    pub date: String,
    /// The day of a [`Kind::ClockMonth`]; 0 is the last workday.
    #[serde(default)]
    pub month_day: u8,
}

fn every_week() -> u8 {
    1
}

impl Schedule {
    /// The minutes of the day `kind` starts at, or why there are none.
    fn minutes(&self, kind: Kind) -> Result<Vec<u16>, String> {
        let at = |s: &str| minute(s).ok_or("a time looks like 08:00".to_string());
        let has_days = !matches!(kind, Kind::ClockMonth | Kind::ClockOnce);
        if has_days && !self.days.contains(&true) {
            return Err("choose a day".into());
        }
        if has_days && !(1..=4).contains(&self.weeks) {
            return Err("a rule starts every 1 to 4 weeks".into());
        }
        let needs_date = kind == Kind::ClockOnce || (has_days && self.weeks > 1);
        if needs_date && trigger_date::parse(&self.date).is_none() {
            return Err("a date looks like 2026-12-25".into());
        }
        if self.month_day > 31 {
            return Err("a month has at most 31 days".into());
        }
        // Its times are Claude's.
        if kind == Kind::ClockLimit {
            return Ok(Vec::new());
        }
        let from = at(&self.from)?;
        if kind != Kind::ClockEvery {
            return Ok(vec![from]);
        }
        let to = at(&self.to)?;
        if !(1..=12).contains(&self.hours) {
            return Err("there are 1 to 12 hours between two starts".into());
        }
        if to <= from {
            return Err("the last time is later than the first".into());
        }
        Ok((from..=to).step_by(usize::from(self.hours) * 60).collect())
    }

    /// Whether `now` is on a day `kind` starts on.
    fn on_day(&self, kind: Kind, now: LocalTime) -> bool {
        match kind {
            Kind::ClockMonth => trigger_date::is_nth(now.day, now.weekday, self.month_day),
            Kind::ClockOnce => trigger_date::parse(&self.date) == Some(now.day),
            _ => {
                // `weekday` counts from Sunday, as the C library does.
                let today = usize::from((now.weekday + 6) % 7);
                let counted = trigger_date::parse(&self.date).map_or(0, trigger_date::week);
                let weeks = i64::from(self.weeks.max(1));
                self.days.get(today) == Some(&true)
                    && (trigger_date::week(now.day) - counted).rem_euclid(weeks) == 0
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleTrigger")
)]
pub struct Trigger {
    #[serde(rename = "type")]
    pub kind: Kind,
    /// The branch the PR wants to merge into; unset is any.
    #[serde(default)]
    pub base: Option<String>,
    /// Set on the clock kinds and only there.
    #[serde(default)]
    pub clock: Option<Schedule>,
    /// Set on the kinds that watch an epic or a state, and only there.
    #[serde(default)]
    pub watch: Option<Watch>,
    /// For [`Kind::PrChecksRed`]: give up after this many commits in a row that stayed
    /// red. **The one trigger that can repeat without its problem ever being gone**: a
    /// conflict or an open thread has to be solved before it is news again.
    #[serde(default)]
    pub tries: Option<u32>,
    /// For [`Kind::PrParentMerged`]: a PR named after this text in the description is
    /// one it is built on. For stacks whose PRs all want to merge into the same branch,
    /// where only the description says it.
    #[serde(default)]
    pub parent_text: Option<String>,
    /// For [`Kind::ReviewWaiting`]: more reviews than this. 0 starts for the first one.
    #[serde(default)]
    pub over: Option<u32>,
    #[serde(default)]
    pub off: bool,
}

impl Trigger {
    fn parent_text(&self) -> Option<&str> {
        let text = self.parent_text.as_deref().map(str::trim);
        text.filter(|t| !t.is_empty())
    }

    /// What to ask the tracker for it.
    pub fn list(&self) -> Option<List> {
        let id = self.watch.as_ref().map(|w| w.id.clone());
        match self.kind {
            Kind::StoryAdded | Kind::EpicOver => id.map(List::Epic),
            Kind::StoryState => id.map(List::State),
            Kind::StoryAssigned => Some(List::Mine),
            _ => None,
        }
    }

    fn check(&self) -> Result<(), String> {
        if self.kind.is_clock() {
            let clock = self.clock.as_ref().ok_or("a clock trigger needs a time")?;
            clock.minutes(self.kind)?;
        }
        if self.tries.is_some_and(|n| !(1..=10).contains(&n)) {
            return Err("a rule gives up after 1 to 10 tries".into());
        }
        if self.parent_text().is_some_and(|t| t.len() > MAX_FIELD) {
            return Err(format!("the text is at most {MAX_FIELD} bytes"));
        }
        let what = match self.kind {
            Kind::StoryAdded | Kind::EpicOver => "epic",
            Kind::StoryState => "state",
            _ => return Ok(()),
        };
        let chosen = |w: &&Watch| {
            !w.id.is_empty() && w.id.len() <= MAX_FIELD && w.name.len() <= 2 * MAX_FIELD
        };
        if self.watch.as_ref().filter(chosen).is_none() {
            return Err(format!("choose the {what} of the trigger"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleCompare")
)]
pub enum Compare {
    Less,
    More,
}

impl Compare {
    fn holds(self, is: u64, than: u64) -> bool {
        match self {
            Compare::Less => is < than,
            Compare::More => is > than,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleDays")
)]
pub enum Days {
    Weekday,
    Weekend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleChecks")
)]
pub enum CheckState {
    Green,
    Red,
    Running,
}

/// What must be true. The name before the dot says what it can be asked of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleTest")
)]
pub enum Test {
    #[serde(rename = "usage.claude")]
    UsageClaude { is: Compare, percent: u8 },
    #[serde(rename = "usage.codex")]
    UsageCodex { is: Compare, percent: u8 },
    /// No session of yours is open for this PR, awake or asleep.
    #[serde(rename = "session.none")]
    SessionNone,
    #[serde(rename = "agents.working")]
    AgentsWorking { below: u32 },
    #[serde(rename = "main.free")]
    MainFree,
    #[serde(rename = "me.away")]
    Away { minutes: u32 },
    /// `HH:MM`, and across midnight when `to` is the earlier.
    #[serde(rename = "clock.time")]
    Time { from: String, to: String },
    #[serde(rename = "clock.day")]
    Day { is: Days },
    #[serde(rename = "pr.draft")]
    Draft { is: bool },
    #[serde(rename = "pr.checks")]
    Checks { is: CheckState },
    #[serde(rename = "pr.threads")]
    Threads { is: Compare, count: u32 },
    #[serde(rename = "pr.changes_requested")]
    ChangesRequested { is: bool },
    #[serde(rename = "pr.stacked")]
    Stacked { is: bool },
    #[serde(rename = "pr.branch")]
    Branch { is: bool, prefix: String },
    /// Of your own PR, and of one you are asked to review.
    #[serde(rename = "pr.label")]
    Label { is: bool, label: String },
    #[serde(rename = "review.size")]
    Size { is: Compare, files: u32 },
    #[serde(rename = "review.author")]
    Author { is: bool, login: String },
    #[serde(rename = "review.age")]
    Age { hours: u32 },
    #[serde(rename = "review.again")]
    Again { is: bool },
    #[serde(rename = "story.type")]
    StoryType { is: bool, kind: String },
    #[serde(rename = "story.label")]
    StoryLabel { is: bool, label: String },
    #[serde(rename = "story.owner")]
    StoryOwner { is: Owner },
    #[serde(rename = "story.epic")]
    StoryEpic { is: bool, watch: Watch },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleCondition")
)]
pub struct Condition {
    #[serde(flatten)]
    pub test: Test,
    #[serde(default)]
    pub off: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RulePlace")
)]
pub enum Place {
    /// The worktree of the PR's branch, a detached one for a review, or the one that has
    /// the story's name.
    #[default]
    OwnWorktree,
    NewWorktree,
    Main,
}

/// Labels a rule changes on a pull request, without an agent. With both it is a swap,
/// which happens only where `remove` is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleLabels")
)]
pub struct Labels {
    #[serde(default)]
    remove: String,
    #[serde(default)]
    add: String,
}

impl Labels {
    pub fn remove(&self) -> Option<&str> {
        Some(self.remove.trim()).filter(|l| !l.is_empty())
    }

    pub fn add(&self) -> Option<&str> {
        Some(self.add.trim()).filter(|l| !l.is_empty())
    }

    /// Why there is nothing to change on `s`.
    pub fn refusal(&self, s: &Subject) -> Option<String> {
        let Some(has) = s.labels() else {
            return Some("its labels are not known".into());
        };
        match (self.remove(), self.add()) {
            (Some(l), _) if !labelled(has, l) => Some(format!("it does not have the label {l}")),
            (None, Some(l)) if labelled(has, l) => Some(format!("it has the label {l}")),
            _ => None,
        }
    }

    /// `all` after the change.
    pub fn applied(&self, all: &[String]) -> Vec<String> {
        let stays = |l: &&String| !self.remove().is_some_and(|r| r.eq_ignore_ascii_case(l));
        let mut out: Vec<String> = all.iter().filter(stays).cloned().collect();
        out.extend(self.add().filter(|l| !labelled(&out, l)).map(String::from));
        out
    }

    /// What was done, for the run.
    pub fn done(&self) -> String {
        match (self.remove(), self.add()) {
            (Some(r), Some(a)) => format!("Changed the label {r} to {a}"),
            (Some(r), None) => format!("Removed the label {r}"),
            (None, a) => format!("Added the label {}", a.unwrap_or_default()),
        }
    }

    fn check(&self, when: &[Trigger]) -> Result<(), String> {
        let (remove, add) = (self.remove(), self.add());
        if remove.is_none() && add.is_none() {
            return Err("the action needs a label".into());
        }
        if remove == add || self.remove.len().max(self.add.len()) > MAX_FIELD {
            return Err("the action needs two different labels".into());
        }
        // One that merged has left the poll, which is what says its labels.
        if when
            .iter()
            .any(|t| t.kind.source() != Source::Prs || t.kind == Kind::PrMerged)
        {
            return Err("only an open pull request has labels to change".into());
        }
        Ok(())
    }
}

/// The one thing a rule does: a skill with its arguments, a prompt, or a change of labels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleAction")
)]
pub struct Action {
    pub agent: Agent,
    /// Of a session this rule starts; unset is the agent's own default. One that is
    /// there already keeps what it runs on.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// The name as typed after the slash, `orchd:fix-pr`. `None` is a prompt.
    #[serde(default)]
    pub skill: Option<String>,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default, rename = "in")]
    pub place: Place,
    /// Set for a rule that changes labels, and then nothing above says anything.
    #[serde(default)]
    pub labels: Option<Labels>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "Rule")
)]
pub struct Rule {
    pub id: Uuid,
    pub name: String,
    pub on: bool,
    pub when: Vec<Trigger>,
    #[serde(default, rename = "if")]
    pub conditions: Vec<Condition>,
    #[serde(rename = "do")]
    pub action: Action,
}

/// `automations.json`: the rules, apart from `config.json` so a mistake in one
/// never costs the config.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "Rules")
)]
pub struct Rules {
    /// Goes up with every save. A save names the one it was made from, so two
    /// windows cannot overwrite each other without a word.
    #[serde(default)]
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub revision: u64,
    #[serde(default, deserialize_with = "rules_of_any_age")]
    pub rules: Vec<Rule>,
}

/// A rule once had `at_most`, for all its triggers. Red checks are where it did
/// something, so that is where the number goes.
fn rules_of_any_age<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Rule>, D::Error> {
    let mut all = Vec::<serde_json::Value>::deserialize(d)?;
    for rule in &mut all {
        let Some(most) = rule.get("at_most").cloned() else {
            continue;
        };
        let when = rule.get_mut("when").and_then(|w| w.as_array_mut());
        for t in when.into_iter().flatten().filter_map(|t| t.as_object_mut()) {
            let red = t.get("type").is_some_and(|k| k == "pr.checks_red");
            if red && t.get("tries").is_none_or(serde_json::Value::is_null) {
                t.insert("tries".into(), most.clone());
            }
        }
    }
    all.into_iter()
        .map(|r| serde_json::from_value(r).map_err(serde::de::Error::custom))
        .collect()
}

/// What became of one event for one rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outcome {
    /// Something did not hold.
    Skipped { why: String },
    /// Done by the app itself, so there is no session.
    Done { what: String },
    /// It should have started and could not.
    Failed { why: String },
    /// Its turn has not come: the rule still works on another.
    Waiting { on: Kind },
    Started {
        session: Uuid,
        attempt: u32,
        /// Whether red checks started it, so green ones are its result.
        #[serde(default)]
        red: bool,
        #[serde(default)]
        green: bool,
    },
}

/// What the tracker said an event is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Tracked {
    Story(Story),
    Epic {
        id: String,
        name: String,
        /// The ids of its open stories.
        stories: Vec<String>,
    },
}

impl Tracked {
    pub fn epic(watch: &Watch, stories: &[Story]) -> Self {
        Tracked::Epic {
            id: watch.id.clone(),
            name: watch.name.clone(),
            stories: open_ones(stories).map(|s| s.id.clone()).collect(),
        }
    }

    /// How the page names it.
    fn label(&self) -> &str {
        match self {
            Tracked::Story(s) => &s.key,
            Tracked::Epic { name, .. } => name,
        }
    }

    fn same(&self, other: &Tracked) -> bool {
        match (self, other) {
            (Tracked::Story(a), Tracked::Story(b)) => a.key == b.key,
            (Tracked::Epic { id: a, .. }, Tracked::Epic { id: b, .. }) => a == b,
            _ => false,
        }
    }
}

fn open_ones(stories: &[Story]) -> impl Iterator<Item = &Story> {
    stories.iter().filter(|s| !s.done)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: Uuid,
    pub at_ms: u64,
    /// The PR, for a rule that listens to those.
    pub number: Option<u64>,
    #[serde(default)]
    pub tracked: Option<Tracked>,
    pub outcome: Outcome,
}

impl Run {
    /// Whether it is about what a rule on `source` listens to: the triggers of a rule
    /// can change after a run.
    fn fits(&self, source: Source) -> bool {
        match source {
            Source::Prs => self.number.is_some(),
            Source::Clock => self.number.is_none() && self.tracked.is_none(),
            Source::Stories => matches!(self.tracked, Some(Tracked::Story(_))),
            Source::Epic => matches!(self.tracked, Some(Tracked::Epic { .. })),
        }
    }
}

/// What the last good poll said about one PR.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct SeenPr {
    /// The commit the checks last failed on. Kept while they run again, so a rerun
    /// that fails on the same commit is not news; cleared once they pass.
    red: Option<String>,
    needs_you: bool,
    conflict: bool,
    draft: bool,
    /// Kept for the merge, when the PR has left the poll that says them.
    base: String,
    head: String,
    /// The PRs it is built on.
    #[serde(default)]
    under: BTreeMap<u64, Link>,
    /// The ones its description still names that ended. Without them each poll would
    /// ask what became of those.
    #[serde(default)]
    ended: BTreeSet<u64>,
}

/// How one PR is known to be built on another.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Link {
    /// The [`Trigger::parent_text`]s that found it, and [`BY_BRANCH`].
    by: BTreeSet<String>,
    /// It was open at some moment since the link is known. One that merged before that
    /// is no news.
    was_open: bool,
}

/// In [`Link::by`]: git or the base branch says it, which holds for every rule.
const BY_BRANCH: &str = "";

/// What the last good look said about one list of the tracker.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct SeenList {
    /// The stories in it. For a state with the moment they came, so one that leaves and
    /// comes back is news.
    marks: BTreeSet<String>,
    open: usize,
}

/// `automation-state.json`: what was seen, how often each rule ran and how it went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Store {
    /// `None` until the first good poll, which is the baseline and fires nothing.
    #[serde(default)]
    prs: Option<BTreeMap<u64, SeenPr>>,
    /// By number, whether the row asked for a re-review.
    #[serde(default)]
    reviews: Option<BTreeMap<u64, bool>>,
    /// Starts on red checks per rule and [`Fire::key`], held against [`Trigger::tries`].
    #[serde(default)]
    counts: BTreeMap<Uuid, BTreeMap<String, u32>>,
    /// Every start per rule and key, with the day it is counted for ([`Facts::today`]),
    /// held against [`MAX_A_DAY`].
    #[serde(default)]
    daily: BTreeMap<Uuid, BTreeMap<String, (u64, u32)>>,
    /// Newest first, per rule.
    #[serde(default)]
    pub runs: BTreeMap<Uuid, Vec<Run>>,
    /// What a Claude Code session here last said about its limit. Kept, because no
    /// file of Claude Code's says it after a restart.
    #[serde(default)]
    pub claude: Option<Reading>,
    /// Sessions a rule started that somebody typed into since. Theirs, so a rule
    /// leaves them alone.
    #[serde(default)]
    pub taken: BTreeSet<Uuid>,
    /// Per rule on the clock, the last [`slot`] that is dealt with.
    #[serde(default)]
    clock: BTreeMap<Uuid, u64>,
    /// By [`List::key`]. One that is not here was never looked at, and its first look
    /// starts nothing.
    #[serde(default)]
    lists: BTreeMap<String, SeenList>,
    /// The reviews that had a session since they were last asked of you. One you closed
    /// without a word does not come back by itself.
    #[serde(default)]
    begun: BTreeSet<u64>,
    /// The rules that saw more reviews than their number, and go on until none waits.
    #[serde(default)]
    piles: BTreeSet<Uuid>,
    /// Why a rule leaves waiting reviews alone, and since when. Found again at the next
    /// poll, so not kept.
    #[serde(skip)]
    held: BTreeMap<Uuid, (u64, String)>,
}

/// One review in the queue, and what is here for it.
#[derive(Debug, Clone, Copy)]
pub struct QueueRow<'a> {
    pub review: &'a Review,
    /// Not waiting on its author.
    pub ready: bool,
    /// Yours to review, as [`is_yours`] says.
    pub yours: bool,
    /// A session is open in its review worktree.
    pub open: bool,
    /// A session of any kind is open about it.
    pub touched: bool,
}

/// Whether a review is yours to do. `every` is
/// [`crate::config::ReviewsSource::every_row_waits`]: a queue somebody chose also holds
/// reviews that nobody asked you for.
///
/// One you did is done until you are asked again, also when new commits bring it back.
pub fn is_yours(r: &Review, every: bool) -> bool {
    match r.asks_you {
        Some(true) => true,
        Some(false) if !every => false,
        _ => !r.reviewed || r.needs_re_review,
    }
}

/// A minute of a day as one number that only goes up.
fn slot(day: u32, minute: u16) -> u64 {
    u64::from(day) * 10_000 + u64::from(minute)
}

/// The PR or review an event is about, with what a condition can ask of it.
#[derive(Debug, Clone)]
pub struct Subject {
    pub number: u64,
    pub head: Option<String>,
    base: Option<String>,
    stacked: bool,
    pr: Option<Pr>,
    review: Option<Review>,
}

impl Subject {
    pub fn of_pr(p: &Pr, all: &[Pr]) -> Self {
        Subject {
            number: p.number,
            head: Some(p.head_ref.clone()),
            base: Some(p.base_ref.clone()),
            stacked: all.iter().any(|q| q.children.contains(&p.number)),
            pr: Some(p.clone()),
            review: None,
        }
    }

    pub fn of_review(r: &Review) -> Self {
        Subject {
            number: r.number,
            head: None,
            base: r.base_ref.clone(),
            stacked: false,
            pr: None,
            review: Some(r.clone()),
        }
    }

    /// `None` for a PR that merged: it has left the poll.
    fn labels(&self) -> Option<&[String]> {
        let of_pr = self.pr.as_ref().map(|p| &p.labels);
        let all = of_pr.or(self.review.as_ref().map(|r| &r.labels))?;
        Some(all)
    }

    pub fn is_review(&self) -> bool {
        self.review.is_some()
    }
}

/// One rule that one event matched.
#[derive(Debug, Clone)]
pub struct Fire {
    pub rule: Uuid,
    pub on: Kind,
    /// The PR or review, for a rule that listens to those.
    pub subject: Option<Subject>,
    pub tracked: Option<Tracked>,
    /// The run that waited for this turn.
    pub waited: Option<Uuid>,
}

impl Fire {
    /// What the starts are counted for. The clock and an epic have nothing to count:
    /// each of their events is a new one.
    pub fn key(&self) -> Option<String> {
        match (&self.subject, &self.tracked) {
            (Some(s), _) => Some(s.number.to_string()),
            (_, Some(Tracked::Story(s))) => Some(s.key.clone()),
            _ => None,
        }
    }
}

/// Everything a condition can ask that is not about the PR, read once per event.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// Percent used, `None` when no agent ever said.
    pub claude: Option<u8>,
    pub codex: Option<u8>,
    /// The story, when the event is about one.
    pub story: Option<Story>,
    /// Whether a session of yours is open for it, asleep or not.
    pub open: bool,
    pub working: usize,
    pub main_free: bool,
    pub away_minutes: u64,
    /// Day of the week, Sunday 0, and minute of the day.
    pub clock: Option<(u8, u16)>,
    /// A number that is another one each day.
    pub today: u64,
}

fn minute(hhmm: &str) -> Option<u16> {
    let (h, m) = hhmm.split_once(':')?;
    let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn plural(n: u64, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// As GitHub and Shortcut compare them.
fn labelled(all: &[String], label: &str) -> bool {
    all.iter().any(|l| l.eq_ignore_ascii_case(label.trim()))
}

impl Test {
    /// Whether this can be asked of what `kind` is about.
    fn fits(&self, kind: Kind) -> bool {
        let source = kind.source();
        match self {
            Test::SessionNone => matches!(source, Source::Prs | Source::Stories),
            Test::StoryType { .. }
            | Test::StoryLabel { .. }
            | Test::StoryOwner { .. }
            | Test::StoryEpic { .. } => source == Source::Stories,
            Test::Draft { .. }
            | Test::Checks { .. }
            | Test::Threads { .. }
            | Test::ChangesRequested { .. }
            | Test::Stacked { .. }
            | Test::Branch { .. } => !kind.is_review() && source == Source::Prs,
            Test::Label { .. } => source == Source::Prs,
            Test::Size { .. } | Test::Author { .. } | Test::Age { .. } | Test::Again { .. } => {
                kind.is_review()
            }
            _ => true,
        }
    }

    /// Whether the answer differs from one review to the next, so one it refuses is
    /// passed over where another condition holds the whole rule.
    fn of_one_review(&self) -> bool {
        matches!(
            self,
            Test::SessionNone
                | Test::Label { .. }
                | Test::Size { .. }
                | Test::Author { .. }
                | Test::Age { .. }
                | Test::Again { .. }
        )
    }

    /// Why this does not hold, or `None` when it does. **What nobody knows does not
    /// hold**: a rule that asked for less than 80% must not start on a guess.
    fn refusal(&self, f: &Facts, s: Option<&Subject>) -> Option<String> {
        let unless = |holds: bool, why: String| (!holds).then_some(why);
        let usage = |name: &str, is: Compare, percent: u8, used: Option<u8>| match used {
            None => Some(format!("{name} usage is not known")),
            Some(u) => unless(is.holds(u.into(), percent.into()), format!("{name} {u}%")),
        };
        match self {
            Test::UsageClaude { is, percent } => return usage("Claude", *is, *percent, f.claude),
            Test::UsageCodex { is, percent } => return usage("Codex", *is, *percent, f.codex),
            Test::SessionNone => return unless(!f.open, "a session is open".into()),
            Test::AgentsWorking { below } => {
                let n = f.working as u64;
                let verb = if n == 1 { "works" } else { "work" };
                return unless(
                    n < u64::from(*below),
                    format!("{} {verb}", plural(n, "agent")),
                );
            }
            Test::MainFree => return unless(f.main_free, "main is in use".into()),
            Test::Away { minutes } => {
                return unless(f.away_minutes >= u64::from(*minutes), "you are here".into())
            }
            Test::Time { from, to } => {
                let (Some((_, now)), Some(a), Some(b)) = (f.clock, minute(from), minute(to)) else {
                    return Some("the time is not known".into());
                };
                let inside = if a <= b {
                    a <= now && now < b
                } else {
                    now >= a || now < b
                };
                return unless(inside, format!("it is {:02}:{:02}", now / 60, now % 60));
            }
            Test::Day { is } => {
                let Some((day, _)) = f.clock else {
                    return Some("the day is not known".into());
                };
                let weekend = day == 0 || day == 6;
                let why = if weekend {
                    "it is the weekend"
                } else {
                    "it is a weekday"
                };
                return unless(weekend == (*is == Days::Weekend), why.into());
            }
            Test::StoryType { .. }
            | Test::StoryLabel { .. }
            | Test::StoryOwner { .. }
            | Test::StoryEpic { .. } => {
                return match &f.story {
                    None => Some("there is no story".into()),
                    Some(story) => self.refuses_story(story),
                }
            }
            _ => {}
        }
        let Some(s) = s else {
            return Some("there is no pull request".into());
        };
        if let Test::Branch { is, prefix } = self {
            let Some(head) = &s.head else {
                return Some("the branch is not known".into());
            };
            return unless(
                head.starts_with(prefix.as_str()) == *is,
                format!("the branch is {head}"),
            );
        }
        if let Test::Label { is, label } = self {
            let Some(all) = s.labels() else {
                return Some("its labels are not known".into());
            };
            let has = labelled(all, label);
            let verb = if has { "has" } else { "does not have" };
            return unless(has == *is, format!("it {verb} the label {label}"));
        }
        if let Some(r) = &s.review {
            return match self {
                Test::Size { is, files } => match r.size {
                    None => Some("the number of files is not known".into()),
                    Some(n) => unless(
                        is.holds(n.into(), (*files).into()),
                        plural(n.into(), "file"),
                    ),
                },
                Test::Author { is, login } => unless(
                    r.author.eq_ignore_ascii_case(login) == *is,
                    format!("the author is {}", r.author),
                ),
                Test::Age { hours } => unless(
                    r.age_hours > f64::from(*hours),
                    format!("open for {}", plural(r.age_hours as u64, "hour")),
                ),
                Test::Again { is } => {
                    let why = if r.needs_re_review {
                        "you reviewed it before"
                    } else {
                        "you did not review it before"
                    };
                    unless(r.needs_re_review == *is, why.into())
                }
                _ => Some("a review does not say this".into()),
            };
        }
        let Some(p) = &s.pr else {
            return Some("the pull request is no longer open".into());
        };
        match self {
            Test::Draft { is } => {
                let why = if p.is_draft {
                    "it is a draft"
                } else {
                    "it is not a draft"
                };
                unless(p.is_draft == *is, why.into())
            }
            Test::Checks { is } => {
                let (now, say) = match p.checks {
                    Checks::Passing => (Some(CheckState::Green), "the checks are green"),
                    Checks::Failing => (Some(CheckState::Red), "the checks are red"),
                    Checks::Pending => (Some(CheckState::Running), "the checks still run"),
                    Checks::Unknown => (None, "the checks are not known"),
                };
                unless(now == Some(*is), say.into())
            }
            Test::Threads { is, count } => unless(
                is.holds(p.unresolved.into(), (*count).into()),
                plural(p.unresolved.into(), "open thread"),
            ),
            Test::ChangesRequested { is } => {
                let why = if p.changes_requested {
                    "a reviewer asks for changes"
                } else {
                    "no reviewer asks for changes"
                };
                unless(p.changes_requested == *is, why.into())
            }
            Test::Stacked { is } => {
                let why = if s.stacked {
                    "it is part of a stack"
                } else {
                    "it is not part of a stack"
                };
                unless(s.stacked == *is, why.into())
            }
            _ => Some("a pull request does not say this".into()),
        }
    }

    fn refuses_story(&self, s: &Story) -> Option<String> {
        let (holds, why) = match self {
            Test::StoryType { is, kind } => (
                s.kind.eq_ignore_ascii_case(kind) == *is,
                format!("the story is a {}", s.kind),
            ),
            Test::StoryLabel { is, label } => {
                let has = labelled(&s.labels, label);
                let verb = if has { "has" } else { "does not have" };
                (has == *is, format!("the story {verb} the label {label}"))
            }
            Test::StoryOwner { is } => {
                let why = match s.owner {
                    Owner::Me => "the story is yours",
                    Owner::Nobody => "nobody owns the story",
                    Owner::Other => "somebody else owns the story",
                };
                (s.owner == *is, why.into())
            }
            Test::StoryEpic { is, watch } => {
                let inside = s.epic.as_deref() == Some(&watch.id);
                let verb = if inside { "is" } else { "is not" };
                (inside == *is, format!("the story {verb} in {}", watch.name))
            }
            _ => return Some("a story does not say this".into()),
        };
        (!holds).then_some(why)
    }

    fn check(&self) -> Result<(), String> {
        let short = |s: &str| !s.trim().is_empty() && s.len() <= MAX_FIELD;
        match self {
            Test::UsageClaude { percent, .. } | Test::UsageCodex { percent, .. } => {
                if *percent == 0 || *percent > 100 {
                    return Err("a percentage is between 1 and 100".into());
                }
            }
            Test::Time { from, to } => {
                if minute(from).is_none() || minute(to).is_none() {
                    return Err("a time looks like 18:00".into());
                }
                if from == to {
                    return Err("the two times are the same".into());
                }
            }
            Test::Branch { prefix, .. } if !short(prefix) => {
                return Err("the branch name condition needs a text".into())
            }
            Test::Author { login, .. } if !short(login) => {
                return Err("the author condition needs a login".into())
            }
            Test::StoryType { kind, .. } if !short(kind) => {
                return Err("the story type condition needs a type".into())
            }
            Test::Label { label, .. } | Test::StoryLabel { label, .. } if !short(label) => {
                return Err("the label condition needs a label".into())
            }
            Test::StoryEpic { watch, .. } if !short(&watch.id) => {
                return Err("choose the epic of the condition".into())
            }
            Test::AgentsWorking { below: 0 } => return Err("fewer than 0 agents never work".into()),
            _ => {}
        }
        Ok(())
    }
}

/// The daemon's own skills a rule may run.
pub const BUILT_IN: [&str; 4] = [
    Pass::FIX_PR,
    Pass::HANDLE_REVIEW,
    Pass::REVIEW,
    crate::skills::WALKTHROUGH_NAME,
];

impl Action {
    /// The built-in skill this runs, without its namespace.
    pub fn built_in(&self) -> Option<&str> {
        self.skill.as_deref()?.strip_prefix("orchd:")
    }

    /// Whether it amends and pushes the PR's own branch.
    pub fn rewrites(&self) -> bool {
        matches!(self.built_in(), Some(Pass::FIX_PR | Pass::HANDLE_REVIEW))
    }

    /// Whether it is a review on its own Review tab.
    pub fn walks(&self) -> bool {
        self.built_in() == Some(crate::skills::WALKTHROUGH_NAME)
    }

    /// Whether `agent` can run it. Codex has no slash commands and does not look in
    /// `.claude`; the daemon's own skills reach it as files
    /// (`skills::codex_instructions`).
    pub fn runs_on(&self, agent: Agent) -> bool {
        agent == Agent::Claude || self.skill.is_none() || self.built_in().is_some()
    }

    /// The model and effort of the session it starts.
    pub fn launch(&self) -> Launch {
        Launch {
            model: self.model.clone(),
            effort: self.effort.clone(),
        }
    }

    /// The first line of the session.
    ///
    /// **The number and never the title or the body.** Those are written by whoever
    /// opened the PR, and typed into a first turn they would read as your own
    /// instruction. The agent still reads them when it opens the PR, so this narrows
    /// that and does not close it. The same holds for a story and an epic, whose ids are
    /// the tracker's own.
    pub fn line(&self, agent: Agent, number: Option<u64>, about: Option<&Tracked>) -> String {
        let fill = |s: &str| {
            let s = s.trim();
            match (number, about) {
                (Some(n), _) => s.replace("{pr}", &n.to_string()),
                (_, Some(Tracked::Story(story))) => s.replace("{story}", &story.id),
                (_, Some(Tracked::Epic { id, stories, .. })) => s
                    .replace("{epic}", id)
                    .replace("{stories}", &stories.join(", ")),
                _ => s.to_string(),
            }
        };
        let Some(skill) = &self.skill else {
            return fill(&self.prompt);
        };
        let args = fill(&self.args);
        if let Some(own) = self.built_in() {
            return agent.skill_line(own, &args);
        }
        format!("/{skill} {args}").trim_end().to_string()
    }

    fn check(&self, when: &[Trigger]) -> Result<(), String> {
        if self.args.len() > MAX_FIELD || self.prompt.len() > MAX_PROMPT {
            return Err(format!("a prompt is at most {MAX_PROMPT} bytes"));
        }
        if let Some(labels) = &self.labels {
            return labels.check(when);
        }
        // Nobody is there to answer what `agy` asks before it starts in a new folder.
        if self.agent == Agent::Agy {
            return Err("a rule cannot start Antigravity; choose Claude or Codex".into());
        }
        self.launch().check(self.agent)?;
        let text = if self.skill.is_some() {
            &self.args
        } else {
            &self.prompt
        };
        let source = when.first().map_or(Source::Prs, |t| t.kind.source());
        let have = source.variables();
        for v in ["{pr}", "{story}", "{epic}", "{stories}"] {
            if text.contains(v) && !have.contains(&v) {
                return Err(match have.first() {
                    None => format!("{v} has no value for a rule on the clock"),
                    Some(use_it) => {
                        format!("{v} has no value for these triggers; use {use_it}")
                    }
                });
            }
        }
        if self.place == Place::OwnWorktree {
            match source {
                Source::Prs | Source::Stories => {}
                Source::Clock => {
                    return Err(
                        "a rule on the clock has no pull request, so no worktree of one".into(),
                    )
                }
                Source::Epic => return Err("an epic has no worktree of its own".into()),
            }
        }
        let Some(skill) = &self.skill else {
            if self.prompt.trim().is_empty() {
                return Err("the action needs a prompt".into());
            }
            return Ok(());
        };
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':');
        if skill.is_empty() || skill.len() > MAX_FIELD || !skill.chars().all(plain) {
            return Err(format!("{skill:?} is not a skill name"));
        }
        if !self.runs_on(self.agent) {
            return Err(format!("Codex cannot run {skill}; choose Claude"));
        }
        if let Some(own) = self.built_in() {
            if !BUILT_IN.contains(&own) {
                return Err(format!("no skill called {own:?} can be run by a rule"));
            }
            if source != Source::Prs {
                return Err(format!(
                    "{own} needs a pull request, and these triggers have none"
                ));
            }
        }
        // Its chapters are cut from the PR's own diff, so it needs the PR's head.
        if self.walks() && self.place != Place::OwnWorktree {
            return Err(format!("{skill} runs in the pull request's own worktree"));
        }
        if self.rewrites() {
            // It force-pushes the branch, so it needs one of yours that still exists.
            if when
                .iter()
                .any(|t| t.kind == Kind::PrMerged || t.kind.is_review())
            {
                return Err(format!(
                    "{skill} works only on an open pull request of yours"
                ));
            }
            if self.place != Place::OwnWorktree {
                return Err(format!("{skill} runs in the pull request's own worktree"));
            }
        }
        Ok(())
    }
}

impl Rule {
    /// Whether one of its triggers is this event. `base` is `None` when the source
    /// does not say it, which matches only a trigger that does not ask.
    fn listens(&self, on: Kind, base: Option<&str>) -> bool {
        self.on
            && self.when.iter().any(|t| {
                !t.off && t.kind == on && t.base.as_deref().is_none_or(|b| Some(b) == base)
            })
    }

    /// The first condition that does not hold, in words.
    pub fn refusal(&self, f: &Facts, s: Option<&Subject>) -> Option<String> {
        self.conditions
            .iter()
            .filter(|c| !c.off)
            .find_map(|c| c.test.refusal(f, s))
    }

    /// [`Self::refusal`] over the conditions about one review, or over the others.
    fn refuses(&self, one_review: bool, f: &Facts, s: Option<&Subject>) -> Option<String> {
        let on = self.conditions.iter().filter(|c| !c.off);
        on.filter(|c| c.test.of_one_review() == one_review)
            .find_map(|c| c.test.refusal(f, s))
    }

    fn waits_for_reviews(&self) -> Option<&Trigger> {
        let mut on = self.when.iter().filter(|t| !t.off);
        on.find(|t| t.kind == Kind::ReviewWaiting)
    }

    /// Whether it keeps reviews prepared now.
    pub fn keeps_reviews(&self) -> bool {
        self.on && self.waits_for_reviews().is_some()
    }

    /// Why this cannot be saved, in words for the page.
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.len() > MAX_FIELD {
            return Err("a rule needs a name".into());
        }
        if self.when.iter().all(|t| t.off) {
            return Err("a rule needs a trigger".into());
        }
        if self.when.len() > MAX_PARTS || self.conditions.len() > MAX_PARTS {
            return Err(format!(
                "a rule holds at most {MAX_PARTS} triggers and conditions"
            ));
        }
        let source = self.source();
        if self.when.iter().any(|t| t.kind.source() != source) {
            return Err(
                "a rule listens to pull requests, to the clock, to stories or to the size of an \
                 epic, and not to two of them"
                    .into(),
            );
        }
        for t in &self.when {
            t.check()?;
        }
        let waits = |t: &&Trigger| t.kind == Kind::ReviewWaiting;
        let waiting = self.when.iter().filter(waits).count();
        if waiting > 1 {
            return Err("a rule asks only once how many reviews wait".into());
        }
        // The session in that worktree is what says that a review is open.
        if waiting == 1 && (self.action.labels.is_some() || self.action.place != Place::OwnWorktree)
        {
            return Err("a rule on the reviews that wait starts them in their own worktree".into());
        }
        for c in self.conditions.iter().filter(|c| !c.off) {
            c.test.check()?;
            if !self
                .when
                .iter()
                .filter(|t| !t.off)
                .all(|t| c.test.fits(t.kind))
            {
                return Err("a condition does not fit the triggers".into());
            }
        }
        self.action.check(&self.when)
    }

    /// After how many failed tries it leaves a PR with red checks alone.
    fn tries(&self) -> u32 {
        let red = |t: &&Trigger| !t.off && t.kind == Kind::PrChecksRed;
        let set = self.when.iter().find(red).and_then(|t| t.tries);
        set.unwrap_or(TRIES)
    }

    /// What it listens to. All its triggers share one, which [`Self::check`] holds.
    pub fn source(&self) -> Source {
        self.when.first().map_or(Source::Prs, |t| t.kind.source())
    }

    pub fn on_clock(&self) -> bool {
        self.source() == Source::Clock
    }

    /// The newest time that has passed, over its clock triggers: of today, and of an
    /// earlier day for a trigger that has only one. `reset` is when the limit of Claude
    /// last started again.
    fn passed(&self, now: LocalTime, reset: Option<LocalTime>) -> Option<(u32, u16, Kind)> {
        self.when
            .iter()
            .filter(|t| !t.off)
            .filter_map(|t| Some((t.kind, t.clock.as_ref()?)))
            .flat_map(|(kind, c)| {
                let (day, all) = match kind {
                    Kind::ClockLimit => {
                        let at = reset.filter(|r| c.on_day(kind, *r));
                        (
                            at.map(|r| r.day),
                            at.map(|r| r.minute).into_iter().collect(),
                        )
                    }
                    Kind::ClockOnce => (
                        trigger_date::parse(&c.date),
                        c.minutes(kind).unwrap_or_default(),
                    ),
                    _ => (
                        c.on_day(kind, now).then_some(now.day),
                        c.minutes(kind).unwrap_or_default(),
                    ),
                };
                let on = move |m| day.map(|d| (d, m, kind));
                all.into_iter().filter_map(on).collect::<Vec<_>>()
            })
            .filter(|(day, m, _)| (*day, *m) <= (now.day, now.minute))
            .max_by_key(|(day, m, _)| (*day, *m))
    }
}

impl Rules {
    pub fn get(&self, id: Uuid) -> Option<&Rule> {
        self.rules.iter().find(|r| r.id == id)
    }

    /// Why these cannot be saved, in words for the page.
    pub fn check(&self) -> Result<(), String> {
        if self.rules.len() > MAX_RULES {
            return Err(format!("a project holds at most {MAX_RULES} rules"));
        }
        let mut ids = BTreeSet::new();
        for r in &self.rules {
            if !ids.insert(r.id) {
                return Err(format!("two rules share the id {}", r.id));
            }
            r.check().map_err(|e| format!("{}: {e}", r.name.trim()))?;
        }
        if self.lists().len() > MAX_LISTS {
            return Err(format!(
                "a project watches at most {MAX_LISTS} epics and states"
            ));
        }
        Ok(())
    }

    /// What to ask the tracker, each list once however many rules want it.
    pub fn lists(&self) -> BTreeSet<List> {
        let on = self.rules.iter().filter(|r| r.on);
        on.flat_map(|r| &r.when)
            .filter(|t| !t.off)
            .filter_map(Trigger::list)
            .collect()
    }

    /// The rules one PR's events start, each at most once however many of its
    /// triggers they were.
    fn match_all(&self, events: &[Kind], subject: &Subject, out: &mut Vec<Fire>) {
        for r in &self.rules {
            let base = subject.base.as_deref();
            if let Some(on) = events.iter().copied().find(|k| r.listens(*k, base)) {
                out.push(Fire {
                    rule: r.id,
                    on,
                    subject: Some(subject.clone()),
                    tracked: None,
                    waited: None,
                });
            }
        }
    }
}

impl Store {
    /// Take a good poll of your PRs and answer what it starts.
    pub fn saw_prs(&mut self, rules: &Rules, prs: &[Pr]) -> Vec<Fire> {
        let first = self.prs.is_none();
        let seen = self.prs.get_or_insert_with(BTreeMap::new);
        let mut fires = Vec::new();
        let mut green = Vec::new();
        for p in prs {
            let known = seen.contains_key(&p.number);
            let was = seen.entry(p.number).or_default();
            let mut events = Vec::new();
            match p.checks {
                Checks::Failing => {
                    // Without a commit there is nothing to tell two failures apart
                    // by, so a PR that is already red stays old news.
                    let at = p.head_sha.clone().unwrap_or_default();
                    if was.red.as_ref() != Some(&at) {
                        events.push(Kind::PrChecksRed);
                    }
                    was.red = Some(at);
                }
                Checks::Passing => {
                    if was.red.take().is_some() {
                        green.push(p.number);
                    }
                }
                Checks::Pending | Checks::Unknown => {}
            }
            // GitHub works this out lazily and says `UNKNOWN` meanwhile, which is
            // no answer rather than a no.
            match p.mergeable.as_str() {
                "CONFLICTING" => {
                    if !was.conflict {
                        events.push(Kind::PrConflict);
                    }
                    was.conflict = true;
                }
                "MERGEABLE" => was.conflict = false,
                _ => {}
            }
            if p.needs_you && !was.needs_you {
                events.push(Kind::PrNeedsYou);
            }
            if !known || (was.draft && !p.is_draft) {
                events.push(Kind::PrOpened);
            }
            was.needs_you = p.needs_you;
            was.draft = p.is_draft;
            was.base.clone_from(&p.base_ref);
            was.head.clone_from(&p.head_ref);
            if !first {
                rules.match_all(&events, &Subject::of_pr(p, prs), &mut fires);
            }
        }
        forget_oldest(seen, |n| prs.iter().any(|p| p.number == *n));
        for n in green {
            self.turned_green(n);
        }
        fires
    }

    /// Red checks on `n` passed: its counts begin again, and the last run that red
    /// checks started has its result.
    fn turned_green(&mut self, n: u64) {
        for per in self.counts.values_mut() {
            per.remove(&n.to_string());
        }
        for runs in self.runs.values_mut() {
            let last = runs
                .iter_mut()
                .find(|r| r.number == Some(n) && matches!(r.outcome, Outcome::Started { .. }));
            if let Some(Run {
                outcome: Outcome::Started { red, green, .. },
                ..
            }) = last
            {
                *green = *red;
            }
        }
    }

    /// A PR of yours merged.
    pub fn saw_merged(&mut self, rules: &Rules, number: u64, head: &str) -> Vec<Fire> {
        let was = self.prs.as_ref().and_then(|s| s.get(&number));
        let subject = Subject {
            number,
            head: Some(head.to_string()),
            base: was.map(|w| w.base.clone()),
            stacked: false,
            pr: None,
            review: None,
        };
        let mut fires = Vec::new();
        rules.match_all(&[Kind::PrMerged], &subject, &mut fires);
        fires
    }

    /// Take who is built on whom, right after [`Self::saw_prs`], and answer whose end to
    /// ask the forge about. `stacked` is what git says, the upper PR first. Nothing
    /// without a rule that listens to it.
    pub fn saw_stacks(&mut self, rules: &Rules, prs: &[Pr], stacked: &[(u64, u64)]) -> Vec<u64> {
        let seen = self.prs.get_or_insert_with(BTreeMap::new);
        let listening: Vec<&Trigger> = (rules.rules.iter().filter(|r| r.on))
            .flat_map(|r| &r.when)
            .filter(|t| !t.off && t.kind == Kind::PrParentMerged)
            .collect();
        if listening.is_empty() {
            for was in seen.values_mut() {
                was.under.clear();
                was.ended.clear();
            }
            return Vec::new();
        }
        let texts: BTreeSet<&str> = listening.iter().filter_map(|t| t.parent_text()).collect();
        let open: BTreeSet<u64> = prs.iter().map(|p| p.number).collect();
        let mut ask = BTreeSet::new();
        for p in prs {
            let Some(was) = seen.get_mut(&p.number) else {
                continue;
            };
            was.ended
                .retain(|n| !open.contains(n) && p.mentions.iter().any(|(_, m)| m == n));
            let on_base = prs.iter().filter(|q| q.children.contains(&p.number));
            let by_git = stacked.iter().filter(|(upper, _)| *upper == p.number);
            // One that merged takes its branch along, so that link outlives it here.
            let gone =
                (was.under.iter()).filter(|(n, l)| !open.contains(n) && l.by.contains(BY_BRANCH));
            let mut found: Vec<(u64, &str)> = (on_base.map(|q| q.number))
                .chain(by_git.map(|(_, lower)| *lower))
                .chain(gone.map(|(n, _)| *n))
                .map(|n| (n, BY_BRANCH))
                .collect();
            for (before, n) in &p.mentions {
                let before = before.to_lowercase();
                let texts = texts.iter().filter(|t| before.ends_with(&t.to_lowercase()));
                found.extend(texts.map(|t| (*n, *t)));
            }
            let mut under = BTreeMap::<u64, Link>::new();
            for (n, by) in found {
                if n == p.number || was.ended.contains(&n) {
                    continue;
                }
                let link = under.entry(n).or_default();
                link.by.insert(by.to_string());
                link.was_open =
                    open.contains(&n) || was.under.get(&n).is_some_and(|old| old.was_open);
            }
            ask.extend(under.keys().filter(|n| !open.contains(n)));
            was.under = under;
        }
        ask.into_iter().collect()
    }

    /// The forge answered what became of `n`, one that [`Self::saw_stacks`] asked about.
    /// `None` is still open.
    pub fn saw_below(
        &mut self,
        rules: &Rules,
        prs: &[Pr],
        n: u64,
        became: Option<PrOutcome>,
    ) -> Vec<Fire> {
        let Some(seen) = &mut self.prs else {
            return Vec::new();
        };
        let mut fires = Vec::new();
        if became == Some(PrOutcome::Merged) {
            for p in prs {
                for r in rules.rules.iter().filter(|r| r.on) {
                    let listens = |t: &&Trigger| {
                        !t.off
                            && t.kind == Kind::PrParentMerged
                            && t.base.as_ref().is_none_or(|b| *b == p.base_ref)
                    };
                    let on_top = |t: &Trigger| built_on(seen, p.number, n, t.parent_text());
                    if r.when.iter().filter(listens).any(on_top) {
                        fires.push(Fire {
                            rule: r.id,
                            on: Kind::PrParentMerged,
                            subject: Some(Subject::of_pr(p, prs)),
                            tracked: None,
                            waited: None,
                        });
                    }
                }
            }
        }
        // What `n` was built on is now what those above it are built on: two of one stack
        // can merge between two polls, in either order.
        let below = seen.get(&n).map(|s| s.under.clone()).unwrap_or_default();
        for was in seen.values_mut() {
            let Some(link) = was.under.get_mut(&n) else {
                continue;
            };
            if became.is_none() {
                link.was_open = true;
                continue;
            }
            was.under.remove(&n);
            was.ended.insert(n);
            for (m, link) in &below {
                was.under.entry(*m).or_insert_with(|| link.clone());
            }
        }
        fires
    }

    /// Take a good poll of the review queue. A failed one never gets here: read as
    /// an empty queue, it would make every row new at the next.
    pub fn saw_reviews<'a>(
        &mut self,
        rules: &Rules,
        rows: impl Iterator<Item = &'a Review>,
    ) -> Vec<Fire> {
        let rows: Vec<&Review> = rows.collect();
        let first = self.reviews.is_none();
        let seen = self.reviews.get_or_insert_with(BTreeMap::new);
        let mut fires = Vec::new();
        for r in &rows {
            // `None` is a command that does not say, whose rows are all work for you.
            // It stays in `begun`: only a request takes it out.
            if r.asks_you == Some(false) {
                seen.remove(&r.number);
                continue;
            }
            let was = seen.insert(r.number, r.needs_re_review);
            let news = was.is_none() || (was == Some(false) && r.needs_re_review);
            if news {
                self.begun.remove(&r.number);
            }
            if news && !first {
                rules.match_all(&[Kind::ReviewRequested], &Subject::of_review(r), &mut fires);
            }
        }
        let listed = |n: &u64| rows.iter().any(|r| r.number == *n);
        forget_oldest(seen, listed);
        for n in oldest_gone(self.begun.iter(), listed) {
            self.begun.remove(&n);
        }
        fires
    }

    /// The review `rule` starts now, with `most` open at once. `None` when it leaves the
    /// queue alone, and [`Self::held`] then has the reason.
    ///
    /// **A condition that does not hold ends nothing here**: the review is still in the
    /// queue, and the next look asks again. One about a single review only passes that
    /// one over, and it does not count as waiting either.
    ///
    /// `blocked_count` is whether one that waits on its author counts too. It never starts.
    pub fn next_review(
        &mut self,
        rule: &Rule,
        rows: &[QueueRow],
        blocked_count: bool,
        most: usize,
        f: &Facts,
        at_ms: u64,
    ) -> Option<Fire> {
        let trigger = rule.waits_for_reviews()?;
        let open = rows.iter().filter(|r| r.open);
        self.begun.extend(open.map(|r| r.review.number));
        let base = trigger.base.as_deref();
        let waiting: Vec<&QueueRow> = rows
            .iter()
            .filter(|r| r.ready || blocked_count)
            .filter(|r| r.yours && !self.begun.contains(&r.review.number))
            .filter(|r| base.is_none() || r.review.base_ref.as_deref() == base)
            .filter(|r| {
                let of_it = Facts {
                    open: r.touched,
                    ..f.clone()
                };
                let subject = Subject::of_review(r.review);
                rule.refuses(true, &of_it, Some(&subject)).is_none()
            })
            .collect();
        if waiting.is_empty() {
            self.nothing_waits(rule.id);
            return None;
        }
        let over = trigger.over.unwrap_or(PILE);
        let count = waiting.len() as u64;
        if count > u64::from(over) {
            self.piles.insert(rule.id);
        }
        // What is left is for the authors, so this pile is worked off.
        if !waiting.iter().any(|r| r.ready) {
            self.piles.remove(&rule.id);
        }
        // Its author answered you, so it goes first and waits for no pile.
        let pile = self.piles.contains(&rule.id);
        let can_start = |r: &&QueueRow| r.ready && (pile || r.review.needs_re_review);
        let rank = |r: &&Review| (!r.needs_re_review, r.asks_you == Some(false));
        let ready = waiting.into_iter().filter(can_start).map(|r| r.review);
        let Some(next) = ready.min_by_key(rank) else {
            let waits = plural(count, "review") + if count == 1 { " waits" } else { " wait" };
            let why = if count > u64::from(over) {
                let whose = if count == 1 {
                    "its author"
                } else {
                    "their authors"
                };
                format!("{waits} on {whose}")
            } else {
                format!("{waits}, it starts at {}", u64::from(over) + 1)
            };
            self.hold(rule.id, &why, at_ms);
            return None;
        };
        // One you answered is done, also with its session still there.
        let taken = rows.iter().filter(|r| r.open && r.yours).count();
        if taken >= most {
            let is = if taken == 1 { "is" } else { "are" };
            let why = format!(
                "{} {is} open, finish one first",
                plural(taken as u64, "review")
            );
            self.hold(rule.id, &why, at_ms);
            return None;
        }
        if let Some(why) = rule.refuses(false, f, None) {
            self.hold(rule.id, &why, at_ms);
            return None;
        }
        self.held.remove(&rule.id);
        // Before the session exists, as `counted` does.
        self.begun.insert(next.number);
        Some(Fire {
            rule: rule.id,
            on: Kind::ReviewWaiting,
            subject: Some(Subject::of_review(next)),
            tracked: None,
            waited: None,
        })
    }

    /// No review waits for `rule`, so the next pile counts from the start.
    pub fn nothing_waits(&mut self, rule: Uuid) {
        self.piles.remove(&rule);
        self.held.remove(&rule);
    }

    /// The start of `number` came to nothing, and it still waits.
    pub fn not_begun(&mut self, number: u64) {
        self.begun.remove(&number);
    }

    /// `rule` leaves reviews waiting because of `why`.
    pub fn hold(&mut self, rule: Uuid, why: &str, at_ms: u64) {
        let same = self.held.get(&rule).is_some_and(|(_, was)| was == why);
        if !same {
            self.held.insert(rule, (at_ms, why.into()));
        }
    }

    /// Look at the clock and answer what starts, and whether a run was noted.
    ///
    /// **A time that was missed does not start later.** `on_watch` says that the clock
    /// was looked at a moment ago, so what passed since is on time, also a time that the
    /// change to summer time skipped. Without it only the last [`LATE`] minutes are: the
    /// app was closed or the computer slept, and the run says so. A slot only goes up, so a clock put back an hour repeats nothing.
    pub fn saw_clock(
        &mut self,
        rules: &Rules,
        now: LocalTime,
        reset: Option<LocalTime>,
        on_watch: bool,
        at_ms: u64,
    ) -> (Vec<Fire>, bool) {
        let mut fires = Vec::new();
        let mut missed = Vec::new();
        for r in rules.rules.iter().filter(|r| r.on && r.on_clock()) {
            // A rule nobody saved here, written into the file by hand, starts from now.
            let done = self
                .clock
                .entry(r.id)
                .or_insert_with(|| slot(now.day, now.minute));
            let news = |(day, m, _): &(u32, u16, Kind)| slot(*day, *m) > *done;
            let Some((day, m, on)) = r.passed(now, reset).filter(news) else {
                continue;
            };
            *done = slot(day, m);
            if on_watch || (day == now.day && now.minute - m <= LATE) {
                fires.push(Fire {
                    rule: r.id,
                    on,
                    subject: None,
                    tracked: None,
                    waited: None,
                });
            } else {
                missed.push((r.id, m));
            }
        }
        let noted = !missed.is_empty();
        for (rule, m) in missed {
            let why = format!("the app did not run at {:02}:{:02}", m / 60, m % 60);
            self.note(rule, None, None, Outcome::Skipped { why }, at_ms);
        }
        (fires, noted)
    }

    /// Take a good look at one list of the tracker, and answer whether a run was noted.
    ///
    /// The first look is the baseline. What is new after it waits for its turn, and
    /// [`Self::next_waiting`] hands it out. `on_watch` is as for the clock: without it
    /// the app was closed when the story came, so nothing starts and the run says so.
    /// A story that was *added* says nothing then: who wants to act on what piled up has
    /// [`Kind::EpicOver`].
    pub fn saw_stories(
        &mut self,
        rules: &Rules,
        list: &List,
        stories: &[Story],
        on_watch: bool,
        at_ms: u64,
    ) -> bool {
        let mark = |s: &Story| match list {
            List::State(_) => format!("{}@{}", s.key, s.moved),
            _ => s.key.clone(),
        };
        let open = open_ones(stories).count();
        let marks = stories.iter().map(mark).collect();
        let Some(was) = self.lists.insert(list.key(), SeenList { marks, open }) else {
            return false;
        };
        let news: Vec<&Story> = stories
            .iter()
            .filter(|s| !was.marks.contains(&mark(s)))
            .collect();
        let mut events = Vec::new();
        for r in rules.rules.iter().filter(|r| r.on) {
            for t in r.when.iter().filter(|t| !t.off) {
                if t.list().as_ref() != Some(list) {
                    continue;
                }
                let story = |s: &&Story| (r.id, t.kind, Tracked::Story((*s).clone()));
                match (t.kind, &t.watch) {
                    (Kind::EpicOver, Some(w)) => {
                        let now = Tracked::epic(w, stories);
                        self.refresh_waiting(r.id, &now);
                        let over = usize::try_from(w.over).unwrap_or(usize::MAX);
                        if was.open <= over && open > over {
                            events.push((r.id, t.kind, now));
                        }
                    }
                    (Kind::StoryAdded, _) if !on_watch => {}
                    (Kind::StoryAdded, _) => {
                        events.extend(news.iter().filter(|s| !s.done).map(story));
                    }
                    _ => events.extend(news.iter().map(story)),
                }
            }
        }
        let noted = !events.is_empty();
        for (rule, on, about) in events {
            if self.waiting(rule).any(|t| t.same(&about)) {
                continue;
            }
            let ahead = self.waiting(rule).count();
            let outcome = if !on_watch {
                Outcome::Skipped {
                    why: "the app did not run".into(),
                }
            } else if ahead >= MAX_WAITING {
                Outcome::Skipped {
                    why: format!("{MAX_WAITING} others wait"),
                }
            } else {
                Outcome::Waiting { on }
            };
            self.note(rule, None, Some(about), outcome, at_ms);
        }
        noted
    }

    fn waiting(&self, rule: Uuid) -> impl Iterator<Item = &Tracked> {
        let runs = self.runs.get(&rule).into_iter().flatten();
        runs.filter(|r| matches!(r.outcome, Outcome::Waiting { .. }))
            .filter_map(|r| r.tracked.as_ref())
    }

    /// An epic that waits is asked for with the stories it has by then.
    fn refresh_waiting(&mut self, rule: Uuid, now: &Tracked) {
        for run in self.runs.get_mut(&rule).into_iter().flatten() {
            let waits = matches!(run.outcome, Outcome::Waiting { .. });
            if waits && run.tracked.as_ref().is_some_and(|t| t.same(now)) {
                run.tracked = Some(now.clone());
            }
        }
    }

    /// The rules with something that waits for its turn.
    pub fn queued(&self) -> Vec<Uuid> {
        let waits = |r: &Run| matches!(r.outcome, Outcome::Waiting { .. });
        let some = self.runs.iter().filter(|(_, runs)| runs.iter().any(waits));
        some.map(|(id, _)| *id).collect()
    }

    /// The one that waited longest at `rule`. It stays in the list until its turn is
    /// noted, so a crash in between does not lose it.
    pub fn next_waiting(&self, rule: Uuid) -> Option<Fire> {
        self.runs.get(&rule)?.iter().rev().find_map(|r| {
            let Outcome::Waiting { on } = r.outcome else {
                return None;
            };
            Some(Fire {
                rule,
                on,
                subject: None,
                tracked: r.tracked.clone(),
                waited: Some(r.id),
            })
        })
    }

    pub fn drop_run(&mut self, rule: Uuid, run: Uuid) {
        if let Some(runs) = self.runs.get_mut(&rule) {
            runs.retain(|r| r.id != run);
        }
    }

    /// Forget the lists no rule asks for, so one that is asked for again begins anew.
    pub fn forget_lists(&mut self, rules: &Rules) {
        let asked: BTreeSet<String> = rules.lists().iter().map(List::key).collect();
        self.lists.retain(|key, _| asked.contains(key));
    }

    /// A save: a rule whose times changed, or that was switched on, starts from now.
    /// Without this a rule made at ten for eight o'clock would start at once.
    pub fn clock_from_now(&mut self, was: &Rules, rules: &Rules, now: LocalTime) {
        for r in rules.rules.iter().filter(|r| r.on_clock()) {
            let kept = was
                .get(r.id)
                .is_some_and(|w| w.on == r.on && w.when == r.when);
            if !kept {
                self.clock.insert(r.id, slot(now.day, now.minute));
            }
        }
    }

    fn count(&self, rule: Uuid, key: &str) -> u32 {
        self.counts
            .get(&rule)
            .and_then(|c| c.get(key))
            .copied()
            .unwrap_or(0)
    }

    /// Whether `rule` may start for this event: the try it would be, or why not. Only red
    /// checks are tried again, and every other start is 0.
    pub fn decide(&self, rule: &Rule, fire: &Fire, f: &Facts) -> Result<u32, Outcome> {
        if let Some(why) = rule.refusal(f, fire.subject.as_ref()) {
            return Err(Outcome::Skipped { why });
        }
        let labels = rule.action.labels.as_ref().zip(fire.subject.as_ref());
        if let Some(why) = labels.and_then(|(l, s)| l.refusal(s)) {
            return Err(Outcome::Skipped { why });
        }
        let Some(key) = fire.key() else {
            return Ok(0);
        };
        let red = fire.on == Kind::PrChecksRed;
        let ran = self.count(rule.id, &key);
        if red && ran >= rule.tries() {
            let tries = if ran == 1 { "try" } else { "tries" };
            return Err(Outcome::Failed {
                why: format!("Still red after {ran} {tries}"),
            });
        }
        let daily = self.daily.get(&rule.id).and_then(|d| d.get(&key));
        if daily.is_some_and(|(day, n)| *day == f.today && *n >= MAX_A_DAY) {
            return Err(Outcome::Skipped {
                why: format!("it ran {MAX_A_DAY} times for this today"),
            });
        }
        Ok(if red { ran + 1 } else { 0 })
    }

    /// Count a start **before** the session exists: a crash in between then costs a
    /// try, where the other order would start a second agent.
    pub fn counted(&mut self, fire: &Fire, today: u64) {
        let Some(key) = fire.key() else { return };
        if fire.on == Kind::PrChecksRed {
            let of = self.counts.entry(fire.rule).or_default();
            *of.entry(key.clone()).or_default() += 1;
        }
        let of = self.daily.entry(fire.rule).or_default();
        of.retain(|_, (day, _)| *day == today);
        of.entry(key).or_insert((today, 0)).1 += 1;
    }

    /// Give the try back: nothing started.
    pub fn uncount(&mut self, fire: &Fire) {
        let Some(key) = fire.key() else { return };
        if fire.on == Kind::PrChecksRed {
            let of = self.counts.get_mut(&fire.rule);
            if let Some(n) = of.and_then(|c| c.get_mut(&key)) {
                *n = n.saturating_sub(1);
            }
        }
        let of = self.daily.get_mut(&fire.rule);
        if let Some((_, n)) = of.and_then(|d| d.get_mut(&key)) {
            *n = n.saturating_sub(1);
        }
    }

    pub fn note(
        &mut self,
        rule: Uuid,
        number: Option<u64>,
        tracked: Option<Tracked>,
        outcome: Outcome,
        at_ms: u64,
    ) {
        let runs = self.runs.entry(rule).or_default();
        runs.insert(
            0,
            Run {
                id: Uuid::new_v4(),
                at_ms,
                number,
                tracked,
                outcome,
            },
        );
        // What waits is not history yet, so it does not fall off the end.
        let mut left = MAX_RUNS;
        runs.retain(|r| {
            if matches!(r.outcome, Outcome::Waiting { .. }) {
                return true;
            }
            let keep = left > 0;
            left = left.saturating_sub(1);
            keep
        });
        self.forget_taken();
    }

    fn forget_taken(&mut self) {
        let taken = std::mem::take(&mut self.taken);
        self.taken = taken.into_iter().filter(|s| self.started(*s)).collect();
    }

    /// Whether a run that is still listed started `session`.
    pub fn started(&self, session: Uuid) -> bool {
        self.runs
            .values()
            .flatten()
            .any(|r| matches!(r.outcome, Outcome::Started { session: s, .. } if s == session))
    }

    /// `session` closed before its first turn, so the run did nothing. Its row is gone
    /// by then, and a run with no session reads as finished.
    pub fn never_began(&mut self, session: Uuid) {
        for r in self.runs.values_mut().flatten() {
            if matches!(r.outcome, Outcome::Started { session: s, .. } if s == session) {
                r.outcome = Outcome::Failed {
                    why: "Its session closed before it began".into(),
                };
            }
        }
    }

    /// `session` slept and cannot be resumed, so the line it was woken for was never
    /// read. Its newest run only: the ones before it had their turn.
    pub fn never_woke(&mut self, session: Uuid) {
        for runs in self.runs.values_mut() {
            let last = runs
                .iter_mut()
                .find(|r| matches!(r.outcome, Outcome::Started { session: s, .. } if s == session));
            if let Some(run) = last {
                run.outcome = Outcome::Failed {
                    why: "Its session could not be resumed".into(),
                };
            }
        }
    }

    /// The sessions `rule` started for the PR or the story of `fire`, the newest first.
    /// Every one of its sessions without a `fire`.
    pub fn sessions_of(&self, rule: Uuid, fire: Option<&Fire>) -> Vec<Uuid> {
        let about = |r: &&Run| {
            let Some(fire) = fire else { return true };
            let story = match (&r.tracked, &fire.tracked) {
                (None, None) => true,
                (Some(a), Some(b)) => a.same(b),
                _ => false,
            };
            story && r.number == fire.subject.as_ref().map(|s| s.number)
        };
        self.runs
            .get(&rule)
            .into_iter()
            .flatten()
            .filter(about)
            .filter_map(|r| match r.outcome {
                Outcome::Started { session, .. } => Some(session),
                _ => None,
            })
            .collect()
    }

    /// Forget what belonged to rules that are gone.
    pub fn keep_only(&mut self, rules: &Rules) {
        self.runs.retain(|id, _| rules.get(*id).is_some());
        self.counts.retain(|id, _| rules.get(*id).is_some());
        self.daily.retain(|id, _| rules.get(*id).is_some());
        self.clock.retain(|id, _| rules.get(*id).is_some());
        let keeps = |id: &Uuid| rules.get(*id).is_some_and(Rule::keeps_reviews);
        self.piles.retain(keeps);
        self.held.retain(|id, _| keeps(id));
        for (id, runs) in &mut self.runs {
            let Some(rule) = rules.get(*id) else { continue };
            let why = if !rule.on {
                "the rule was switched off"
            } else if !matches!(rule.source(), Source::Stories | Source::Epic) {
                "the rule changed"
            } else {
                continue;
            };
            for run in runs.iter_mut() {
                if matches!(run.outcome, Outcome::Waiting { .. }) {
                    run.outcome = Outcome::Skipped { why: why.into() };
                }
            }
        }
        self.forget_lists(rules);
        self.forget_taken();
    }
}

/// Whether `upper` is built on `lower`, directly or through others, by what git says and
/// by `text`.
fn built_on(seen: &BTreeMap<u64, SeenPr>, upper: u64, lower: u64, text: Option<&str>) -> bool {
    let mut todo = vec![upper];
    let mut done = BTreeSet::new();
    while let Some(at) = todo.pop() {
        if !done.insert(at) {
            continue;
        }
        for (n, link) in seen.get(&at).into_iter().flat_map(|s| &s.under) {
            if !link.by.contains(BY_BRANCH) && !text.is_some_and(|t| link.by.contains(t)) {
                continue;
            }
            if *n == lower && link.was_open {
                return true;
            }
            todo.push(*n);
        }
    }
    false
}

/// Keep every number still listed, and the newest [`MAX_GONE`] of the rest.
fn forget_oldest<T>(seen: &mut BTreeMap<u64, T>, listed: impl Fn(&u64) -> bool) {
    for n in oldest_gone(seen.keys(), listed) {
        seen.remove(&n);
    }
}

/// The numbers no longer listed, without the newest [`MAX_GONE`] of them.
fn oldest_gone<'a>(
    numbers: impl Iterator<Item = &'a u64>,
    listed: impl Fn(&u64) -> bool,
) -> Vec<u64> {
    let mut gone: Vec<u64> = numbers.filter(|n| !listed(n)).copied().collect();
    gone.truncate(gone.len().saturating_sub(MAX_GONE));
    gone
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleRunState")
)]
pub enum RunState {
    /// Its turn has not come.
    Queued,
    Working,
    /// On you.
    Waiting,
    Done,
    Skipped,
    Failed,
}

/// One run as the page draws it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "RuleRun")
)]
pub struct RunView {
    pub id: Uuid,
    pub rule: Uuid,
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub at_ms: u64,
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number | null"))]
    pub number: Option<u64>,
    /// What it is about when that is not a PR: `sc-4312`, or the name of an epic.
    pub about: Option<String>,
    pub state: RunState,
    pub text: String,
    /// It did not run, and still can: what it was about is known.
    pub again: bool,
    /// The session, while there is one to open.
    pub session: Option<Uuid>,
}

/// What the snapshot carries.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "Automations")
)]
pub struct View {
    pub rules: Rules,
    /// Newest first within a rule.
    pub runs: Vec<RunView>,
    /// Why the tracker cannot be read, while a rule needs it.
    pub trouble: Option<String>,
}

/// Where a session a rule started is now. A session that is gone has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Now {
    Working,
    /// Asleep with the rule's line in its inbox. It stays so when there is no memory to
    /// wake it, until somebody clicks it.
    Waking,
    Waiting,
    AtRest,
    Broken,
    /// At its prompt with a turn that never ended: the app closed on it, or you
    /// pressed Escape.
    CutOff,
    /// Cut off as well, and with nothing left to open.
    Lost,
}

pub fn view(rules: &Rules, store: &Store, now: impl Fn(Uuid) -> Option<Now>) -> View {
    let mut runs = Vec::new();
    for r in &rules.rules {
        // A session given a second attempt is that attempt's: what it does now says
        // nothing about the first.
        let mut spoken = BTreeSet::new();
        // Not a run but how the rule stands, and one line however long that lasts.
        runs.extend(store.held.get(&r.id).map(|(at_ms, why)| RunView {
            id: r.id,
            rule: r.id,
            at_ms: *at_ms,
            number: None,
            about: None,
            state: RunState::Queued,
            text: format!("Holds back, {why}"),
            again: false,
            session: None,
        }));
        for run in store.runs.get(&r.id).into_iter().flatten() {
            let (state, text, session) = match &run.outcome {
                Outcome::Skipped { why } => (RunState::Skipped, format!("Skipped, {why}"), None),
                Outcome::Done { what } => (RunState::Done, what.clone(), None),
                Outcome::Failed { why } => (RunState::Failed, why.clone(), None),
                Outcome::Waiting { .. } => (RunState::Queued, "Waits for its turn".into(), None),
                Outcome::Started {
                    session,
                    attempt,
                    green,
                    ..
                } => {
                    let is = now(*session);
                    let (state, text) = match is.filter(|_| spoken.insert(*session)) {
                        Some(Now::Working) if *attempt > 1 => {
                            (RunState::Working, format!("Works on try {attempt}"))
                        }
                        Some(Now::Working) => (RunState::Working, "Works on it".into()),
                        Some(Now::Waking) => {
                            (RunState::Working, "Waits until its session is awake".into())
                        }
                        Some(Now::Broken) => (RunState::Failed, "Stopped on an error".into()),
                        Some(Now::Waiting) => (RunState::Waiting, "Waits on you".into()),
                        _ if *green => (RunState::Done, "Checks are green".into()),
                        Some(Now::CutOff | Now::Lost) => {
                            (RunState::Failed, "Stopped before it was done".into())
                        }
                        _ => (RunState::Done, "Finished".into()),
                    };
                    (
                        state,
                        text,
                        is.filter(|n| *n != Now::Lost).map(|_| *session),
                    )
                }
            };
            runs.push(RunView {
                id: run.id,
                rule: r.id,
                at_ms: run.at_ms,
                number: run.number,
                about: run.tracked.as_ref().map(|t| t.label().to_string()),
                again: matches!(
                    run.outcome,
                    Outcome::Skipped { .. } | Outcome::Failed { .. }
                ) && run.fits(r.source()),
                state,
                text,
                session,
            });
        }
    }
    View {
        rules: rules.clone(),
        runs,
        trouble: None,
    }
}

/// Where a session is, for the run that started it. `None` when it cannot be opened.
pub(crate) fn now_of(s: &Session) -> Option<Now> {
    match &s.state {
        State::Starting | State::Working => Some(Now::Working),
        // Up, with the rule's line on its way: "done" would be said of a run that has
        // not begun.
        State::YourTurn {
            reason: TurnReason::Ready,
            ..
        } if !s.has_conversation() || !s.inbox.is_empty() => Some(Now::Working),
        State::YourTurn { reason, .. } | State::BuildFailing { covers: reason, .. } => {
            Some(if reason.awaits_an_answer() {
                Now::Waiting
            } else if s.interrupted {
                Now::CutOff
            } else {
                Now::AtRest
            })
        }
        State::Error { .. } => Some(Now::Broken),
        State::Exited | State::Archived { .. } => match (s.asleep, s.interrupted) {
            (true, _) if !s.inbox.is_empty() => Some(Now::Waking),
            (true, true) => Some(Now::CutOff),
            (true, false) => Some(Now::AtRest),
            (false, true) => Some(Now::Lost),
            (false, false) => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn when(kind: Kind) -> Trigger {
        Trigger {
            kind,
            base: None,
            clock: None,
            watch: None,
            tries: None,
            parent_text: None,
            over: None,
            off: false,
        }
    }

    fn action(skill: &str) -> Action {
        Action {
            agent: Agent::Claude,
            model: None,
            effort: None,
            skill: Some(skill.into()),
            args: "{pr}".into(),
            prompt: String::new(),
            place: Place::OwnWorktree,
            labels: None,
        }
    }

    fn rule(kinds: &[Kind], tests: Vec<Test>) -> Rule {
        Rule {
            id: Uuid::new_v4(),
            name: "r".into(),
            on: true,
            when: kinds.iter().copied().map(when).collect(),
            conditions: tests
                .into_iter()
                .map(|test| Condition { test, off: false })
                .collect(),
            action: action("research"),
        }
    }

    fn rules(kinds: &[Kind]) -> Rules {
        Rules {
            rules: vec![rule(kinds, vec![])],
            ..Rules::default()
        }
    }

    fn pr(n: u64, checks: Checks, sha: &str) -> Pr {
        Pr {
            checks,
            head_sha: Some(sha.into()),
            mergeable: "MERGEABLE".into(),
            is_draft: false,
            needs_you: false,
            ..crate::testutil::pr(n)
        }
    }

    fn review(n: u64, requested: Option<bool>) -> Review {
        Review {
            number: n,
            title: format!("r{n}"),
            url: String::new(),
            author: "ada".into(),
            age_hours: 5.0,
            prio: 2,
            needs_re_review: false,
            is_draft: false,
            blockers: vec![],
            reviewers: 1,
            changed_files: None,
            checks: None,
            requested: None,
            rank: 0,
            base_ref: None,
            size: Some(12),
            labels: vec!["risk: low".into()],
            asks_you: requested,
            reviewed: false,
        }
    }

    fn said(fires: &[Fire]) -> Vec<(Kind, u64)> {
        fires
            .iter()
            .map(|f| (f.on, f.subject.as_ref().map_or(0, |s| s.number)))
            .collect()
    }

    fn of(s: Subject) -> Fire {
        Fire {
            rule: Uuid::nil(),
            on: Kind::PrChecksRed,
            subject: Some(s),
            tracked: None,
            waited: None,
        }
    }

    #[test]
    fn the_first_poll_is_a_baseline_and_the_next_change_is_an_event() {
        let r = rules(&[Kind::PrOpened]);
        let mut s = Store::default();
        assert!(s.saw_prs(&r, &[pr(1, Checks::Failing, "a")]).is_empty());
        let next = [pr(1, Checks::Failing, "a"), pr(2, Checks::Passing, "b")];
        assert_eq!(said(&s.saw_prs(&r, &next)), [(Kind::PrOpened, 2)]);
    }

    /// The whole point of the file: a restart must neither repeat an event nor
    /// lose one that happened while the app was closed.
    #[test]
    fn a_restart_repeats_nothing_and_catches_up() {
        let r = rules(&[Kind::PrChecksRed]);
        let mut s = Store::default();
        s.saw_prs(&r, &[pr(1, Checks::Passing, "a")]);
        assert_eq!(s.saw_prs(&r, &[pr(1, Checks::Failing, "b")]).len(), 1);
        let mut s: Store = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(s.saw_prs(&r, &[pr(1, Checks::Failing, "b")]).is_empty());
        let next = [pr(1, Checks::Failing, "b"), pr(3, Checks::Failing, "c")];
        assert_eq!(said(&s.saw_prs(&r, &next)), [(Kind::PrChecksRed, 3)]);
    }

    #[test]
    fn a_rerun_on_the_same_commit_is_not_news_and_a_new_commit_is() {
        let r = rules(&[Kind::PrChecksRed]);
        let mut s = Store::default();
        s.saw_prs(&r, &[pr(1, Checks::Failing, "a")]);
        s.saw_prs(&r, &[pr(1, Checks::Pending, "a")]);
        assert!(s.saw_prs(&r, &[pr(1, Checks::Failing, "a")]).is_empty());
        assert_eq!(s.saw_prs(&r, &[pr(1, Checks::Failing, "b")]).len(), 1);
    }

    #[test]
    fn two_triggers_in_one_poll_start_a_rule_once() {
        let r = rules(&[Kind::PrConflict, Kind::PrChecksRed]);
        let mut s = Store::default();
        s.saw_prs(&r, &[pr(1, Checks::Passing, "a")]);
        let both = Pr {
            mergeable: "CONFLICTING".into(),
            ..pr(1, Checks::Failing, "b")
        };
        assert_eq!(said(&s.saw_prs(&r, &[both])), [(Kind::PrChecksRed, 1)]);
    }

    #[test]
    fn a_pr_the_search_dropped_for_a_poll_does_not_come_back_as_new() {
        let r = rules(&[Kind::PrOpened]);
        let mut s = Store::default();
        s.saw_prs(&r, &[pr(1, Checks::Passing, "a")]);
        s.saw_prs(&r, &[]);
        assert!(s.saw_prs(&r, &[pr(1, Checks::Passing, "a")]).is_empty());
    }

    #[test]
    fn a_draft_that_becomes_ready_opens() {
        let r = rules(&[Kind::PrOpened]);
        let draft = Pr {
            is_draft: true,
            ..pr(1, Checks::Passing, "a")
        };
        let mut s = Store::default();
        s.saw_prs(&r, &[draft]);
        let got = s.saw_prs(&r, &[pr(1, Checks::Passing, "a")]);
        assert_eq!(said(&got), [(Kind::PrOpened, 1)]);
    }

    #[test]
    fn an_unknown_mergeable_is_no_answer() {
        let r = rules(&[Kind::PrConflict]);
        let with = |m: &str| Pr {
            mergeable: m.into(),
            ..pr(1, Checks::Passing, "a")
        };
        let mut s = Store::default();
        s.saw_prs(&r, &[with("CONFLICTING")]);
        s.saw_prs(&r, &[with("UNKNOWN")]);
        assert!(s.saw_prs(&r, &[with("CONFLICTING")]).is_empty());
        s.saw_prs(&r, &[with("MERGEABLE")]);
        assert_eq!(s.saw_prs(&r, &[with("CONFLICTING")]).len(), 1);
    }

    #[test]
    fn a_review_fires_when_asked_and_again_when_asked_again() {
        let r = rules(&[Kind::ReviewRequested]);
        let mut s = Store::default();
        let mut see = |rows: &[Review]| s.saw_reviews(&r, rows.iter()).len();
        assert_eq!(see(&[review(1, Some(false))]), 0);
        assert_eq!(see(&[review(1, Some(true))]), 1);
        assert_eq!(see(&[review(1, Some(true))]), 0);
        assert_eq!(see(&[review(1, Some(false))]), 0, "you answered it");
        assert_eq!(see(&[review(1, Some(true))]), 1);
    }

    /// A merged PR has left the poll, so its base is the one last seen.
    #[test]
    fn a_base_branch_is_asked_of_every_trigger() {
        let mut r = rules(&[Kind::PrMerged, Kind::PrChecksRed, Kind::ReviewRequested]);
        for t in &mut r.rules[0].when {
            t.base = Some("release".into());
        }
        let on = |n: u64, base: &str, c: Checks| Pr {
            base_ref: base.into(),
            ..pr(n, c, "a")
        };
        let mut s = Store::default();
        s.saw_prs(
            &r,
            &[
                on(1, "release", Checks::Passing),
                on(2, "main", Checks::Passing),
            ],
        );
        let red = [
            on(1, "release", Checks::Failing),
            on(2, "main", Checks::Failing),
        ];
        assert_eq!(said(&s.saw_prs(&r, &red)), [(Kind::PrChecksRed, 1)]);
        assert_eq!(s.saw_merged(&r, 1, "f").len(), 1);
        assert!(s.saw_merged(&r, 2, "f").is_empty());
        s.saw_reviews(&r, [].iter());
        // A configured command does not say the base, so a rule that asks is quiet.
        assert!(s.saw_reviews(&r, [review(5, None)].iter()).is_empty());
    }

    /// Every condition, once true and once not, with the words the page shows.
    #[test]
    fn a_condition_that_does_not_hold_names_itself() {
        let pull = Subject {
            stacked: true,
            ..Subject::of_pr(
                &Pr {
                    unresolved: 6,
                    changes_requested: true,
                    head_ref: "fix/x".into(),
                    labels: vec!["Slipstream".into()],
                    ..pr(1, Checks::Failing, "a")
                },
                &[],
            )
        };
        let asked = Subject::of_review(&review(2, Some(true)));
        let f = Facts {
            story: None,
            claude: Some(91),
            codex: None,
            open: true,
            working: 3,
            today: 0,
            main_free: false,
            away_minutes: 4,
            clock: Some((1, 14 * 60 + 20)),
        };
        let time = |a: &str, b: &str| Test::Time {
            from: a.into(),
            to: b.into(),
        };
        use Compare::{Less, More};
        #[rustfmt::skip]
        let table: Vec<(Test, &Subject, Option<&str>)> = vec![
            (Test::UsageClaude { is: Less, percent: 80 }, &pull, Some("Claude 91%")),
            (Test::UsageClaude { is: More, percent: 80 }, &pull, None),
            (Test::UsageCodex { is: Less, percent: 80 }, &pull, Some("Codex usage is not known")),
            (Test::UsageCodex { is: More, percent: 1 }, &pull, Some("Codex usage is not known")),
            (Test::SessionNone, &pull, Some("a session is open")),
            (Test::AgentsWorking { below: 3 }, &pull, Some("3 agents work")),
            (Test::AgentsWorking { below: 4 }, &pull, None),
            (Test::MainFree, &pull, Some("main is in use")),
            (Test::Away { minutes: 5 }, &pull, Some("you are here")),
            (Test::Away { minutes: 4 }, &pull, None),
            (time("18:00", "08:00"), &pull, Some("it is 14:20")),
            (time("09:00", "14:21"), &pull, None),
            (time("14:20", "08:00"), &pull, None),
            (Test::Day { is: Days::Weekend }, &pull, Some("it is a weekday")),
            (Test::Day { is: Days::Weekday }, &pull, None),
            (Test::Draft { is: true }, &pull, Some("it is not a draft")),
            (Test::Checks { is: CheckState::Green }, &pull, Some("the checks are red")),
            (Test::Checks { is: CheckState::Red }, &pull, None),
            (Test::Threads { is: Less, count: 5 }, &pull, Some("6 open threads")),
            (Test::ChangesRequested { is: false }, &pull, Some("a reviewer asks for changes")),
            (Test::Stacked { is: false }, &pull, Some("it is part of a stack")),
            (Test::Branch { is: true, prefix: "fix/".into() }, &pull, None),
            (Test::Branch { is: false, prefix: "fix/".into() }, &pull, Some("the branch is fix/x")),
            (Test::Size { is: More, files: 20 }, &asked, Some("12 files")),
            (Test::Author { is: true, login: "ADA".into() }, &asked, None),
            (Test::Author { is: false, login: "ada".into() }, &asked, Some("the author is ada")),
            (Test::Label { is: true, label: "Risk: low".into() }, &asked, None),
            (Test::Label { is: false, label: "Slipstream".into() }, &asked, None),
            (Test::Label { is: false, label: "slipstream ".into() }, &pull, Some("it has the label slipstream ")),
            (Test::Label { is: true, label: "x".into() }, &pull, Some("it does not have the label x")),
            (Test::Age { hours: 24 }, &asked, Some("open for 5 hours")),
            (Test::Again { is: true }, &asked, Some("you did not review it before")),
        ];
        for (test, subject, want) in table {
            assert_eq!(test.refusal(&f, Some(subject)).as_deref(), want, "{test:?}");
        }
    }

    #[test]
    fn a_rule_stops_at_its_limit_and_green_checks_begin_it_again() {
        let mut r = rules(&[Kind::PrChecksRed]);
        r.rules[0].when[0].tries = Some(2);
        let one = r.rules[0].clone();
        let mut s = Store::default();
        s.saw_prs(&r, &[pr(1, Checks::Failing, "a")]);
        let fire = Fire {
            rule: one.id,
            ..of(Subject::of_pr(&pr(1, Checks::Failing, "a"), &[]))
        };
        for n in 1..=2 {
            assert_eq!(s.decide(&one, &fire, &Facts::default()), Ok(n));
            s.counted(&fire, 0);
        }
        let Err(Outcome::Failed { why }) = s.decide(&one, &fire, &Facts::default()) else {
            panic!("a third try was made");
        };
        assert_eq!(why, "Still red after 2 tries");

        let session = Uuid::new_v4();
        let started = Outcome::Started {
            session,
            attempt: 2,
            red: true,
            green: false,
        };
        s.note(one.id, Some(1), None, started, 1);
        s.saw_prs(&r, &[pr(1, Checks::Passing, "b")]);
        assert_eq!(s.decide(&one, &fire, &Facts::default()), Ok(1));
        assert_eq!(view(&r, &s, |_| None).runs[0].text, "Checks are green");
    }

    /// Every other trigger starts each time, up to the ceiling of a day. Without one, a
    /// rule on review threads and a bot that answers it would never end.
    #[test]
    fn a_rule_without_red_checks_starts_each_time_until_the_day_is_full() {
        let r = rule(&[Kind::PrNeedsYou, Kind::PrChecksRed], vec![]);
        let fire = Fire {
            rule: r.id,
            on: Kind::PrNeedsYou,
            ..of(Subject::of_pr(&pr(1, Checks::Passing, "a"), &[]))
        };
        let on = |today| Facts {
            today,
            ..Facts::default()
        };
        let mut s = Store::default();
        for _ in 0..MAX_A_DAY {
            assert_eq!(s.decide(&r, &fire, &on(1)), Ok(0));
            s.counted(&fire, 1);
        }
        assert!(s.decide(&r, &fire, &on(1)).is_err());
        s.uncount(&fire);
        assert_eq!(s.decide(&r, &fire, &on(1)), Ok(0), "that one never started");
        s.counted(&fire, 1);
        assert_eq!(s.decide(&r, &fire, &on(2)), Ok(0), "a new day");
        assert_eq!(
            s.count(r.id, "1"),
            0,
            "none of them was a try at red checks"
        );
    }

    #[test]
    fn at_most_in_an_older_file_becomes_the_tries_of_red_checks() {
        let r: Rules = serde_json::from_value(serde_json::json!({"revision": 4, "rules": [{
            "id": Uuid::nil(), "name": "r", "on": true, "at_most": 5,
            "when": [{"type": "pr.conflict"}, {"type": "pr.checks_red", "tries": null}],
            "do": {"agent": "claude", "prompt": "x"},
        }]}))
        .unwrap();
        let tries: Vec<_> = r.rules[0].when.iter().map(|t| t.tries).collect();
        assert_eq!(tries, [None, Some(5)]);
        let back = serde_json::to_value(&r).unwrap();
        assert!(back["rules"][0].get("at_most").is_none());
    }

    #[test]
    fn a_run_reads_as_its_session_does_and_only_the_last_one_does() {
        let r = rules(&[Kind::PrOpened]);
        let id = r.rules[0].id;
        let session = Uuid::new_v4();
        let mut s = Store::default();
        for attempt in 1..=2 {
            let started = Outcome::Started {
                session,
                attempt,
                red: false,
                green: false,
            };
            s.note(id, Some(7), None, started, attempt.into());
        }
        let texts = |now: Option<Now>| -> Vec<(String, bool)> {
            view(&r, &s, |_| now)
                .runs
                .into_iter()
                .map(|v| (v.text, v.session.is_some()))
                .collect()
        };
        assert_eq!(
            texts(Some(Now::Waiting)),
            [("Waits on you".into(), true), ("Finished".into(), true)]
        );
        assert_eq!(texts(None)[0], ("Finished".into(), false));
        let stopped = "Stopped before it was done".to_string();
        assert_eq!(texts(Some(Now::CutOff))[0], (stopped.clone(), true));
        assert_eq!(texts(Some(Now::Lost))[0], (stopped, false));
    }

    /// The app closed on a working agent, and its run said "Finished".
    #[test]
    fn a_turn_that_was_cut_off_is_not_finished() {
        let turn = |reason| State::YourTurn {
            since: std::time::SystemTime::now(),
            reason,
        };
        let mut s = Session::new(Uuid::new_v4(), "w".into(), "/tmp".into(), None);
        s.set_state(State::Working);
        s.set_state(State::Exited);
        assert_eq!(now_of(&s), Some(Now::Lost));
        // Resumed at its prompt, with the rest of the turn still owed.
        s.set_state(turn(TurnReason::Ready));
        assert_eq!(now_of(&s), Some(Now::CutOff));
        s.set_state(State::Working);
        s.set_state(turn(TurnReason::TurnComplete));
        assert_eq!(now_of(&s), Some(Now::AtRest));
        s.set_state(State::Exited);
        assert_eq!(now_of(&s), None);
    }

    /// Codex quit at its update menu, and the run said "Finished".
    #[test]
    fn a_run_whose_session_never_began_failed() {
        let r = rules(&[Kind::PrOpened]);
        let (id, session) = (r.rules[0].id, Uuid::new_v4());
        let mut s = Store::default();
        let started = Outcome::Started {
            session,
            attempt: 1,
            red: false,
            green: false,
        };
        s.note(id, Some(7), None, started, 0);
        s.never_began(Uuid::new_v4());
        assert!(
            s.started(session),
            "another session's end is not this one's"
        );
        s.never_began(session);
        assert_eq!(view(&r, &s, |_| None).runs[0].state, RunState::Failed);
    }

    #[test]
    fn a_session_that_did_not_wake_fails_only_its_newest_run() {
        let r = rules(&[Kind::PrOpened]);
        let (id, session) = (r.rules[0].id, Uuid::new_v4());
        let mut s = Store::default();
        for attempt in 1..=2 {
            let started = Outcome::Started {
                session,
                attempt,
                red: false,
                green: false,
            };
            s.note(id, Some(7), None, started, 0);
        }
        s.never_woke(session);
        let texts: Vec<String> = view(&r, &s, |_| None)
            .runs
            .into_iter()
            .map(|v| v.text)
            .collect();
        assert_eq!(texts, ["Its session could not be resumed", "Finished"]);
    }

    /// A sleeper that was given a line, and had not read it, was called finished.
    #[test]
    fn a_session_with_the_line_unread_is_not_finished() {
        let mut s = Session::new(Uuid::new_v4(), "w".into(), "/tmp".into(), None);
        s.set_state(State::Exited);
        s.asleep = true;
        assert_eq!(now_of(&s), Some(Now::AtRest));
        s.inbox.push("look at #1".into());
        assert_eq!(now_of(&s), Some(Now::Waking));

        s.asleep = false;
        s.had_a_turn = true;
        s.set_state(State::YourTurn {
            since: std::time::SystemTime::now(),
            reason: TurnReason::Ready,
        });
        assert_eq!(now_of(&s), Some(Now::Working), "up, and about to be typed");
        s.inbox.clear();
        assert_eq!(now_of(&s), Some(Now::AtRest));
    }

    #[test]
    fn only_the_last_runs_are_kept_and_a_deleted_rule_keeps_none() {
        let r = rules(&[Kind::PrOpened]);
        let mut s = Store::default();
        for n in 0..30 {
            s.note(
                r.rules[0].id,
                Some(n),
                None,
                Outcome::Skipped { why: "x".into() },
                n,
            );
        }
        let numbers: Vec<u64> = view(&r, &s, |_| None)
            .runs
            .iter()
            .filter_map(|v| v.number)
            .collect();
        assert_eq!((numbers.len(), numbers[0]), (MAX_RUNS, 29));
        s.keep_only(&Rules::default());
        assert!(s.runs.is_empty());
    }

    fn waits_over(over: u32, tests: Vec<Test>) -> Rule {
        let mut r = rule(&[Kind::ReviewWaiting], tests);
        r.when[0].over = Some(over);
        r
    }

    /// The default queue, with nothing open.
    fn queued(all: &[Review]) -> Vec<QueueRow<'_>> {
        rows_of(all, false)
    }

    fn rows_of(all: &[Review], every: bool) -> Vec<QueueRow<'_>> {
        let row = |review| QueueRow {
            review,
            ready: true,
            yours: is_yours(review, every),
            open: false,
            touched: false,
        };
        all.iter().map(row).collect()
    }

    fn asked(numbers: std::ops::RangeInclusive<u64>) -> Vec<Review> {
        numbers.map(|n| review(n, Some(true))).collect()
    }

    fn next(s: &mut Store, r: &Rule, rows: &[QueueRow], f: &Facts) -> Option<u64> {
        let fire = s.next_review(r, rows, false, 2, f, 1)?;
        fire.subject.map(|s| s.number)
    }

    /// [`next`] for a queue somebody chose, where every row counts.
    fn next_of_all(s: &mut Store, r: &Rule, rows: &[QueueRow]) -> Option<u64> {
        let fire = s.next_review(r, rows, true, 2, &Facts::default(), 1)?;
        fire.subject.map(|s| s.number)
    }

    fn unasked(numbers: std::ops::RangeInclusive<u64>) -> Vec<Review> {
        numbers.map(|n| review(n, Some(false))).collect()
    }

    fn why(s: &Store, r: &Rule) -> String {
        s.held.get(&r.id).map(|h| h.1.clone()).unwrap_or_default()
    }

    #[test]
    fn two_reviews_are_kept_open_and_a_finish_starts_the_next() {
        let (r, f) = (waits_over(0, vec![]), Facts::default());
        let mut all = asked(1..=4);
        let mut s = Store::default();
        s.saw_reviews(&Rules::default(), all.iter());
        assert_eq!(next(&mut s, &r, &queued(&all), &f), Some(1));
        let mut rows = queued(&all);
        rows[0].open = true;
        assert_eq!(next(&mut s, &r, &rows, &f), Some(2));
        rows[1].open = true;
        assert_eq!(next(&mut s, &r, &rows, &f), None);
        assert_eq!(why(&s, &r), "2 reviews are open, finish one first");

        // Closed without a review: its place is free and it does not come back.
        rows[0].open = false;
        assert_eq!(next(&mut s, &r, &rows, &f), Some(3));
        // Answered with its session still there: the place is free too.
        all[1].asks_you = Some(false);
        s.saw_reviews(&Rules::default(), all.iter());
        let mut rows = queued(&all);
        rows[1].open = true;
        rows[2].open = true;
        assert_eq!(next(&mut s, &r, &rows, &f), Some(4));
        // And asked again it is one that waits.
        all[1].asks_you = Some(true);
        all[1].needs_re_review = true;
        s.saw_reviews(&Rules::default(), all.iter());
        assert_eq!(next(&mut s, &r, &queued(&all), &f), Some(2));
        assert_eq!(next(&mut s, &r, &queued(&all), &f), None);
        assert_eq!(why(&s, &r), "", "nothing waits");
    }

    #[test]
    fn a_pile_starts_over_its_number_and_goes_on_until_none_waits() {
        let (r, f) = (waits_over(3, vec![]), Facts::default());
        let mut s = Store::default();
        let few = asked(1..=3);
        assert_eq!(next(&mut s, &r, &queued(&few), &f), None);
        assert_eq!(why(&s, &r), "3 reviews wait, it starts at 4");
        let all = asked(1..=4);
        for n in 1..=4 {
            assert_eq!(next(&mut s, &r, &queued(&all), &f), Some(n));
        }
        assert_eq!(next(&mut s, &r, &queued(&all), &f), None);
        let later = asked(5..=6);
        assert_eq!(next(&mut s, &r, &queued(&later), &f), None, "a new pile");

        // One that is asked again does not wait for a pile, and goes first in one.
        let mut later = asked(5..=6);
        later[1].needs_re_review = true;
        assert_eq!(next(&mut s, &r, &queued(&later), &f), Some(6));
        assert_eq!(next(&mut s, &r, &queued(&later), &f), None);
    }

    #[test]
    fn a_queue_somebody_chose_counts_every_row_and_the_default_only_requests() {
        let r = waits_over(5, vec![]);
        let all = unasked(1..=5);
        let mut s = Store::default();
        assert_eq!(next(&mut s, &r, &queued(&all), &Facts::default()), None);
        assert_eq!(why(&s, &r), "", "nobody asked");
        let mut rows = rows_of(&all, true);
        rows[4].ready = false;
        assert_eq!(next_of_all(&mut s, &r, &rows), None);
        assert_eq!(why(&s, &r), "5 reviews wait, it starts at 6");

        // Two places, also for reviews that nobody asked for.
        let r = waits_over(1, vec![]);
        for n in 0..2 {
            assert_eq!(next_of_all(&mut s, &r, &rows), Some(n as u64 + 1));
            rows[n].open = true;
        }
        assert_eq!(next_of_all(&mut s, &r, &rows), None);
        assert_eq!(why(&s, &r), "2 reviews are open, finish one first");
    }

    #[test]
    fn a_blocked_review_counts_and_never_starts() {
        let r = waits_over(1, vec![]);
        let all = unasked(1..=3);
        let mut rows = rows_of(&all, true);
        rows[0].ready = false;
        rows[1].ready = false;
        let mut s = Store::default();
        assert_eq!(next_of_all(&mut s, &r, &rows), Some(3), "three wait");
        assert_eq!(next_of_all(&mut s, &r, &rows), None);
        assert_eq!(why(&s, &r), "2 reviews wait on their authors");
        // The pile is worked off, so one that comes free waits for the next.
        rows[1].ready = true;
        assert_eq!(next_of_all(&mut s, &r, &rows[1..]), None);
        assert_eq!(why(&s, &r), "1 review waits, it starts at 2");
    }

    #[test]
    fn a_request_goes_before_a_review_nobody_asked_for() {
        let r = waits_over(0, vec![]);
        let mut all = unasked(1..=4);
        all[2].asks_you = Some(true);
        all[3].asks_you = Some(true);
        all[3].needs_re_review = true;
        let mut s = Store::default();
        for n in [4, 3, 1, 2] {
            assert_eq!(next_of_all(&mut s, &r, &rows_of(&all, true)), Some(n));
        }
    }

    #[test]
    fn a_review_you_closed_or_did_comes_back_only_on_a_request() {
        let r = waits_over(0, vec![]);
        let requested = rules(&[Kind::ReviewRequested]);
        let mut all = unasked(1..=2);
        all[1].reviewed = true;
        let mut s = Store::default();
        let mut poll = |all: &[Review]| {
            let news = s.saw_reviews(&requested, all.iter()).len();
            (news, next_of_all(&mut s, &r, &rows_of(all, true)))
        };
        assert_eq!(poll(&all), (0, Some(1)));
        // Closed without a word, and also gone from the list for a while.
        assert_eq!(poll(&all), (0, None));
        assert_eq!(poll(&[]), (0, None));
        assert_eq!(poll(&all), (0, None));
        all[0].asks_you = Some(true);
        assert_eq!(poll(&all), (1, Some(1)));
        all[1].asks_you = Some(true);
        all[1].needs_re_review = true;
        assert_eq!(poll(&all), (1, Some(2)));
        // Answered with its session still there, so it takes no place.
        all[1] = Review {
            reviewed: true,
            ..review(2, Some(false))
        };
        assert!(!is_yours(&all[1], true));
    }

    #[test]
    fn a_condition_holds_the_rule_and_one_about_a_review_passes_it_over() {
        let usage = Test::UsageClaude {
            is: Compare::Less,
            percent: 80,
        };
        let size = Test::Size {
            is: Compare::Less,
            files: 20,
        };
        let r = waits_over(0, vec![usage, size]);
        let mut all = asked(1..=3);
        all[0].size = Some(200);
        let mut rows = queued(&all);
        rows[1].ready = false;
        let mut s = Store::default();
        let at = |claude| Facts {
            claude: Some(claude),
            ..Facts::default()
        };
        assert_eq!(next(&mut s, &r, &rows, &at(90)), None);
        assert_eq!(why(&s, &r), "Claude 90%");
        let rules = Rules {
            rules: vec![r.clone()],
            ..Rules::default()
        };
        let line = &view(&rules, &s, |_| None).runs[0];
        assert_eq!(line.text, "Holds back, Claude 90%");
        // It still waits, so the same review starts once there is usage again.
        assert_eq!(next(&mut s, &r, &rows, &at(10)), Some(3));
        assert_eq!(next(&mut s, &r, &rows, &at(10)), None);
    }

    #[test]
    fn a_rule_on_waiting_reviews_starts_them_in_their_own_worktree() {
        let mut r = waits_over(0, vec![]);
        assert_eq!(r.check(), Ok(()));
        r.action.place = Place::NewWorktree;
        assert!(r.check().unwrap_err().contains("own worktree"));
        r.action.place = Place::OwnWorktree;
        r.when.push(r.when[0].clone());
        assert!(r.check().unwrap_err().contains("only once"));
    }

    #[test]
    fn a_walkthrough_needs_the_pull_requests_own_worktree() {
        let walk = action("orchd:walkthrough");
        let requested = [when(Kind::ReviewRequested)];
        assert_eq!(walk.check(&requested), Ok(()));
        let apart = Action {
            place: Place::Main,
            ..walk.clone()
        };
        assert!(apart
            .check(&requested)
            .unwrap_err()
            .contains("own worktree"));
        assert!(walk.check(&[when(Kind::ClockAt)]).is_err());
    }

    #[test]
    fn the_first_line_is_what_each_agent_types() {
        assert_eq!(
            action("orchd:fix-pr").line(Agent::Claude, Some(7), None),
            "/orchd:fix-pr 7"
        );
        assert_eq!(
            action("orchd:fix-pr").line(Agent::Codex, Some(7), None),
            "orchd:fix-pr 7"
        );
        assert_eq!(
            action("git:tidy").line(Agent::Claude, Some(7), None),
            "/git:tidy 7"
        );
        let prompt = Action {
            skill: None,
            prompt: "look at #{pr} {x}".into(),
            ..action("x")
        };
        assert_eq!(prompt.line(Agent::Codex, Some(7), None), "look at #7 {x}");
    }

    #[test]
    fn a_rule_that_cannot_work_is_refused_with_its_reason() {
        let why = |change: &dyn Fn(&mut Rule)| {
            let mut r = rule(&[Kind::PrChecksRed], vec![]);
            change(&mut r);
            r.check().expect_err("refused")
        };
        assert!(rule(&[Kind::PrChecksRed], vec![]).check().is_ok());
        assert!(why(&|r| r.when.clear()).contains("trigger"));
        assert!(why(&|r| r.when[0].off = true).contains("trigger"));
        assert!(why(&|r| r.name = " ".into()).contains("name"));
        assert!(why(&|r| r.action.agent = Agent::Codex).contains("Claude"));
        assert!(why(&|r| r.action.agent = Agent::Agy).contains("Antigravity"));
        assert!(why(&|r| r.action.args = "{story}".into()).contains("{pr}"));
        assert!(why(&|r| r.action.skill = Some("a b".into())).contains("skill name"));
        assert!(why(&|r| r.action.skill = Some("orchd:refine".into())).contains("refine"));
        assert!(why(&|r| {
            r.action.skill = Some("orchd:fix-pr".into());
            r.action.place = Place::Main;
        })
        .contains("own worktree"));
        assert!(why(&|r| r.action.effort = Some("minimal".into())).contains("effort"));
        assert!(why(&|r| r.action.model = Some("--help".into())).contains("model"));
        assert!(why(&|r| {
            r.action.skill = Some("orchd:fix-pr".into());
            r.when.push(when(Kind::ReviewRequested));
        })
        .contains("of yours"));
        let test = Test::Again { is: true };
        assert!(why(&|r| r.conditions.push(Condition {
            test: test.clone(),
            off: false
        }))
        .contains("fit"));
        // Switched off it asks nothing, so it is no reason to refuse.
        let mut r = rule(&[Kind::PrChecksRed], vec![]);
        r.conditions.push(Condition { test, off: true });
        assert!(r.check().is_ok());
    }

    /// The file format, as the proposal wrote it.
    #[test]
    fn a_rule_reads_the_way_it_is_written_down() {
        let r: Rule = serde_json::from_value(serde_json::json!({
            "id": Uuid::nil(), "name": "Fix red checks", "on": true,
            "when": [{"type": "pr.checks_red", "base": "main"}],
            "if": [{"type": "usage.claude", "is": "less", "percent": 80}, {"type": "session.none"}],
            "do": {"agent": "claude", "skill": "orchd:fix-pr", "args": "{pr}", "in": "own-worktree"},
        }))
        .unwrap();
        assert!(r.check().is_ok());
        let back = serde_json::to_value(&r).unwrap();
        assert_eq!(back["if"][0]["type"], "usage.claude");
        assert_eq!(back["do"]["in"], "own-worktree");
    }

    fn at(day: u32, weekday: u8, hhmm: &str) -> LocalTime {
        LocalTime {
            day,
            weekday,
            minute: minute(hhmm).unwrap(),
            second: 0,
        }
    }

    /// A rule on the clock, on weekdays.
    fn clock_rule(kind: Kind, from: &str, to: &str, hours: u16) -> Rule {
        let mut r = rule(&[kind], vec![]);
        r.when[0].clock = Some(Schedule {
            days: [true, true, true, true, true, false, false],
            from: from.into(),
            to: to.into(),
            hours,
            weeks: 1,
            date: String::new(),
            month_day: 0,
        });
        r.action = Action {
            skill: None,
            args: String::new(),
            prompt: "look".into(),
            place: Place::NewWorktree,
            ..r.action
        };
        r
    }

    fn one(r: Rule) -> Rules {
        Rules {
            rules: vec![r],
            ..Rules::default()
        }
    }

    /// The kinds that start, with the clock looked at a minute ago or not.
    fn look(s: &mut Store, r: &Rules, now: LocalTime, on_watch: bool) -> Vec<Kind> {
        let (fires, _) = s.saw_clock(r, now, None, on_watch, 0);
        fires.iter().map(|f| f.on).collect()
    }

    /// A new rule waits for its next time and starts there once, also after a restart.
    #[test]
    fn a_time_starts_once() {
        let r = one(clock_rule(Kind::ClockAt, "08:00", "", 0));
        r.check().unwrap();
        let mut s = Store::default();
        // Made at ten on Monday, for eight.
        s.clock_from_now(&Rules::default(), &r, at(10, 1, "10:00"));
        assert!(look(&mut s, &r, at(10, 1, "10:01"), true).is_empty());
        assert!(look(&mut s, &r, at(11, 2, "07:59"), true).is_empty());
        assert_eq!(look(&mut s, &r, at(11, 2, "08:00"), true), [Kind::ClockAt]);
        let mut s: Store = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(look(&mut s, &r, at(11, 2, "08:00"), false).is_empty());
        // The clock went back an hour.
        assert!(look(&mut s, &r, at(11, 2, "07:30"), true).is_empty());
        assert!(look(&mut s, &r, at(11, 2, "08:10"), true).is_empty());
        // Saturday and Sunday are not its days, and the next year counts on.
        assert!(look(&mut s, &r, at(15, 6, "08:00"), true).is_empty());
        assert!(look(&mut s, &r, at(16, 0, "08:00"), true).is_empty());
        let next = at(2_027_000, 1, "08:00");
        assert_eq!(look(&mut s, &r, next, true), [Kind::ClockAt]);
    }

    /// Closed at eight: it does not start later, and the run says why, once.
    #[test]
    fn a_missed_time_does_not_start_later() {
        let r = one(clock_rule(Kind::ClockAt, "08:00", "", 0));
        let mut s = Store::default();
        s.clock_from_now(&Rules::default(), &r, at(10, 1, "10:00"));
        assert!(look(&mut s, &r, at(11, 2, "15:20"), false).is_empty());
        assert!(look(&mut s, &r, at(11, 2, "15:21"), true).is_empty());
        let runs = view(&r, &s, |_| None).runs;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "Skipped, the app did not run at 08:00");
        // A restart over the minute is not a miss, and nor is an hour the change to
        // summer time skipped while the app was running.
        assert_eq!(look(&mut s, &r, at(12, 3, "08:01"), false).len(), 1);
        assert_eq!(look(&mut s, &r, at(13, 4, "08:30"), true).len(), 1);
    }

    /// One rule for each, looked at every day at its time from Monday 2026-12-28.
    #[test]
    fn a_rule_starts_on_its_weeks_its_day_of_the_month_or_its_date() {
        let starts = |kind, set: &dyn Fn(&mut Schedule)| {
            let mut r = clock_rule(kind, "08:00", "", 0);
            let clock = r.when[0].clock.as_mut().unwrap();
            clock.days = [true, false, false, false, false, false, false];
            set(clock);
            r.check().unwrap();
            let r = one(r);
            let mut s = Store::default();
            s.clock_from_now(&Rules::default(), &r, at(2_026_360, 0, "08:00"));
            let mut on = vec![];
            for n in 0..70 {
                let day = if n < 4 { 2_026_361 + n } else { 2_026_996 + n };
                let weekday = ((n + 1) % 7) as u8;
                if !look(&mut s, &r, at(day, weekday, "08:00"), true).is_empty() {
                    on.push(n);
                }
            }
            on
        };
        assert_eq!(starts(Kind::ClockAt, &|_| ()).len(), 10);
        let two = |c: &mut Schedule| {
            c.weeks = 2;
            // Any day of the first week will do.
            c.date = "2027-01-07".into();
        };
        assert_eq!(starts(Kind::ClockAt, &two), [7, 21, 35, 49, 63]);
        // The last workdays of December, January and February; the 31st of a month.
        assert_eq!(starts(Kind::ClockMonth, &|_| ()), [3, 32, 60]);
        assert_eq!(starts(Kind::ClockMonth, &|c| c.month_day = 31), [3, 34, 62]);
        let day = |c: &mut Schedule| c.date = "2027-01-01".into();
        assert_eq!(starts(Kind::ClockOnce, &day), [4]);
    }

    /// The day after it, a date is still told: there is no next one.
    #[test]
    fn a_date_the_app_slept_through_is_told() {
        let mut r = clock_rule(Kind::ClockOnce, "08:00", "", 0);
        r.when[0].clock.as_mut().unwrap().date = "2027-01-01".into();
        let r = one(r);
        let mut s = Store::default();
        s.clock_from_now(&Rules::default(), &r, at(2_026_360, 0, "08:00"));
        assert!(look(&mut s, &r, at(2_027_002, 0, "07:00"), false).is_empty());
        let runs = view(&r, &s, |_| None).runs;
        assert_eq!(runs[0].text, "Skipped, the app did not run at 08:00");
        assert!(look(&mut s, &r, at(2_027_003, 1, "09:00"), true).is_empty());
        assert_eq!(view(&r, &s, |_| None).runs.len(), 1);
    }

    #[test]
    fn a_reset_of_the_limit_starts_once() {
        let r = one(clock_rule(Kind::ClockLimit, "", "", 0));
        r.check().unwrap();
        let mut s = Store::default();
        s.clock_from_now(&Rules::default(), &r, at(11, 2, "10:00"));
        let mut tick = |now: &str, reset: Option<LocalTime>| {
            let (fires, _) = s.saw_clock(&r, at(11, 2, now), reset, true, 0);
            fires.len()
        };
        assert_eq!(tick("10:01", None), 0);
        assert_eq!(
            tick("10:02", Some(at(11, 2, "09:00"))),
            0,
            "before the rule"
        );
        assert_eq!(tick("14:00", Some(at(11, 2, "14:00"))), 1);
        assert_eq!(tick("14:01", Some(at(11, 2, "14:00"))), 0);
        // On Saturday it does not.
        let (fires, _) = s.saw_clock(&r, at(15, 6, "14:00"), Some(at(15, 6, "14:00")), true, 0);
        assert!(fires.is_empty());
    }

    #[test]
    fn every_few_hours_ends_at_the_last_time() {
        let r = one(clock_rule(Kind::ClockEvery, "09:00", "14:00", 2));
        r.check().unwrap();
        let mut s = Store::default();
        s.clock_from_now(&Rules::default(), &r, at(10, 1, "08:00"));
        let mut got = vec![];
        for m in minute("08:00").unwrap()..minute("23:59").unwrap() {
            let now = LocalTime {
                minute: m,
                ..at(10, 1, "08:00")
            };
            got.extend(look(&mut s, &r, now, true).iter().map(|_| m / 60));
        }
        assert_eq!(got, [9, 11, 13]);
    }

    #[test]
    fn a_rule_that_changed_or_was_switched_on_starts_from_now_and_others_do_not() {
        let on = one(clock_rule(Kind::ClockAt, "08:00", "", 0));
        let mut off = on.clone();
        off.rules[0].on = false;
        let mut s = Store::default();
        s.clock_from_now(&Rules::default(), &off, at(10, 1, "07:00"));
        assert!(
            look(&mut s, &off, at(10, 1, "08:00"), true).is_empty(),
            "it is off"
        );
        s.clock_from_now(&off, &on, at(10, 1, "10:00"));
        assert!(look(&mut s, &on, at(10, 1, "10:00"), true).is_empty());
        // Another name is no other time: a start that is due stays due.
        let mut named = on.clone();
        named.rules[0].name = "other".into();
        s.clock_from_now(&on, &named, at(11, 2, "08:00"));
        assert_eq!(look(&mut s, &named, at(11, 2, "08:00"), true).len(), 1);
    }

    #[test]
    fn a_clock_rule_takes_nothing_that_needs_a_pull_request() {
        let ok = clock_rule(Kind::ClockAt, "08:00", "", 0);
        let no = |f: &dyn Fn(&mut Rule), want: &str| {
            let mut r = ok.clone();
            f(&mut r);
            let why = r.check().unwrap_err();
            assert!(why.contains(want), "{why}");
        };
        no(&|r| r.when.push(when(Kind::PrOpened)), "not to two");
        no(&|r| r.when[0].clock = None, "needs a time");
        no(
            &|r| r.when[0].clock.as_mut().unwrap().days = [false; 7],
            "a day",
        );
        no(
            &|r| r.when[0].clock.as_mut().unwrap().from = "25:00".into(),
            "08:00",
        );
        no(&|r| r.when[0].kind = Kind::ClockEvery, "08:00");
        no(&|r| r.when[0].kind = Kind::ClockOnce, "2026-12-25");
        no(&|r| r.when[0].clock.as_mut().unwrap().weeks = 2, "a date");
        no(&|r| r.when[0].clock.as_mut().unwrap().weeks = 5, "weeks");
        no(&|r| r.action.prompt = "read {pr}".into(), "{pr}");
        no(&|r| r.action.place = Place::OwnWorktree, "no worktree");
        no(
            &|r| r.action.skill = Some("orchd:review".into()),
            "needs a pull request",
        );
        let asks = |test| move |r: &mut Rule| r.conditions.push(Condition { test, off: false });
        no(&|r| asks(Test::SessionNone)(r), "does not fit");
        no(&|r| asks(Test::Draft { is: true })(r), "does not fit");
        let mut every = clock_rule(Kind::ClockEvery, "09:00", "09:00", 2);
        assert!(every.check().is_err(), "it ends before it begins");
        every.when[0].clock.as_mut().unwrap().to = "17:00".into();
        every.when[0].clock.as_mut().unwrap().hours = 0;
        assert!(
            every.check().is_err(),
            "no hours between is a start each minute"
        );
    }

    /// The conditions hold for the clock too, and a limit on tries does not.
    #[test]
    fn the_clock_asks_the_conditions_and_makes_no_tries() {
        let mut r = clock_rule(Kind::ClockAt, "08:00", "", 0);
        r.conditions = vec![Condition {
            test: Test::MainFree,
            off: false,
        }];
        let fire = Fire {
            rule: r.id,
            on: Kind::ClockAt,
            subject: None,
            tracked: None,
            waited: None,
        };
        let s = Store::default();
        let free = Facts {
            main_free: true,
            ..Facts::default()
        };
        assert_eq!(s.decide(&r, &fire, &free), Ok(0));
        assert!(s.decide(&r, &fire, &Facts::default()).is_err());
    }

    fn story(n: u64) -> Story {
        Story {
            id: n.to_string(),
            key: format!("sc-{n}"),
            name: format!("story {n}"),
            kind: "bug".into(),
            labels: vec!["checkout".into()],
            owner: Owner::Nobody,
            epic: Some("9".into()),
            done: false,
            moved: "t1".into(),
        }
    }

    fn stories(n: std::ops::RangeInclusive<u64>) -> Vec<Story> {
        n.map(story).collect()
    }

    fn story_rule(kind: Kind, over: u32) -> Rule {
        let mut r = rule(&[kind], vec![]);
        r.when[0].watch = Some(Watch {
            id: "9".into(),
            name: "Checkout".into(),
            over,
        });
        r.action = Action {
            skill: None,
            args: String::new(),
            prompt: "do it".into(),
            place: Place::NewWorktree,
            ..action("")
        };
        r
    }

    fn only(r: Rule) -> (Uuid, Rules) {
        let id = r.id;
        let rules = Rules {
            rules: vec![r],
            ..Rules::default()
        };
        (id, rules)
    }

    fn texts(r: &Rules, s: &Store) -> Vec<(Option<String>, String)> {
        let runs = view(r, s, |_| None).runs;
        runs.into_iter().map(|v| (v.about, v.text)).collect()
    }

    #[test]
    fn stories_that_come_together_wait_and_go_in_order() {
        let (id, r) = only(story_rule(Kind::StoryAdded, 0));
        let mut s = Store::default();
        let epic = List::Epic("9".into());
        assert!(!s.saw_stories(&r, &epic, &stories(1..=2), true, 0));
        assert!(s.queued().is_empty(), "what was there starts nothing");
        assert!(s.saw_stories(&r, &epic, &stories(1..=40), true, 0));
        assert!(!s.saw_stories(&r, &epic, &stories(1..=40), true, 0));
        assert_eq!(s.runs[&id].len(), 38, "none fell off the end");
        let first = s.next_waiting(id).unwrap();
        assert_eq!(first.key().as_deref(), Some("sc-3"));
        s.drop_run(id, first.waited.unwrap());
        assert_eq!(s.next_waiting(id).unwrap().key().as_deref(), Some("sc-4"));
        // Off, and nothing starts when it is switched on again.
        let mut off = r.clone();
        off.rules[0].on = false;
        s.keep_only(&off);
        assert!(s.queued().is_empty());
        assert!(!s.saw_stories(&r, &epic, &stories(1..=50), true, 0));
    }

    /// The decision of 2026-12-26: nothing starts later. An added story says nothing, the
    /// others leave a run you can start yourself.
    #[test]
    fn what_came_while_the_app_was_closed_does_not_start() {
        let epic = List::Epic("9".into());
        let (_, r) = only(story_rule(Kind::StoryAdded, 0));
        let mut s = Store::default();
        s.saw_stories(&r, &epic, &stories(1..=1), false, 0);
        assert!(!s.saw_stories(&r, &epic, &stories(1..=3), false, 0));
        assert!(s.runs.is_empty());

        let (_, r) = only(story_rule(Kind::StoryState, 0));
        let state = List::State("9".into());
        let mut s = Store::default();
        s.saw_stories(&r, &state, &stories(1..=1), false, 0);
        assert!(s.saw_stories(&r, &state, &stories(1..=2), false, 0));
        assert!(s.queued().is_empty());
        let run = view(&r, &s, |_| None).runs.remove(0);
        assert_eq!(run.text, "Skipped, the app did not run");
        assert!(run.again);
    }

    #[test]
    fn a_story_that_comes_back_to_a_state_is_news() {
        let (id, r) = only(story_rule(Kind::StoryState, 0));
        let state = List::State("9".into());
        let mut s = Store::default();
        s.saw_stories(&r, &state, &stories(1..=1), true, 0);
        let mut again = story(1);
        again.moved = "t2".into();
        assert!(s.saw_stories(&r, &state, &[again], true, 0));
        assert_eq!(s.next_waiting(id).unwrap().on, Kind::StoryState);
    }

    /// One run for the lot, once for each time it goes over.
    #[test]
    fn an_epic_that_goes_over_its_number_is_one_run_with_every_open_story() {
        let mut one = story_rule(Kind::EpicOver, 3);
        one.action.prompt = "epic {epic}: {stories}".into();
        assert_eq!(one.check(), Ok(()));
        let act = one.action.clone();
        let (id, r) = only(one);
        let epic = List::Epic("9".into());
        let mut s = Store::default();
        s.saw_stories(&r, &epic, &stories(1..=3), true, 0);
        let mut five = stories(1..=5);
        five[0].done = true;
        assert!(s.saw_stories(&r, &epic, &five, true, 0));
        // While it waits, a sixth joins it.
        five.push(story(6));
        assert!(!s.saw_stories(&r, &epic, &five, true, 0));
        assert_eq!(
            texts(&r, &s),
            [(Some("Checkout".into()), "Waits for its turn".into())]
        );
        let fire = s.next_waiting(id).unwrap();
        assert_eq!(fire.key(), None, "no limit on how often");
        assert_eq!(
            act.line(Agent::Claude, None, fire.tracked.as_ref()),
            "epic 9: 2, 3, 4, 5, 6"
        );
        s.drop_run(id, fire.waited.unwrap());
        assert!(!s.saw_stories(&r, &epic, &stories(1..=2), true, 0));
        assert!(s.saw_stories(&r, &epic, &stories(1..=4), true, 0));
    }

    #[test]
    fn a_story_answers_its_conditions() {
        let epic = |id: &str| Watch {
            id: id.into(),
            name: "Checkout".into(),
            over: 0,
        };
        let f = Facts {
            story: Some(story(1)),
            ..Facts::default()
        };
        let holds = |t: Test| rule(&[Kind::StoryAdded], vec![t]).refusal(&f, None);
        let kind = |is, kind: &str| Test::StoryType {
            is,
            kind: kind.into(),
        };
        let label = |is, label: &str| Test::StoryLabel {
            is,
            label: label.into(),
        };
        for yes in [
            kind(true, "Bug"),
            kind(false, "chore"),
            label(true, "checkout"),
            label(false, "x"),
            Test::StoryOwner { is: Owner::Nobody },
            Test::StoryEpic {
                is: true,
                watch: epic("9"),
            },
        ] {
            assert_eq!(holds(yes.clone()), None, "{yes:?}");
        }
        assert_eq!(holds(kind(true, "chore")).unwrap(), "the story is a bug");
        assert!(holds(Test::StoryOwner { is: Owner::Me }).is_some());
        assert!(holds(Test::StoryEpic {
            is: true,
            watch: epic("8")
        })
        .is_some());
    }

    #[test]
    fn a_rule_about_stories_is_refused_what_only_a_pull_request_has() {
        let why = |kind, change: &dyn Fn(&mut Rule)| {
            let mut r = story_rule(kind, 3);
            assert_eq!(r.check(), Ok(()));
            change(&mut r);
            r.check().expect_err("refused")
        };
        let added = Kind::StoryAdded;
        assert!(why(added, &|r| r.when[0].watch = None).contains("epic"));
        assert!(why(added, &|r| r.action.prompt = "{pr}".into()).contains("{story}"));
        assert!(why(added, &|r| r.when.push(when(Kind::PrOpened))).contains("not to two"));
        assert!(why(added, &|r| r.action.skill = Some("orchd:review".into())).contains("needs"));
        let over = Kind::EpicOver;
        assert!(why(over, &|r| r.action.place = Place::OwnWorktree).contains("worktree"));
        assert!(why(over, &|r| r.action.prompt = "{story}".into()).contains("{epic}"));
        assert!(why(over, &|r| r.conditions.push(Condition {
            test: Test::SessionNone,
            off: false
        }))
        .contains("fit"));
    }

    fn stack_rule(text: &str, labels: Option<(&str, &str)>) -> Rule {
        let mut r = rule(&[Kind::PrParentMerged], vec![]);
        r.when[0].parent_text = Some(text.into());
        r.action.labels = labels.map(|(remove, add)| Labels {
            remove: remove.into(),
            add: add.into(),
        });
        r
    }

    /// An open PR whose description says what it is built on.
    fn on_top_of(n: u64, below: u64) -> Pr {
        Pr {
            mentions: vec![("Slipstream of".into(), below)],
            ..pr(n, Checks::Passing, "a")
        }
    }

    #[test]
    fn a_merge_is_told_to_every_pr_above_it() {
        let (_, r) = only(stack_rule("slipstream of", None));
        let mut s = Store::default();
        let all = [
            pr(1, Checks::Passing, "a"),
            on_top_of(2, 1),
            on_top_of(3, 2),
            pr(4, Checks::Passing, "a"),
        ];
        s.saw_prs(&r, &all);
        assert!(
            s.saw_stacks(&r, &all, &[]).is_empty(),
            "all of them are open"
        );
        let left = &all[1..];
        s.saw_prs(&r, left);
        assert_eq!(s.saw_stacks(&r, left, &[]), [1]);
        // Also through a restart.
        let mut s: Store = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        let fires = s.saw_below(&r, left, 1, Some(PrOutcome::Merged));
        assert_eq!(
            said(&fires),
            [(Kind::PrParentMerged, 2), (Kind::PrParentMerged, 3)]
        );
        // The description still names it, and that is no news any more.
        assert!(s.saw_stacks(&r, left, &[]).is_empty());
        assert!(s.saw_below(&r, left, 1, Some(PrOutcome::Merged)).is_empty());
    }

    /// The two of a stack that merge between two polls, whichever is asked first.
    #[test]
    fn two_merges_in_one_poll_are_told_twice() {
        for order in [[1, 2], [2, 1]] {
            let (_, r) = only(stack_rule("Slipstream of", None));
            let mut s = Store::default();
            let all = [
                pr(1, Checks::Passing, "a"),
                on_top_of(2, 1),
                on_top_of(3, 2),
            ];
            s.saw_prs(&r, &all);
            s.saw_stacks(&r, &all, &[]);
            let left = &all[2..];
            s.saw_prs(&r, left);
            assert_eq!(s.saw_stacks(&r, left, &[]), [2]);
            // The poller asks the first one's end too: it left the list with a worktree.
            for n in order {
                let fires = s.saw_below(&r, left, n, Some(PrOutcome::Merged));
                assert_eq!(said(&fires), [(Kind::PrParentMerged, 3)], "{order:?}");
            }
        }
    }

    /// A colleague's PR is in no poll of yours, so whether it was open is asked.
    #[test]
    fn a_pr_that_had_merged_before_it_was_seen_open_is_no_news() {
        let (_, r) = only(stack_rule("Slipstream of", None));
        let mut s = Store::default();
        let mine = [on_top_of(2, 9), on_top_of(3, 8)];
        s.saw_prs(&r, &mine);
        assert_eq!(s.saw_stacks(&r, &mine, &[]), [8, 9]);
        assert!(s
            .saw_below(&r, &mine, 9, Some(PrOutcome::Merged))
            .is_empty());
        assert!(s.saw_below(&r, &mine, 8, None).is_empty());
        assert_eq!(s.saw_stacks(&r, &mine, &[]), [8]);
        let fires = s.saw_below(&r, &mine, 8, Some(PrOutcome::Merged));
        assert_eq!(said(&fires), [(Kind::PrParentMerged, 3)]);
    }

    /// Git and the base branch need no text, and a text of one rule is not of another.
    #[test]
    fn a_stack_is_known_from_git_and_a_text_counts_for_its_own_rule() {
        let mut r = Rules {
            rules: vec![stack_rule("", None), stack_rule("on top of", None)],
            ..Rules::default()
        };
        r.rules[0].when[0].base = Some(pr(1, Checks::Passing, "a").base_ref);
        let texted = Pr {
            mentions: vec![("This is on top of".into(), 1)],
            ..pr(3, Checks::Passing, "a")
        };
        let all = [
            Pr {
                children: vec![4],
                ..pr(1, Checks::Passing, "a")
            },
            pr(2, Checks::Passing, "a"),
            texted,
            pr(4, Checks::Passing, "a"),
        ];
        let mut s = Store::default();
        s.saw_prs(&r, &all);
        s.saw_stacks(&r, &all, &[(2, 1)]);
        // It merged, and its branch went with it.
        let left = &all[1..];
        s.saw_prs(&r, left);
        assert_eq!(s.saw_stacks(&r, left, &[]), [1]);
        let fires = s.saw_below(&r, left, 1, Some(PrOutcome::Merged));
        let of = |i: usize| -> Vec<u64> {
            let id = r.rules[i].id;
            let mine = fires.iter().filter(|f| f.rule == id);
            mine.map(|f| f.subject.as_ref().unwrap().number).collect()
        };
        assert_eq!(of(0), [2, 4]);
        assert_eq!(of(1), [2, 3, 4]);
        // One that closed without a merge says nothing.
        let mut s = Store::default();
        s.saw_prs(&r, &all);
        s.saw_stacks(&r, &all, &[(2, 1)]);
        assert!(s.saw_below(&r, left, 1, Some(PrOutcome::Closed)).is_empty());
    }

    #[test]
    fn labels_change_only_where_there_is_something_to_change() {
        let with = |labels: &[&str]| {
            Subject::of_pr(
                &Pr {
                    labels: labels.iter().map(|l| l.to_string()).collect(),
                    ..pr(1, Checks::Passing, "a")
                },
                &[],
            )
        };
        let swap = stack_rule("", Some(("Slipstream (2x)", "Slipstream")));
        assert_eq!(swap.check(), Ok(()));
        let labels = swap.action.labels.clone().unwrap();
        let fire = |s| Fire {
            rule: swap.id,
            on: Kind::PrParentMerged,
            ..of(s)
        };
        let s = Store::default();
        let f = Facts::default();
        assert_eq!(
            s.decide(&swap, &fire(with(&["slipstream (2X)"])), &f),
            Ok(0)
        );
        let Err(Outcome::Skipped { why }) = s.decide(&swap, &fire(with(&["Slipstream"])), &f)
        else {
            panic!("it swapped a label that is not there");
        };
        assert_eq!(why, "it does not have the label Slipstream (2x)");
        assert_eq!(
            labels.applied(&["bugfix".into(), "Slipstream (2x)".into()]),
            ["bugfix", "Slipstream"]
        );
        assert_eq!(
            labels.done(),
            "Changed the label Slipstream (2x) to Slipstream"
        );
        let add = stack_rule("", Some(("", "x"))).action.labels.unwrap();
        assert_eq!(add.refusal(&with(&[])), None);
        assert_eq!(
            add.refusal(&with(&["X"])).unwrap(),
            "it has the label X".replace('X', "x")
        );

        let why = |r: Rule| r.check().unwrap_err();
        assert!(why(stack_rule("", Some(("", " ")))).contains("needs a label"));
        assert!(why(stack_rule("", Some(("a", "a")))).contains("different"));
        let mut merged = stack_rule("", Some(("a", "b")));
        merged.when.push(when(Kind::PrMerged));
        assert!(why(merged).contains("open pull request"));
    }

    /// The counts were kept by number before a story had one, and a file keeps them.
    #[test]
    fn counts_from_an_older_file_are_still_read() {
        let id = Uuid::new_v4();
        let old = format!(r#"{{"counts":{{"{id}":{{"7":2}}}}}}"#);
        let s: Store = serde_json::from_str(&old).unwrap();
        assert_eq!(s.count(id, "7"), 2);
    }
}
