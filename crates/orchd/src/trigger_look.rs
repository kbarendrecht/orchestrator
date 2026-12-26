//! Looking at the tracker for the automation rules.
//!
//! `crate::trigger` decides what a look means. This asks, through the
//! [`crate::tracker`] seam, and only while a rule wants to know: without one, no
//! request leaves the machine.

use anyhow::{Context, Result};
use std::collections::BTreeSet;
use std::sync::Arc;

use crate::proc::run_blocking;
use crate::state::{now_ms, AppState};
use crate::tracker::{self, Board, List, Reader, Story};
use crate::trigger::{Kind, Rule, Tracked};

/// Longer than this between two looks, and nobody was watching: the computer slept.
const GAP_MS: u64 = 150_000;

/// What the poller keeps between two looks.
#[derive(Default)]
pub struct Watcher {
    /// Signed in once and not each minute, because that runs the checkout's environment
    /// tool. Dropped at a failure, so a new token is picked up.
    reader: Option<Arc<dyn Reader>>,
    /// The lists seen since the app started, so what is new in them came while it ran.
    /// **Not the lists of the last look**: a minute without a network loses nothing.
    seen: BTreeSet<String>,
    looked_ms: u64,
}

/// Ask for every list the rules want, each once.
pub async fn look(app: &Arc<AppState>, w: &mut Watcher) {
    let lists = app.inner.read().await.trigger_rules.lists();
    if now_ms().saturating_sub(w.looked_ms) > GAP_MS {
        w.seen.clear();
    }
    w.looked_ms = now_ms();
    w.seen.retain(|k| lists.iter().any(|l| l.key() == *k));
    let mut trouble = None;
    let mut found = Vec::new();
    if !lists.is_empty() {
        let (reader, cfg) = (w.reader.clone(), app.cfg.clone());
        let asked = run_blocking("asking the tracker", move || ask(reader, &cfg, lists)).await;
        (w.reader, found, trouble) = asked.unwrap_or_else(|e| (None, vec![], Some(e)));
        w.looked_ms = now_ms();
    }
    let trouble = trouble.map(|e| format!("{e:#}"));
    let changed = {
        let mut inner = app.inner.write().await;
        let noted = inner.with_triggers("a look at the tracker", |s, rules| {
            let mut noted = false;
            for (list, stories) in &found {
                let on_watch = !w.seen.insert(list.key());
                noted |= s.saw_stories(rules, list, stories, on_watch, now_ms());
            }
            s.forget_lists(rules);
            noted
        });
        let news = inner.tracker_trouble != trouble;
        if let Some(why) = trouble.as_ref().filter(|_| news) {
            tracing::warn!("the automation rules cannot read the tracker: {why}");
        }
        inner.tracker_trouble = trouble;
        noted || news
    };
    if changed {
        app.notify().await;
    }
}

type Asked = (
    Option<Arc<dyn Reader>>,
    Vec<(List, Vec<Story>)>,
    Option<anyhow::Error>,
);

/// What was answered before a failure still counts. The rest waits for the next look.
fn ask(
    reader: Option<Arc<dyn Reader>>,
    cfg: &crate::config::Config,
    lists: BTreeSet<List>,
) -> Asked {
    let mut found = Vec::new();
    let reader = match reader.map_or_else(|| tracker::open(cfg).map(Arc::from), Ok) {
        Ok(reader) => reader,
        Err(e) => return (None, found, Some(e)),
    };
    for list in lists {
        match reader.stories(&list) {
            Ok(stories) => found.push((list, stories)),
            Err(e) => return (None, found, Some(e)),
        }
    }
    (Some(reader), found, None)
}

/// Ask one thing for the page, signed in for the occasion.
async fn once<T: Send + 'static>(
    app: &Arc<AppState>,
    f: impl FnOnce(&dyn Reader) -> Result<T> + Send + 'static,
) -> Result<T> {
    let cfg = app.cfg.clone();
    run_blocking("asking the tracker", move || {
        let reader = tracker::open(&cfg)?;
        f(reader.as_ref())
    })
    .await?
}

pub async fn board(app: &Arc<AppState>) -> Result<Board> {
    once(app, |r| r.board()).await
}

/// The stories `rule` watches now, which is what "Run now" can be pressed for.
pub async fn stories_of(app: &Arc<AppState>, rule: &Rule) -> Result<Vec<Story>> {
    let on = rule.when.iter().filter(|t| !t.off);
    let lists: BTreeSet<List> = on.filter_map(|t| t.list()).collect();
    once(app, move |r| {
        let mut all: Vec<Story> = Vec::new();
        for list in &lists {
            for s in r.stories(list)? {
                if !all.iter().any(|a| a.key == s.key) {
                    all.push(s);
                }
            }
        }
        Ok(all)
    })
    .await
}

/// The epic of `rule` with the stories it has now.
pub async fn epic_of(app: &Arc<AppState>, rule: &Rule) -> Result<Tracked> {
    let mut on = rule.when.iter().filter(|t| !t.off);
    let watch = on
        .find(|t| t.kind == Kind::EpicOver)
        .and_then(|t| t.watch.clone())
        .context("the rule watches no epic")?;
    let list = List::Epic(watch.id.clone());
    let stories = once(app, move |r| r.stories(&list)).await?;
    Ok(Tracked::epic(&watch, &stories))
}
