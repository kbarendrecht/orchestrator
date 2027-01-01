//! What a phone may ask of this host, by method name.
//!
//! **A list of methods and not a way to any route**, because a daemon's token opens a
//! shell. A request names its checkout by path: two projects both have a `#12`, and a
//! session's id says nothing about where it is. The checkout's own daemon then decides and
//! words the refusal, so a rule is in one place for the desktop and the phone.

use crate::loopback;
use crate::session_list::{At, Sessions};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

/// A worktree cut with no spare to claim is seconds.
const START: Duration = Duration::from_secs(60);
const ANSWER: Duration = Duration::from_secs(10);

#[derive(Debug, Deserialize)]
#[serde(tag = "method", content = "params")]
enum Method {
    /// The session list.
    #[serde(rename = "orchd.snapshot")]
    Snapshot {},
    /// The past conversations of one checkout. Asked for, because they are hundreds and
    /// the list is sent again with every change.
    #[serde(rename = "orchd.archived")]
    Archived { checkout: String },
    /// Go on with one of them.
    #[serde(rename = "orchd.resume")]
    Resume(Target),
    #[serde(rename = "orchd.start")]
    Start {
        checkout: String,
        r#in: Place,
        text: String,
        agent: Option<Value>,
        from: Option<String>,
    },
    #[serde(rename = "orchd.send")]
    Send {
        #[serde(flatten)]
        to: Target,
        text: String,
        from: Option<String>,
    },
    #[serde(rename = "orchd.queued")]
    Queued(Target),
    #[serde(rename = "orchd.take_back")]
    TakeBack {
        #[serde(flatten)]
        to: Target,
        line: Uuid,
    },
    #[serde(rename = "orchd.answer")]
    Answer {
        #[serde(flatten)]
        to: Target,
        ask: Uuid,
        answer: String,
        text: Option<String>,
    },
    #[serde(rename = "orchd.choose")]
    Choose {
        #[serde(flatten)]
        to: Target,
        question: Uuid,
        option: usize,
    },
    #[serde(rename = "orchd.interrupt")]
    Interrupt(Target),
    #[serde(rename = "orchd.thread")]
    Thread {
        #[serde(flatten)]
        to: Target,
        of: Option<String>,
        before: Option<u64>,
        after: Option<u64>,
    },
    #[serde(rename = "orchd.thread_tool")]
    ThreadTool {
        #[serde(flatten)]
        to: Target,
        of: Option<String>,
        at: u64,
        tool: String,
    },
    #[serde(rename = "orchd.draft")]
    Draft(Target),
    #[serde(rename = "orchd.draft_write")]
    DraftWrite {
        #[serde(flatten)]
        to: Target,
        rev: u32,
        text: String,
        from: Option<String>,
    },
    #[serde(rename = "orchd.draft_take")]
    DraftTake {
        #[serde(flatten)]
        to: Target,
        rev: u32,
    },
    #[serde(rename = "orchd.draft_put")]
    DraftPut {
        #[serde(flatten)]
        to: Target,
        rev: u32,
    },
}

#[derive(Debug, Deserialize)]
struct Target {
    checkout: String,
    session: Uuid,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Place {
    Main,
    Worktree,
}

/// A request to a checkout's daemon.
#[derive(Debug, PartialEq)]
struct Ask {
    checkout: String,
    route: String,
    body: Option<Value>,
    within: Duration,
}

impl Target {
    fn get(self, route: &str) -> Ask {
        self.ask(route, None)
    }

    fn post(self, route: &str, body: Value) -> Ask {
        self.ask(route, Some(body))
    }

    fn ask(self, route: &str, body: Option<Value>) -> Ask {
        Ask {
            route: format!("/api/session/{}/{route}", self.session),
            checkout: self.checkout,
            body,
            within: ANSWER,
        }
    }
}

impl Method {
    /// `None` for what the host answers itself.
    fn ask(self) -> Result<Option<Ask>, String> {
        Ok(Some(match self {
            Method::Snapshot {} => return Ok(None),
            Method::Archived { checkout } => Ask {
                checkout,
                route: "/api/state".into(),
                body: None,
                within: ANSWER,
            },
            Method::Resume(to) => Ask {
                within: START,
                ..to.post("resume", json!({}))
            },
            Method::Start {
                checkout,
                r#in,
                text,
                agent,
                from,
            } => {
                // The daemon starts a session without one, for the desktop.
                if text.trim().is_empty() {
                    return Err("write the first message, and the session starts with it".into());
                }
                let workspace = matches!(r#in, Place::Main).then_some(orchd::model::MAIN);
                Ask {
                    checkout,
                    route: "/api/spawn".into(),
                    body: Some(json!({
                        "workspace": workspace, "prompt": text, "agent": agent, "from": from,
                    })),
                    within: START,
                }
            }
            Method::Send { to, text, from } => {
                to.post("tell", json!({ "text": text, "from": from }))
            }
            Method::Queued(to) => to.get("queued"),
            Method::TakeBack { to, line } => {
                to.post(&format!("waiting/{line}/take-back"), json!({}))
            }
            Method::Answer {
                to,
                ask,
                answer,
                text,
            } => to.post(
                "answer",
                json!({ "ask": ask, "answer": answer, "text": text }),
            ),
            Method::Choose {
                to,
                question,
                option,
            } => to.post("choose", json!({ "question": question, "option": option })),
            Method::Interrupt(to) => to.post("interrupt", json!({})),
            Method::Thread {
                to,
                of,
                before,
                after,
            } => to.get(&with_query(
                "thread",
                &[
                    ("of", of),
                    ("before", before.map(|n| n.to_string())),
                    ("after", after.map(|n| n.to_string())),
                ],
            )),
            Method::ThreadTool { to, of, at, tool } => to.get(&with_query(
                "thread/tool",
                &[
                    ("of", of),
                    ("at", Some(at.to_string())),
                    ("tool", Some(tool)),
                ],
            )),
            Method::Draft(to) => to.get("draft"),
            Method::DraftWrite {
                to,
                rev,
                text,
                from,
            } => to.post("draft", json!({ "rev": rev, "text": text, "from": from })),
            Method::DraftTake { to, rev } => to.post("draft/take", json!({ "rev": rev })),
            Method::DraftPut { to, rev } => to.post("draft/put", json!({ "rev": rev })),
        }))
    }
}

/// Encoded, because `of` and `tool` are the phone's words in a request line this process
/// writes by hand.
fn with_query(route: &str, pairs: &[(&str, Option<String>)]) -> String {
    let mut out = route.to_string();
    let mut mark = '?';
    for (name, value) in pairs {
        let Some(value) = value else { continue };
        out.push(mark);
        out.push_str(name);
        out.push('=');
        for b in value.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
                out.push(b.into());
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        mark = '&';
    }
    out
}

/// The daemon of the checkout at `path`, or why it cannot be asked.
fn daemon_of(checkouts: Vec<At>, path: &str) -> Result<At, String> {
    let found = checkouts.into_iter().find(|c| c.path == path);
    let at = found.ok_or("that project is not open on the desktop any more")?;
    if !at.live {
        return Err(format!(
            "{} is down; reopen it on the desktop first",
            at.name
        ));
    }
    Ok(at)
}

/// Do what a phone asked. The error is the sentence to show.
pub async fn call(sessions: &Sessions, method: &str, params: Value) -> Result<Value, String> {
    let method: Method = serde_json::from_value(json!({ "method": method, "params": params }))
        .map_err(|e| format!("this desktop does not know that request: {e}"))?;
    let archive = matches!(method, Method::Archived { .. });
    let Some(ask) = method.ask()? else {
        return serde_json::to_value(&*sessions.list()).map_err(|e| e.to_string());
    };
    let at = daemon_of(sessions.checkouts(), &ask.checkout)?;
    orchd::proc::run_blocking("asking a checkout for a phone", move || {
        let to = loopback::To {
            port: at.port,
            token: &at.token,
        };
        let answer = loopback::call(to, &ask.route, ask.body.as_ref(), ask.within)?;
        if !archive {
            return Ok(answer);
        }
        Ok(json!({ "sessions": crate::session_list::archive(answer)? }))
    })
    .await
    .and_then(|answer| answer)
    .map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(method: &str, params: Value) -> Result<Option<Ask>, String> {
        serde_json::from_value::<Method>(json!({ "method": method, "params": params }))
            .map_err(|e| e.to_string())?
            .ask()
    }

    #[test]
    fn only_a_listed_method_is_a_request() {
        let refused = ask("orchd.shell", json!({})).unwrap_err();
        assert!(refused.contains("unknown variant"), "{refused}");
        assert_eq!(ask("orchd.snapshot", json!({})), Ok(None));
        // A session is an id and never a piece of a path.
        let id = json!({ "checkout": "/one", "session": "../../spawn" });
        assert!(ask("orchd.interrupt", id).is_err());
    }

    #[test]
    fn a_session_starts_with_its_first_message_or_not_at_all() {
        let start = |place: &str, text: &str| {
            let params = json!({ "checkout": "/one", "in": place, "text": text, "from": "Pixel" });
            ask("orchd.start", params)
        };
        assert!(start("main", " \n").is_err());
        let body = |place| start(place, "go").unwrap().unwrap().body.unwrap();
        assert_eq!(body("main")["workspace"], orchd::model::MAIN);
        assert_eq!(body("worktree")["workspace"], Value::Null);
        assert_eq!(body("worktree")["prompt"], "go");
        assert!(start("elsewhere", "go").is_err());
    }

    #[test]
    fn a_word_from_a_phone_stays_in_its_own_parameter() {
        let pairs = [
            ("of", Some("a b&at=1\r\nx: é".to_string())),
            ("before", None),
            ("at", Some("7".to_string())),
        ];
        assert_eq!(
            with_query("thread", &pairs),
            "thread?of=a%20b%26at%3D1%0D%0Ax%3A%20%C3%A9&at=7"
        );
    }
}
