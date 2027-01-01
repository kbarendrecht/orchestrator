//! Every open project's sessions as one list, for a device that is not this desktop.
//!
//! The page keeps a socket and a whole snapshot for each checkout. A phone gets one answer
//! over a relay that drops a message of about 1 MB, so the host follows the same sockets
//! and keeps only what a row draws: [`Row`] names every field that leaves this machine.
//!
//! **Nothing here knows [`crate::host`]**: the host says where its daemons are
//! ([`Sessions::set_checkouts`]), and the module graph stays free of a cycle.

use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{watch, Notify};
use tokio_tungstenite::tungstenite::Message;

/// The shortest time between two revisions. A working agent sends a snapshot for each
/// hook, and what follows a revision is a write in the relay's database.
const GAP: Duration = Duration::from_millis(500);
/// Between two tries at a daemon that does not answer.
const AGAIN: Duration = Duration::from_secs(1);
/// How much of a question's detail goes along. It can be a whole diff.
const DETAIL_MAX: usize = 4_000;

/// A checkout as the host has it, and where its daemon answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct At {
    pub path: String,
    pub name: String,
    pub port: u16,
    pub token: String,
    pub live: bool,
    pub badge: Badge,
}

/// What a checkout's badge is drawn from besides its name. An image is not in it: the
/// page loads that from this host, where a phone cannot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Badge {
    pub identicon: bool,
    pub band: Option<u8>,
    pub colour: Option<String>,
}

impl At {
    /// The same daemon: a restarted one has another token.
    fn is(&self, other: &At) -> bool {
        (&self.path, self.port, &self.token) == (&other.path, other.port, &other.token)
    }
}

/// What [`Sessions::list`] holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct List {
    /// Moves only when the rest would draw differently. Never goes back, a restart of the
    /// host included, so a device can keep the list and its number.
    pub rev: u64,
    pub checkouts: Vec<Project>,
}

impl List {
    pub fn find(&self, session: uuid::Uuid) -> Option<(&Project, &Row)> {
        self.checkouts.iter().find_map(|p| {
            let row = p.said.sessions.iter().find(|row| row.id == session)?;
            Some((p, row))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub path: String,
    pub name: String,
    /// Its daemon answers. When it does not, the rest is what it said last.
    pub live: bool,
    #[serde(flatten)]
    pub badge: Badge,
    #[serde(flatten)]
    pub said: Said,
}

/// The part of a daemon's snapshot that leaves this machine, under the snapshot's names.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Said {
    /// The session in main, which is what refuses a new one there.
    pub main_held_by: Option<Value>,
    pub several_in_main: bool,
    pub agents: Value,
    pub default_agent: Value,
    pub sessions: Vec<Row>,
    pub prs: Vec<Pr>,
}

/// One session. The nested ones go as they are, so what words a row for the page
/// (`stateLabel` in `web/js/core.js`) can word it for a phone.
///
/// **No age among them**: `waiting_ms` differs in every snapshot, and would move the
/// revision with nothing to see. `state` says since when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub id: uuid::Uuid,
    pub workspace: String,
    pub branch: Option<String>,
    pub title: Option<String>,
    /// The name you gave it, which a pass shows before its PR's title.
    pub name: Option<String>,
    pub agent: Value,
    pub state: Value,
    pub killed: Option<Value>,
    pub asleep: bool,
    pub interaction: Option<Value>,
    pub asking: Option<Value>,
    pub wants: Option<String>,
    pub queue: Value,
    pub refine: Option<Value>,
    pub review: Option<Value>,
    pub pass: Option<Value>,
    pub pr: Option<u64>,
    pub prs: Value,
    #[serde(default)]
    pub prs_unlinked: Vec<u64>,
    pub inbox: usize,
    pub draft: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pr {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub is_draft: bool,
    pub mergeable: String,
    pub checks: Value,
    pub workspace: Option<String>,
    pub session: Option<uuid::Uuid>,
}

/// The snapshot, for the fields [`Said`] is made of. No `flatten`: that builds the whole
/// snapshot in memory first, once for each hook.
#[derive(Deserialize)]
struct Snapshot {
    workspaces: Vec<Workspace>,
    several_in_main: bool,
    agents: Value,
    default_agent: Value,
    sessions: Vec<Row>,
    prs: Vec<Pr>,
}

#[derive(Deserialize)]
struct Workspace {
    is_main: bool,
    held_by: Option<Value>,
}

impl Said {
    /// Read off a snapshot, without the archive: that is hundreds of rows, and the page
    /// does not draw them in its rail either.
    fn read(snapshot: &str) -> serde_json::Result<Self> {
        let mut s: Snapshot = serde_json::from_str(snapshot)?;
        s.sessions.retain(|s| !s.is_archived());
        s.sessions.iter_mut().for_each(Row::cut_detail);
        let main = s.workspaces.into_iter().find(|w| w.is_main);
        Ok(Self {
            main_held_by: main.and_then(|w| w.held_by),
            several_in_main: s.several_in_main,
            agents: s.agents,
            default_agent: s.default_agent,
            sessions: s.sessions,
            prs: s.prs,
        })
    }
}

/// A conversation you can come back to, which is not in [`List`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Past {
    #[serde(flatten)]
    pub row: Row,
    /// Its age.
    pub created_ms: u64,
    pub resumable: bool,
    #[serde(skip_serializing)]
    has_transcript: bool,
}

/// How many of them a phone gets. The newest ones, which is where you look first.
const PAST_MAX: usize = 100;

/// A checkout's archive, newest first, from its daemon's state.
pub fn archive(state: Value) -> serde_json::Result<Vec<Past>> {
    #[derive(Deserialize)]
    struct State {
        sessions: Vec<Past>,
    }
    let State { sessions: mut past } = serde_json::from_value(state)?;
    // One that never had a turn has nothing to read (`isConversation` in `core.js`).
    past.retain(|p| p.row.is_archived() && p.has_transcript);
    past.sort_by_key(|p| p.created_ms);
    past.truncate(PAST_MAX);
    Ok(past)
}

impl Row {
    /// `isArchived` in `web/js/core.js`.
    fn is_archived(&self) -> bool {
        let state = self.state.get("state").and_then(Value::as_str);
        matches!(state, Some("archived" | "exited")) && self.killed.is_none() && !self.asleep
    }

    fn cut_detail(&mut self) {
        let Some(Value::String(detail)) =
            self.interaction.as_mut().and_then(|i| i.get_mut("detail"))
        else {
            return;
        };
        if let Some((at, _)) = detail.char_indices().nth(DETAIL_MAX) {
            detail.truncate(at);
            detail.push('…');
        }
    }
}

/// What was heard from a checkout's daemon.
struct Heard {
    from: At,
    said: Said,
    /// The socket it came over is still open.
    open: bool,
}

pub struct Sessions {
    checkouts: watch::Sender<Vec<At>>,
    heard: Mutex<HashMap<String, Heard>>,
    moved: Notify,
    list: watch::Sender<Arc<List>>,
}

impl Default for Sessions {
    fn default() -> Self {
        // The clock, because nothing keeps the last number of the host before this one. Two
        // revisions a second never catch up with it.
        let rev = orchd::sender::ms(std::time::SystemTime::now());
        let list = List {
            rev,
            ..List::default()
        };
        Self {
            checkouts: watch::Sender::new(Vec::new()),
            heard: Mutex::default(),
            moved: Notify::new(),
            list: watch::Sender::new(Arc::new(list)),
        }
    }
}

impl Sessions {
    /// The host's checkouts as they are now. Called from a plain thread too: the one that
    /// waits for a daemon to end.
    pub fn set_checkouts(&self, now: Vec<At>) {
        self.checkouts.send_replace(now);
        self.moved.notify_one();
    }

    pub fn checkouts(&self) -> Vec<At> {
        self.checkouts.borrow().clone()
    }

    pub fn list(&self) -> Arc<List> {
        self.list.borrow().clone()
    }

    /// The list, and when it moves.
    pub fn subscribe(&self) -> watch::Receiver<Arc<List>> {
        self.list.subscribe()
    }

    /// Follow every checkout's daemon until this is dropped.
    pub async fn run(self: Arc<Self>) {
        tokio::join!(self.clone().follow(), self.publish());
    }

    async fn follow(self: Arc<Self>) {
        let mut checkouts = self.checkouts.subscribe();
        let mut listening: Vec<(At, tokio::task::JoinSet<()>)> = Vec::new();
        loop {
            let now = checkouts.borrow_and_update().clone();
            listening.retain(|(at, _)| now.iter().any(|c| c.live && c.is(at)));
            for at in now.iter().filter(|c| c.live) {
                if !listening.iter().any(|(l, _)| l.is(at)) {
                    // A set, because one that is dropped ends its task.
                    let mut task = tokio::task::JoinSet::new();
                    task.spawn(self.clone().listen(at.clone()));
                    listening.push((at.clone(), task));
                }
            }
            self.heard()
                .retain(|path, _| now.iter().any(|c| c.path == *path));
            if checkouts.changed().await.is_err() {
                return;
            }
        }
    }

    async fn listen(self: Arc<Self>, at: At) {
        let mut said = false;
        loop {
            let why = match self.hear(&at, &mut said).await {
                Ok(()) => "it closed the socket".to_string(),
                Err(e) => format!("{e:#}"),
            };
            if let Some(h) = self.heard().get_mut(&at.path) {
                // A newer daemon may have spoken for this path since.
                h.open &= !h.from.is(&at);
            }
            self.moved.notify_one();
            // Once for an outage, or a daemon that stays away fills the log.
            if !std::mem::replace(&mut said, true) {
                tracing::warn!(checkout = %at.path, "no session list from its daemon: {why}");
            }
            tokio::time::sleep(AGAIN).await;
        }
    }

    async fn hear(&self, at: &At, said: &mut bool) -> anyhow::Result<()> {
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", at.port)).await?;
        let url = format!("ws://127.0.0.1:{}/ws/events?token={}", at.port, at.token);
        let (mut socket, _) = tokio_tungstenite::client_async(url, stream).await?;
        while let Some(message) = socket.next().await {
            let Message::Text(snapshot) = message? else {
                continue;
            };
            let heard = Heard {
                from: at.clone(),
                said: Said::read(&snapshot)?,
                open: true,
            };
            *said = false;
            self.heard().insert(at.path.clone(), heard);
            self.moved.notify_one();
        }
        Ok(())
    }

    async fn publish(&self) {
        loop {
            self.moved.notified().await;
            let checkouts = self.fold();
            self.list.send_if_modified(|list| {
                let differs = list.checkouts != checkouts;
                if differs {
                    let rev = list.rev + 1;
                    *list = Arc::new(List { rev, checkouts });
                }
                differs
            });
            tokio::time::sleep(GAP).await;
        }
    }

    fn fold(&self) -> Vec<Project> {
        let heard = self.heard();
        let project = |c: &At| {
            let h = heard.get(&c.path);
            Project {
                path: c.path.clone(),
                name: c.name.clone(),
                badge: c.badge.clone(),
                live: c.live && h.is_some_and(|h| h.open && h.from.is(c)),
                said: h.map(|h| h.said.clone()).unwrap_or_default(),
            }
        };
        self.checkouts.borrow().iter().map(project).collect()
    }

    /// Survives a panic under it, for the reason `host::locked` gives.
    fn heard(&self) -> MutexGuard<'_, HashMap<String, Heard>> {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchd::model::{Killed, Session, State};
    use serde_json::json;

    fn at(path: &str, token: &str) -> At {
        At {
            path: path.into(),
            name: path.trim_start_matches('/').into(),
            port: 1,
            token: token.into(),
            live: true,
            badge: Badge::default(),
        }
    }

    fn heard(from: &At, title: &str) -> Heard {
        let said = Said {
            default_agent: json!(title),
            ..Said::default()
        };
        Heard {
            from: from.clone(),
            said,
            open: true,
        }
    }

    /// Read from what a daemon really sends, so a field renamed there fails here: a missing
    /// optional one would otherwise be read as `None` and a phone would show nothing.
    #[tokio::test]
    async fn a_row_has_every_field_the_daemon_sends_under_that_name() {
        let (app, dir) = orchd::testutil::app("session-list");
        let put = |state: State, killed: Option<Killed>| {
            let mut s = Session::new(uuid::Uuid::new_v4(), "main".into(), dir.clone(), None);
            s.state = state;
            s.killed = killed;
            s
        };
        let live = put(State::Working, None);
        let gone = put(State::Exited, None);
        let asleep = {
            let mut s = put(State::Archived { resumable: true }, None);
            s.asleep = true;
            s
        };
        let kept = [live.id, asleep.id];
        for s in [live, gone, asleep] {
            app.inner.write().await.sessions.insert(s.id, s);
        }
        let sent = serde_json::to_value(app.snapshot().await).unwrap();
        let said = Said::read(&sent.to_string()).unwrap();

        let mut ids: Vec<_> = said.sessions.iter().map(|s| s.id).collect();
        ids.sort();
        let mut kept = kept.to_vec();
        kept.sort();
        assert_eq!(ids, kept, "the archive is not in a phone's list");
        for row in &said.sessions {
            let sent = sent["sessions"].as_array().unwrap();
            let sent = sent.iter().find(|s| s["id"] == json!(row.id)).unwrap();
            for (name, value) in serde_json::to_value(row).unwrap().as_object().unwrap() {
                assert_eq!(sent.get(name), Some(value), "{name}");
            }
        }

        let past = archive(sent.clone()).unwrap();
        assert!(past.is_empty(), "nothing was said in the one that ended");

        // The ages in a snapshot go on, and nothing a phone draws does.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let later = serde_json::to_string(&app.snapshot().await).unwrap();
        assert_eq!(Said::read(&later).unwrap(), said);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_archive_is_what_was_said_and_ended_newest_first() {
        let row = |age: u64, state: &str, said: bool| {
            json!({
                "id": uuid::Uuid::from_u128(age.into()), "workspace": "main", "agent": "claude",
                "state": { "state": state }, "asleep": false, "queue": {}, "prs": [],
                "inbox": 0, "draft": 0, "created_ms": age, "resumable": true,
                "has_transcript": said,
            })
        };
        let state = json!({ "sessions": [
            row(3, "exited", true), row(1, "archived", true), row(2, "exited", false),
            row(4, "working", true),
        ]});
        let ages: Vec<_> = archive(state)
            .unwrap()
            .iter()
            .map(|p| p.created_ms)
            .collect();
        assert_eq!(ages, [1, 3]);
    }

    #[test]
    fn a_long_detail_is_cut_between_two_characters() {
        let (app_row, long) = (
            json!({
                "id": uuid::Uuid::nil(), "workspace": "main", "agent": "claude",
                "state": {"state": "working"}, "asleep": false, "queue": {}, "prs": [],
                "inbox": 0, "draft": 0,
            }),
            "é".repeat(DETAIL_MAX + 1),
        );
        let mut row: Row = serde_json::from_value(app_row).unwrap();
        row.interaction = Some(json!({ "question": "?", "detail": long }));
        row.cut_detail();
        let detail = row.interaction.unwrap()["detail"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(detail.chars().count(), DETAIL_MAX + 1);
        assert!(detail.ends_with("é…"));
    }

    #[test]
    fn a_daemon_that_went_keeps_its_rows_and_only_its_own() {
        let list = Sessions::default();
        let (one, two) = (at("/one", "a"), at("/two", "b"));
        list.set_checkouts(vec![one.clone(), two.clone()]);
        assert!(list.fold().iter().all(|p| !p.live), "nothing was heard yet");
        for c in [&one, &two] {
            list.heard().insert(c.path.clone(), heard(c, &c.name));
        }
        let lives = |list: &Sessions| list.fold().iter().map(|p| p.live).collect::<Vec<_>>();
        assert_eq!(lives(&list), [true, true]);

        // Down, as the host says it: the rows stay and the other project is as it was.
        let down = At {
            live: false,
            ..two.clone()
        };
        list.set_checkouts(vec![one.clone(), down]);
        assert_eq!(lives(&list), [true, false]);
        assert_eq!(list.fold()[1].said.default_agent, json!("two"));

        // Restarted: what the old daemon said is no proof that the new one answers.
        list.set_checkouts(vec![one, at("/two", "c")]);
        assert_eq!(lives(&list), [true, false]);
    }

    #[tokio::test]
    async fn the_revision_moves_when_the_list_would_draw_differently() {
        let list = Arc::new(Sessions::default());
        let running = tokio::spawn(list.clone().run());
        let mut moved = list.list.subscribe();
        let first = moved.borrow_and_update().rev;
        let down = At {
            live: false,
            ..at("/one", "a")
        };
        list.set_checkouts(vec![down.clone()]);
        moved.changed().await.unwrap();
        assert_eq!(moved.borrow_and_update().rev, first + 1);

        list.set_checkouts(vec![down]);
        let quiet = tokio::time::timeout(GAP * 3, moved.changed()).await;
        assert!(quiet.is_err(), "the same list was announced again");
        running.abort();
    }
}
