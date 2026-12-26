//! The tracker seam: what the daemon itself reads of a tracker.
//!
//! The same shape as [`crate::forge`]. Everything above this module talks about a
//! story, an epic and a state, with ids that are **text**, because Linear spells one
//! `ENG-123` where Shortcut has a number. [`shortcut`] is the only [`Reader`] today, and
//! a second tracker is a sibling of it and an arm in [`open`].
//!
//! **Reads only.** Writing a story is the agent's work, through the MCP server the repo
//! configured, in a pane you can see.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::{Config, StoryLink, Tracker};

mod shortcut;

/// Something with a name you pick from a list: an epic, or a state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts", rename = "Listed")
)]
pub struct Named {
    pub id: String,
    pub name: String,
}

/// Whose a story is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts", rename = "StoryOwner")
)]
pub enum Owner {
    Me,
    Nobody,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Story {
    /// What the tracker calls it, `4312` or `ENG-123`.
    pub id: String,
    /// How a branch or a commit names it, `sc-4312`. Made of what a worktree name may
    /// hold.
    pub key: String,
    /// For the eye. Never typed into a session: somebody else wrote it.
    pub name: String,
    /// `bug`, `feature`, `chore`, in the tracker's own word.
    pub kind: String,
    pub labels: Vec<String>,
    pub owner: Owner,
    pub epic: Option<String>,
    pub done: bool,
    /// When it came into its state, as the tracker writes it. Compared, never read.
    pub moved: String,
}

/// One question to the tracker.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum List {
    /// Every story in an epic.
    Epic(String),
    /// The stories that are yours and not done.
    Mine,
    /// The stories that came into a state in the last day and are still in it. Not all
    /// of them: "Done" holds every story there ever was.
    State(String),
}

impl List {
    /// The name this list has in a file.
    pub fn key(&self) -> String {
        match self {
            List::Epic(id) => format!("epic:{id}"),
            List::Mine => "mine".into(),
            List::State(id) => format!("state:{id}"),
        }
    }
}

/// What a rule can choose from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts", rename = "TrackerBoard")
)]
pub struct Board {
    /// The epics that are not done.
    pub epics: Vec<Named>,
    pub states: Vec<Named>,
}

/// Reads as one person on one tracker. Every method blocks on `curl`, so a caller wraps
/// it in `run_blocking`.
pub trait Reader: Send + Sync {
    /// How a story's name in a text becomes a link.
    fn link(&self) -> Result<StoryLink>;
    fn stories(&self, list: &List) -> Result<Vec<Story>>;
    fn board(&self) -> Result<Board>;
}

/// Whether the daemon can read `tracker` itself. Any tracker works for the agents.
pub fn readable(tracker: &Tracker) -> bool {
    shortcut::is(tracker)
}

/// Sign in to the checkout's tracker. Blocks: it reads the checkout's environment for
/// the token and asks the tracker who that is.
pub fn open(cfg: &Config) -> Result<Box<dyn Reader>> {
    let tracker = cfg
        .tracker
        .as_ref()
        .context("this project has no tracker")?;
    if !readable(tracker) {
        bail!("the app cannot read {} itself", tracker.mcp_server);
    }
    let var = tracker.token_env.as_deref().unwrap_or(shortcut::TOKEN_ENV);
    let checkout = crate::env_source::read(cfg.env_source, &cfg.main_checkout);
    let token = crate::config::resolve_token(&checkout, var)?;
    Ok(Box::new(shortcut::Shortcut::sign_in(token)?))
}
