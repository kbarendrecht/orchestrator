//! Shortcut, over its REST API v3.
//!
//! The field names are from its published OpenAPI file, read on 2026-12-26. The limit is
//! 200 requests a minute.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::Path;

use super::{Board, List, Named, Owner, Reader, Story};
use crate::config::{StoryLink, Tracker};

/// The variable its own MCP server's documentation uses, when the config names none.
pub const TOKEN_ENV: &str = "SHORTCUT_API_TOKEN";
const API: &str = "https://api.app.shortcut.com/api/v3";
/// **Shortcut is the one tracker with a ref format of its own**: its git integration
/// links `sc-<id>` wherever a branch, a commit or a PR title has it.
const PREFIX: &str = "sc-";
const DAY: u64 = 86_400;

/// By the server name, or the host the default config writes.
pub fn is(tracker: &Tracker) -> bool {
    tracker.mcp_server.eq_ignore_ascii_case("shortcut") || tracker.host == "app.shortcut.com"
}

pub struct Shortcut {
    token: String,
    me: String,
    workspace: String,
}

impl Shortcut {
    pub fn sign_in(token: String) -> Result<Self> {
        let member = call(&token, "/member", None)?;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let me = text(&member["id"]);
        if me.is_empty() {
            bail!("Shortcut did not say whose token this is");
        }
        Ok(Shortcut {
            token,
            me,
            workspace: text(&member["workspace2"]["url_slug"]),
        })
    }

    fn rows(&self, path: &str, body: Option<Value>) -> Result<Vec<Value>> {
        match call(&self.token, path, body)? {
            Value::Array(rows) => Ok(rows),
            _ => bail!("Shortcut answered {path} with something that is not a list"),
        }
    }
}

impl Reader for Shortcut {
    fn link(&self) -> Result<StoryLink> {
        link_for(&self.workspace)
    }

    fn stories(&self, list: &List) -> Result<Vec<Story>> {
        let search = |body| self.rows("/stories/search", Some(body));
        let day_ago = iso(now().saturating_sub(DAY));
        let rows = match list {
            List::Epic(id) => self.rows(&format!("/epics/{}/stories", number(id)?), None)?,
            List::Mine => search(json!({
                "archived": false,
                "owner_id": self.me,
                "workflow_state_types": ["backlog", "unstarted", "started"],
            }))?,
            List::State(id) => search(json!({
                "archived": false,
                "workflow_state_id": number(id)?,
                "updated_at_start": day_ago,
            }))?,
        };
        let mut out: Vec<Story> = rows
            .iter()
            .filter(|r| r["archived"] != true)
            .filter_map(|r| story(r, &self.me))
            .collect();
        if matches!(list, List::State(_)) {
            // Changed today is not moved today. Both are UTC in one spelling, so the
            // text sorts as the time does.
            out.retain(|s| s.moved >= day_ago);
        }
        Ok(out)
    }

    fn board(&self) -> Result<Board> {
        let named = |r: &Value| {
            Some(Named {
                id: r["id"].as_u64()?.to_string(),
                name: r["name"].as_str()?.to_string(),
            })
        };
        let mut epics: Vec<Named> = self
            .rows("/epics", None)?
            .iter()
            .filter(|e| e["archived"] != true && e["completed"] != true)
            .filter_map(named)
            .collect();
        epics.sort_by_key(|e| e.name.to_lowercase());
        let flows = self.rows("/workflows", None)?;
        let mut states = Vec::new();
        for flow in &flows {
            for mut state in flow["states"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(named)
            {
                // Two workflows both have a "Done".
                if flows.len() > 1 {
                    let of = flow["name"].as_str().unwrap_or_default();
                    state.name = format!("{} ({of})", state.name);
                }
                states.push(state);
            }
        }
        Ok(Board { epics, states })
    }
}

/// An id that goes into a URL. A number, or it is not Shortcut's.
fn number(id: &str) -> Result<u64> {
    id.parse()
        .with_context(|| format!("{id:?} is not an id of Shortcut"))
}

/// `None` for a row without what makes it a story, rather than a rule about nothing.
fn story(r: &Value, me: &str) -> Option<Story> {
    let id = r["id"].as_u64()?.to_string();
    let texts = |v: &Value, of: fn(&Value) -> Option<&str>| -> Vec<String> {
        let rows = v.as_array().into_iter().flatten();
        rows.filter_map(of).map(str::to_string).collect()
    };
    let owners = texts(&r["owner_ids"], Value::as_str);
    let text = |k: &str| r[k].as_str().unwrap_or_default().to_string();
    Some(Story {
        key: format!("{PREFIX}{id}"),
        id,
        name: text("name"),
        kind: text("story_type"),
        labels: texts(&r["labels"], |l| l["name"].as_str()),
        owner: if owners.is_empty() {
            Owner::Nobody
        } else if owners.iter().any(|o| o == me) {
            Owner::Me
        } else {
            Owner::Other
        },
        epic: r["epic_id"].as_u64().map(|n| n.to_string()),
        done: r["completed"] == true,
        moved: text("moved_at"),
    })
}

/// One request; a body makes it a POST. **The token goes in on stdin**, for the reason
/// `forge::github::graphql` gives: an argv is readable by every process here.
fn call(token: &str, path: &str, body: Option<Value>) -> Result<Value> {
    let mut argv: Vec<String> = [
        "curl",
        "-sS",
        "--fail-with-body",
        "--max-time",
        "20",
        "-H",
        "@-",
        "-H",
        "User-Agent: orchd",
    ]
    .map(String::from)
    .into();
    if let Some(body) = body {
        argv.extend([
            "-H".into(),
            "Content-Type: application/json".into(),
            "--data-binary".into(),
            body.to_string(),
        ]);
    }
    argv.push(format!("{API}{path}"));
    let out = orchd_base::proc::run_bounded_with_input(
        Path::new("/"),
        30,
        &argv,
        "the Shortcut API request",
        Some(format!("Shortcut-Token: {token}\n").into_bytes()),
        &[],
        None,
    )?;
    if !out.status.success() {
        bail!(
            "Shortcut did not answer: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    serde_json::from_slice(&out.stdout).context("Shortcut answered with something unreadable")
}

/// The link for one workspace name. **Checked before it is spliced in**, since
/// the URL is handed to the OS opener.
fn link_for(slug: &str) -> Result<StoryLink> {
    let plain = !slug.is_empty()
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !plain {
        bail!("Shortcut gave no usable workspace name: {slug:?}");
    }
    Ok(StoryLink {
        prefix: PREFIX.into(),
        url: format!("https://app.shortcut.com/{slug}/story/{{id}}"),
    })
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Unix seconds as Shortcut writes a time. Hinnant's `civil_from_days`, the inverse of
/// the one in `crate::reviews`.
fn iso(secs: u64) -> String {
    let (days, left) = (secs / DAY, secs % DAY);
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let (h, m, s) = (left / 3600, left / 60 % 60, left % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_name_becomes_a_usable_link_and_nothing_else_does() {
        let link = link_for("acme").unwrap();
        assert!(link.usable());
        assert_eq!(link.url, "https://app.shortcut.com/acme/story/{id}");
        for bad in ["", "a/b", "x?y", "Up"] {
            assert!(link_for(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_row_becomes_a_story_with_text_ids_and_whose_it_is() {
        let row = json!({
            "id": 4312, "name": "Total is wrong", "story_type": "bug", "epic_id": 9,
            "labels": [{"name": "checkout"}], "owner_ids": ["me", "you"],
            "completed": false, "moved_at": "2026-12-26T08:00:00Z",
        });
        let s = story(&row, "me").unwrap();
        assert_eq!((s.id.as_str(), s.key.as_str()), ("4312", "sc-4312"));
        assert_eq!((s.owner, s.epic.as_deref()), (Owner::Me, Some("9")));
        assert_eq!(s.labels, ["checkout"]);
        assert_eq!(story(&row, "ada").unwrap().owner, Owner::Other);
        let nobody = story(&json!({"id": 1}), "me").unwrap();
        assert_eq!((nobody.owner, nobody.epic), (Owner::Nobody, None));
        assert!(story(&json!({"name": "no id"}), "me").is_none());
    }

    #[test]
    fn a_time_is_written_the_way_shortcut_writes_it() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(951_827_696), "2000-02-29T12:34:56Z");
        assert_eq!(iso(1_798_274_170), "2026-12-26T08:36:10Z");
    }
}
