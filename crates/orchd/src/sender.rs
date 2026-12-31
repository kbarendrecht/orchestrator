//! Which device sent a line, and the replies an agent suggests to one that is not a
//! desktop.
//!
//! **The transcript cannot say it**: a line the daemon types reads as typed, like any
//! other. So the daemon keeps what it typed for whom, and finds it again in the prompt the
//! agent wrote down. A line from this desktop names no device and is not kept.

use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// A line that waits until its session can take a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub id: Uuid,
    pub text: String,
    /// The device it came from. `None` for this desktop, and for the daemon's own notes.
    pub from: Option<String>,
}

impl Waiting {
    pub fn new(text: impl Into<String>, from: Option<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            text: text.into(),
            from,
        }
    }
}

impl From<String> for Waiting {
    fn from(text: String) -> Self {
        Self::new(text, None)
    }
}

impl From<&str> for Waiting {
    fn from(text: &str) -> Self {
        Self::new(text, None)
    }
}

/// Everything that waited, as the one turn it is typed in as.
pub fn together(lines: &[Waiting]) -> String {
    let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    texts.join("\n\n")
}

/// A line that was typed for a device.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Sent {
    pub from: String,
    /// How it begins, which with the time is enough to know it again.
    begins: String,
    at_ms: u64,
}

/// A half-typed line, one for each session and the same on every device.
///
/// **The desk's is not this one**: it is in the agent's own prompt box, and moves here or
/// back only by a press ([`crate::state::AppState::take_draft`]). Two that followed each
/// other would fight over one box.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Draft {
    pub text: String,
    pub from: Option<String>,
    /// Goes up with every change. A change made to an older one is refused, so nobody
    /// writes over words they have not seen.
    pub rev: u32,
}

impl Draft {
    /// Whether it was taken: `false` when `rev` is not the one that is here.
    pub fn change(&mut self, rev: u32, text: String, from: Option<String>) -> bool {
        if rev != self.rev {
            return false;
        }
        let rev = self.rev.wrapping_add(1).max(1);
        *self = Draft { text, from, rev };
        true
    }

    /// `line` was sent. The draft it was goes with it, on every device.
    pub fn was_sent(&mut self, line: &str) {
        if !self.text.is_empty() && self.text.trim() == line.trim() {
            self.change(self.rev, String::new(), None);
        }
    }
}

/// How many are kept for a session. The oldest prompts then read as sent from here.
const KEPT: usize = 200;
const BEGINS: usize = 200;
/// How long after it was typed the agent may have written it down.
const WITHIN_MS: u64 = 60_000;
/// The two clocks are one machine's, and the agent's is rounded.
const ROUNDED_MS: u64 = 2_000;

/// Keep who sent `lines`, which are being typed now.
pub fn keep(sent: &mut Vec<Sent>, lines: &[Waiting]) {
    let at_ms = ms(SystemTime::now());
    sent.extend(lines.iter().filter_map(|l| {
        Some(Sent {
            from: l.from.clone()?,
            begins: l.text.trim().chars().take(BEGINS).collect(),
            at_ms,
        })
    }));
    let over = sent.len().saturating_sub(KEPT);
    sent.drain(..over);
}

/// Who sent `prompt`, which the agent wrote down at `at_ms`. Lines that waited together
/// are one prompt, so it is looked for inside it, and the first sender is named.
pub fn of(sent: &[Sent], prompt: &str, at_ms: u64) -> Option<String> {
    sent.iter()
        .find(|s| {
            (s.at_ms..=s.at_ms + WITHIN_MS).contains(&(at_ms + ROUNDED_MS))
                && prompt.contains(&s.begins)
        })
        .map(|s| s.from.clone())
}

pub fn ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// The milliseconds of `2026-12-31T17:03:35.989Z`, the one form all three agents write.
pub fn read_ms(when: &str) -> Option<u64> {
    let (date, time) = when.strip_suffix('Z')?.split_once('T')?;
    let mut date = date.splitn(3, '-').map(str::parse::<u64>);
    let (y, m, d) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let (clock, part) = time.split_once('.').unwrap_or((time, "0"));
    let mut clock = clock.splitn(3, ':').map(str::parse::<u64>);
    let (h, min, s) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    if !(1970..10_000).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Years that begin in March, so the leap day is the last of one.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    let part: String = part.chars().chain("000".chars()).take(3).collect();
    Some((((days * 24 + h) * 60 + min) * 60 + s) * 1000 + part.parse::<u64>().ok()?)
}

/// What an agent is told with a prompt from another device.
///
/// **Only then**, because the agent's own pane shows the block as it is written.
pub const ASK_FOR_REPLIES: &str = "\
The person reads your answer in a chat on a phone. When it ends in a question, or there is \
a clear next step, end it with at most three short replies they could send you, in exactly \
this form and with nothing after it:
<options>
<option>…</option>
</options>
Write each as the whole message they would send, in their language. Leave the block out when \
there is no such reply. Do not mention it.";

/// An answer without the replies it ends with, and those replies.
pub fn replies(text: &str) -> (&str, Vec<String>) {
    let whole = || (text, Vec::new());
    let Some((said, block)) = text.rsplit_once("<options>") else {
        return whole();
    };
    let Some((inside, "")) = block.trim_end().split_once("</options>") else {
        return whole();
    };
    let found: Vec<String> = inside
        .split("<option>")
        .skip(1)
        .filter_map(|o| Some(o.split_once("</option>")?.0.trim().to_string()))
        .filter(|o| !o.is_empty())
        .collect();
    if found.is_empty() {
        return whole();
    }
    (said.trim_end(), found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_read_as_the_agents_write_it() {
        assert_eq!(read_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(read_ms("2024-02-29T12:00:00.5Z"), Some(1_709_208_000_500));
        assert_eq!(read_ms("2026-12-31T13:28:08.989Z"), Some(1_798_723_688_989));
        for bad in [
            "",
            "yesterday",
            "2026-12-31",
            "2026-13-01T00:00:00Z",
            "2026-12-31T13:28:08+01:00",
        ] {
            assert_eq!(read_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_prompt_is_the_devices_that_sent_it() {
        let mut sent = Vec::new();
        let phone = Waiting::new(" and the tests? \n", Some("Pixel".into()));
        keep(&mut sent, &["from here".into(), phone]);
        let now = ms(SystemTime::now());
        let who = |prompt: &str, at| of(&sent, prompt, at);
        assert_eq!(who("and the tests?", now + 500).as_deref(), Some("Pixel"));
        // Rounded down to its second, as Antigravity's times are.
        assert_eq!(who("and the tests?", now - 900).as_deref(), Some("Pixel"));
        // Together with what else waited.
        assert!(who("from here\n\nand the tests?", now).is_some());
        assert_eq!(who("from here", now), None);
        assert_eq!(
            who("and the tests?", now + 120_000),
            None,
            "said again later"
        );
        assert_eq!(who("and the tests?", now - 10_000), None, "said before");

        for i in 0..KEPT + 5 {
            keep(
                &mut sent,
                &[Waiting::new(format!("{i}."), Some("Pixel".into()))],
            );
        }
        assert_eq!(sent.len(), KEPT);
        assert!(of(&sent, "204.", ms(SystemTime::now())).is_some());
    }

    #[test]
    fn a_draft_is_changed_only_by_somebody_who_saw_it() {
        let mut draft = Draft::default();
        assert!(draft.change(0, "half".into(), Some("Pixel".into())));
        assert!(!draft.change(0, "other".into(), Some("iPad".into())));
        assert_eq!((draft.text.as_str(), draft.rev), ("half", 1));
        draft.was_sent("something else");
        assert_eq!(draft.rev, 1);
        draft.was_sent(" half\n");
        assert_eq!((draft.text.as_str(), draft.rev), ("", 2));
        draft.was_sent("");
        assert_eq!(draft.rev, 2, "nothing was there to send");
    }

    #[test]
    fn replies_are_taken_off_the_end_only() {
        let text =
            "Shall I?\n\n<options>\n  <option>Yes, go</option>\n<option>No</option>\n</options>\n";
        assert_eq!(
            replies(text),
            ("Shall I?", vec!["Yes, go".into(), "No".into()])
        );
        for whole in [
            "Plain.",
            "Write <options><option>a</option></options> at the end.",
            "Cut off <options><option>a",
            "Empty <options></options>",
        ] {
            assert_eq!(replies(whole), (whole, Vec::new()));
        }
    }
}
