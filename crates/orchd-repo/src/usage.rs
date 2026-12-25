//! How much of a subscription's current session limit is used, for each agent.
//!
//! **A percentage and a reset time, because that is all either of them gives.**
//! Neither says how many tokens the limit is. Claude Code hands its numbers to a
//! status line command and to nothing else (measured on 2.1.355: `rate_limits` is
//! absent until the first answer of the session, then holds `five_hour`), so the
//! daemon's settings carry one (`hooks::write_settings`). Codex writes them into its
//! rollouts, where any session on this machine leaves them.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The last thing an agent said about its limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts", rename = "UsageReading")
)]
pub struct Reading {
    /// Percent of the limit, rounded.
    pub used: u8,
    /// When the session limit starts again, in unix seconds.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub resets_at: u64,
}

impl Reading {
    /// The percentage as of `now` (unix seconds): nothing is used of a session that
    /// started again since, until an agent answers and says otherwise.
    pub fn at(&self, now: u64) -> u8 {
        if now >= self.resets_at {
            0
        } else {
            self.used
        }
    }

    fn of(percent: Option<&Value>, resets_at: Option<&Value>) -> Option<Self> {
        let used = percent?.as_f64()?.round().clamp(0.0, 100.0) as u8;
        // A number on both agents today; a float is read too.
        let resets_at = resets_at?.as_f64()? as u64;
        Some(Reading { used, resets_at })
    }
}

/// What a Claude Code status line was handed. `None` for an API key, and for a
/// session that has not had its first answer.
pub fn of_status_line(v: &Value) -> Option<Reading> {
    let w = v.pointer("/rate_limits/five_hour")?;
    Reading::of(w.get("used_percentage"), w.get("resets_at"))
}

/// How many rollouts are read. The newest holds the answer unless its session has
/// not had a turn yet.
const ROLLOUTS: usize = 5;
/// How much of a rollout's end is read. The limits come with every answer.
const TAIL: u64 = 512 * 1024;

/// What Codex last said, from the rollouts of any session on this machine.
///
/// Reads files, so callers reach it off the runtime.
pub fn codex() -> Option<Reading> {
    codex_in(&crate::codex::home()?.join("sessions"))
}

fn codex_in(sessions: &Path) -> Option<Reading> {
    // By modification time and not by the date in the path: a conversation resumed
    // today still writes to the day it began.
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    collect(sessions, 0, &mut found);
    found.sort_by(|a, b| b.cmp(a));
    found
        .iter()
        .take(ROLLOUTS)
        .filter_map(|(_, p)| last_limits(&tail(p)?))
        // RFC 3339 in UTC, all of one width, so the text sorts as the time does.
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r)
}

fn collect(dir: &Path, depth: u8, out: &mut Vec<(std::time::SystemTime, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let Ok(kind) = e.file_type() else { continue };
        // `sessions/YYYY/MM/DD/rollout-….jsonl`.
        if kind.is_dir() && depth < 3 {
            collect(&path, depth + 1, out);
        } else if kind.is_file() && crate::codex::rollout_id(&path).is_some() {
            if let Ok(at) = e.metadata().and_then(|m| m.modified()) {
                out.push((at, path));
            }
        }
    }
}

fn tail(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    f.take(TAIL).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn last_limits(lines: &str) -> Option<(String, Reading)> {
    lines
        .lines()
        .rev()
        .filter(|l| l.contains("\"rate_limits\""))
        .find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            let w = v.pointer("/payload/rate_limits/primary")?;
            let r = Reading::of(w.get("used_percent"), w.get("resets_at"))?;
            Some((v.get("timestamp")?.as_str()?.to_string(), r))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_status_line_says_what_is_used_and_nothing_before_the_first_answer() {
        assert_eq!(of_status_line(&json!({"version": "2.1.355"})), None);
        let r = of_status_line(&json!({"rate_limits": {
            "five_hour": {"used_percentage": 41.6, "resets_at": 1000},
            "seven_day": {"used_percentage": 99, "resets_at": 9000},
        }}))
        .unwrap();
        assert_eq!((r.at(999), r.at(1000)), (42, 0));
    }

    /// The newest answer wins, not the newest file: a session opened a moment ago
    /// has a rollout and no limits in it.
    #[test]
    fn codex_is_read_from_the_newest_answer() {
        let dir = std::env::temp_dir().join(format!("usage-{}", uuid::Uuid::new_v4()));
        let day = dir.join("2026/12/04");
        std::fs::create_dir_all(&day).unwrap();
        let put = |body: &str| {
            let name = format!("rollout-2026-12-04T00-00-00-{}.jsonl", uuid::Uuid::new_v4());
            std::fs::write(day.join(name), body).unwrap();
        };
        let line = |at: &str, used: f64| {
            json!({"timestamp": at, "type": "event_msg", "payload": {"type": "token_count",
                "rate_limits": {"primary": {"used_percent": used, "resets_at": 5000}}}})
            .to_string()
        };
        assert_eq!(codex_in(&dir), None);
        put(&[
            line("2026-12-04T10:00:00.000Z", 10.0),
            line("2026-12-04T12:00:00.000Z", 64.0),
        ]
        .join("\n"));
        put(&line("2026-12-04T11:00:00.000Z", 30.0));
        put(r#"{"timestamp":"2026-12-04T13:00:00.000Z","payload":{"rate_limits":null}}"#);
        assert_eq!(codex_in(&dir).unwrap().used, 64);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
