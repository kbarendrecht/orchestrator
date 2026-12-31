//! A conversation as a chat, read a page at a time off the agent's own transcript.
//!
//! **What was said in full, and everything else as a line.** The largest transcript of
//! this repo is 57 MB and holds 237 KB of words, so a device that has no terminal can be
//! sent the words and never the output. A tool call is one line, and [`tool`] reads the
//! rest of it when somebody opens it.
//!
//! **A place in it is a byte offset**, because a transcript is only appended to. An offset
//! means nothing in another file, and a session changes file on `/clear`, so a page names
//! the conversation it is of and an offset is only taken with that name.
//!
//! Read in the order it was written. A turn that a rewind took back is still in the file
//! and is still shown.

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// How many blocks a page holds, and how many bytes of words. A page has to fit one
/// message of the relay, which takes 1 MB. A page ends with a whole record, so it may hold
/// a few blocks more.
const BLOCKS: usize = 80;
const WORDS: usize = 256 * 1024;
/// The longest one block may be, which is a paste and not something said.
const ONE: usize = 64 * 1024;
/// How long a tool's line may be.
const LINE: usize = 200;
const CHUNK: u64 = 1024 * 1024;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Page {
    /// Which conversation the offsets are places in.
    pub of: String,
    pub blocks: Vec<Block>,
    /// The tools that finished in this stretch. Apart from the blocks, because the call
    /// may be on the page before.
    pub ended: Vec<Ended>,
    /// Ask for what is before this. `None` at the beginning.
    pub start: Option<u64>,
    /// Ask for what is after this.
    pub end: u64,
    /// Whether there already is something after `end`.
    pub more: bool,
}

/// One thing in the conversation. `at` and `n` together name it, and never change.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Block {
    pub at: u64,
    pub n: usize,
    /// When, as the agent wrote it (RFC 3339).
    pub when: Option<String>,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum What {
    You {
        text: String,
        /// The device it was sent from, `None` for the desktop ([`crate::sender`]).
        from: Option<String>,
    },
    Agent {
        text: String,
        /// What it suggests you answer, taken off the end of its text.
        replies: Vec<String>,
    },
    Tool {
        id: String,
        name: String,
        line: String,
    },
    /// Something that happened and that nobody said: a stop, an error, a message from
    /// another session.
    Note { text: String },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Ended {
    pub id: String,
    pub failed: bool,
}

/// A tool call opened: what it was given and what it gave back.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Opened {
    pub input: Value,
    /// `None` while it runs.
    pub output: Option<String>,
    pub failed: bool,
}

impl Page {
    pub fn name_senders(&mut self, sent: &[crate::sender::Sent]) {
        for b in &mut self.blocks {
            let at = b.when.as_deref().and_then(crate::sender::read_ms);
            if let (What::You { text, from }, Some(at)) = (&mut b.what, at) {
                *from = crate::sender::of(sent, text, at);
            }
        }
    }
}

/// The name of the conversation in `path`, for [`Page::of`].
pub fn name(path: &Path) -> String {
    crate::agy::conversation_id(path).unwrap_or_else(|| {
        path.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    })
}

/// The page that ends at `before`, or the newest one.
pub fn before(path: &Path, before: Option<u64>) -> Result<Page> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let mut lo = before.unwrap_or(len).min(len);
    // What is read and not yet a whole record: the file from `lo` up to the last one taken.
    let mut held: Vec<u8> = Vec::new();
    let mut end = None;
    let mut taken = Vec::new();
    let mut ended = Vec::new();
    let mut size = Size::default();
    while lo > 0 && !size.full() {
        let from = lo.saturating_sub(CHUNK);
        let mut chunk = vec![0; (lo - from) as usize];
        f.seek(SeekFrom::Start(from))?;
        f.read_exact(&mut chunk)?;
        chunk.append(&mut held);
        held = chunk;
        lo = from;
        // The newest record may still be being written.
        if end.is_none() {
            let whole = held.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
            held.truncate(whole);
            if whole > 0 {
                end = Some(lo + whole as u64);
            }
        }
        while !held.is_empty() && !size.full() {
            let body = held.len() - 1;
            let first = held
                .get(..body)
                .and_then(|h| h.iter().rposition(|b| *b == b'\n'));
            // No line break before it: it begins here only at the start of the file.
            let start = match first {
                Some(i) => i + 1,
                None if lo == 0 => 0,
                None => break,
            };
            let said = read(held.get(start..).unwrap_or_default());
            size.add(&said.what);
            ended.extend(said.ended);
            taken.push((lo + start as u64, said.when, said.what));
            held.truncate(start);
        }
    }
    let start = lo + held.len() as u64;
    taken.reverse();
    ended.reverse();
    let end = end.unwrap_or(start);
    Ok(Page {
        of: name(path),
        blocks: taken.into_iter().flat_map(blocks).collect(),
        ended,
        start: (start > 0).then_some(start),
        end,
        more: end < len && before.is_some(),
    })
}

/// What was written since `after`, oldest first.
pub fn after(path: &Path, after: u64) -> Result<Page> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let mut out = Page {
        of: name(path),
        blocks: Vec::new(),
        ended: Vec::new(),
        start: (after > 0).then_some(after),
        end: after,
        more: false,
    };
    f.seek(SeekFrom::Start(after.min(len)))?;
    let mut size = Size::default();
    each(f, |line| {
        let said = read(line);
        size.add(&said.what);
        out.ended.extend(said.ended);
        out.blocks.extend(blocks((out.end, said.when, said.what)));
        out.end += line.len() as u64;
        !size.full()
    })?;
    out.more = size.full() && out.end < len;
    Ok(out)
}

/// The tool call `id` in the record at `at`, with what came of it. `None` when there is no
/// such call there.
pub fn tool(path: &Path, at: u64, id: &str) -> Result<Option<Opened>> {
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(at))?;
    let mut opened = None;
    let mut first = true;
    each(f, |line| {
        // A cheap look before the parse: the answer may be megabytes further on.
        let holds = std::mem::take(&mut first)
            || String::from_utf8_lossy(line).contains(id.trim_start_matches(STEP));
        let Some(v) = holds.then(|| serde_json::from_slice::<Value>(line).ok()) else {
            return true;
        };
        let v = v.unwrap_or_default();
        match &mut opened {
            None => {
                opened = calls(&v).into_iter().find(|c| c.id == id).map(|c| Opened {
                    input: c.input,
                    output: None,
                    failed: false,
                });
                opened.is_some()
            }
            Some(o) => match results(&v).into_iter().find(|r| r.0.id == id) {
                Some((end, output)) => {
                    o.output = Some(cut(&output, ONE));
                    o.failed = end.failed;
                    false
                }
                None => true,
            },
        }
    })?;
    Ok(opened)
}

/// Every whole line of `f`, its line break included, until `more` says stop.
fn each(f: std::fs::File, mut more: impl FnMut(&[u8]) -> bool) -> Result<()> {
    use std::io::BufRead;
    let mut r = std::io::BufReader::new(f);
    let mut line = Vec::new();
    loop {
        line.clear();
        r.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') || !more(&line) {
            return Ok(());
        }
    }
}

#[derive(Default)]
struct Size {
    blocks: usize,
    words: usize,
}

impl Size {
    fn add(&mut self, what: &[What]) {
        self.blocks += what.len();
        self.words += what
            .iter()
            .map(|w| match w {
                What::You { text, .. } | What::Agent { text, .. } | What::Note { text } => {
                    text.len()
                }
                What::Tool { line, .. } => line.len(),
            })
            .sum::<usize>();
    }

    fn full(&self) -> bool {
        self.blocks >= BLOCKS || self.words >= WORDS
    }
}

fn blocks((at, when, what): (u64, Option<String>, Vec<What>)) -> impl Iterator<Item = Block> {
    what.into_iter().enumerate().map(move |(n, what)| Block {
        at,
        n,
        when: when.clone(),
        what,
    })
}

/// What one record adds to the conversation. Most add nothing.
#[derive(Default)]
struct Said {
    when: Option<String>,
    what: Vec<What>,
    ended: Vec<Ended>,
}

fn read(line: &[u8]) -> Said {
    let Ok(v) = serde_json::from_slice::<Value>(line) else {
        return Said::default();
    };
    let mut what = match kind(&v) {
        // A subagent's, which older versions wrote into the same file.
        _ if v.get("isSidechain").and_then(Value::as_bool) == Some(true) => return Said::default(),
        "user" => claude_user(&v),
        "assistant" => {
            let failed = v.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true);
            texts(v.pointer("/message/content"), "text")
                .into_iter()
                .map(|text| if failed { note(&text) } else { agent(&text) })
                .collect()
        }
        // Typed while the agent worked, and handed to it in the middle of its turn.
        "attachment" => match v.get("attachment") {
            Some(a) if kind(a) == "queued_command" => {
                let prompt = a.get("prompt");
                let text = prompt.and_then(Value::as_str).map(str::to_string);
                let text = text.unwrap_or_else(|| texts(prompt, "text").join("\n"));
                prompted(&text, a)
            }
            _ => Vec::new(),
        },
        "response_item" => codex(&v),
        "event_msg" if v.pointer("/payload/type") == Some(&"turn_aborted".into()) => {
            vec![note(STOPPED)]
        }
        "USER_INPUT" => {
            let text = string(&v, "content");
            let asked = between(text, "<USER_REQUEST>", "</USER_REQUEST>").unwrap_or(text);
            vec![you(asked)]
        }
        "PLANNER_RESPONSE" => {
            let mut out = vec![agent(string(&v, "content"))];
            if string(&v, "status") == "CANCELED" {
                out.push(note(STOPPED));
            }
            out
        }
        "ERROR_MESSAGE" => vec![note(string(&v, "error"))],
        _ => Vec::new(),
    };
    what.retain(|w| match w {
        What::You { text, .. } | What::Agent { text, .. } | What::Note { text } => !text.is_empty(),
        What::Tool { .. } => true,
    });
    what.extend(calls(&v).into_iter().map(|c| What::Tool {
        line: one_line(&c.input),
        id: c.id,
        name: c.name,
    }));
    Said {
        when: ["timestamp", "created_at"]
            .iter()
            .find_map(|k| v.get(k)?.as_str())
            .map(str::to_string),
        what,
        ended: results(&v).into_iter().map(|(end, _)| end).collect(),
    }
}

const STOPPED: &str = "Stopped";

/// A `user` record of Claude Code: what you typed, and much that you did not.
fn claude_user(v: &Value) -> Vec<What> {
    if v.get("isCompactSummary").and_then(Value::as_bool) == Some(true) {
        return vec![note("The conversation was summarized to make room")];
    }
    let content = v.pointer("/message/content");
    let text = match content.and_then(Value::as_str) {
        Some(s) => s.to_string(),
        None => texts(content, "text").join("\n"),
    };
    prompted(&text, v)
}

/// What a prompt was: yours, or one the program made. `from` is the record that carries
/// `origin` and `isMeta`.
fn prompted(text: &str, from: &Value) -> Vec<What> {
    let text = text.trim();
    let origin = from.pointer("/origin/kind").and_then(Value::as_str);
    if origin == Some("peer") {
        let who = between(text, "from-name=\"", "\"");
        return vec![note(&match who {
            Some(who) => format!("Message from {who}"),
            None => "Message from another agent".to_string(),
        })];
    }
    if origin == Some("task-notification") || text.starts_with("<task-notification>") {
        return vec![note(
            between(text, "<summary>", "</summary>").unwrap_or("A background task ended"),
        )];
    }
    if from.get("isMeta").and_then(Value::as_bool) == Some(true)
        || text.starts_with("<local-command-")
        || text.starts_with("<bash-stdout>")
    {
        return Vec::new();
    }
    if text.starts_with("[Request interrupted by user") {
        return vec![note(STOPPED)];
    }
    if let Some(command) = between(text, "<bash-input>", "</bash-input>") {
        return vec![you(&format!("! {command}"))];
    }
    if text.starts_with("<command-") {
        if let Some(command) = between(text, "<command-name>", "</command-name>") {
            let args = between(text, "<command-args>", "</command-args>").unwrap_or_default();
            return vec![you(format!("{command} {args}").trim())];
        }
    }
    vec![you(text)]
}

/// A `response_item` of Codex. Its user messages include the context it puts ahead of
/// yours, which nobody said.
fn codex(v: &Value) -> Vec<What> {
    let Some(p) = v.get("payload").filter(|p| kind(p) == "message") else {
        return Vec::new();
    };
    match string(p, "role") {
        "assistant" => texts(p.get("content"), "output_text")
            .iter()
            .map(|t| agent(t))
            .collect(),
        "user" => texts(p.get("content"), "input_text")
            .iter()
            .filter(|t| !crate::store::codex_context(t))
            .map(|t| you(t))
            .collect(),
        _ => Vec::new(),
    }
}

struct Call {
    id: String,
    name: String,
    input: Value,
}

/// Antigravity gives a call no id. Its answer is the step after it, so that number is one.
const STEP: &str = "step-";

fn calls(v: &Value) -> Vec<Call> {
    match kind(v) {
        "assistant" => list(v.pointer("/message/content"))
            .iter()
            .filter(|b| kind(b) == "tool_use")
            .map(|b| Call {
                id: string(b, "id").to_string(),
                name: string(b, "name").to_string(),
                input: b.get("input").cloned().unwrap_or_default(),
            })
            .collect(),
        "response_item" => {
            let Some(p) = v
                .get("payload")
                .filter(|p| matches!(kind(p), "function_call" | "custom_tool_call"))
            else {
                return Vec::new();
            };
            // A function's arguments are JSON in a string, a custom tool's input is code.
            let given = p.get("arguments").or_else(|| p.get("input"));
            let given = given.cloned().unwrap_or_default();
            let input = given.as_str().and_then(|s| serde_json::from_str(s).ok());
            vec![Call {
                id: string(p, "call_id").to_string(),
                name: string(p, "name").to_string(),
                input: input.unwrap_or(given),
            }]
        }
        "PLANNER_RESPONSE" => {
            let step = v.get("step_index").and_then(Value::as_u64).unwrap_or(0);
            list(v.get("tool_calls"))
                .iter()
                .zip(step + 1..)
                .map(|(c, answer)| Call {
                    id: format!("{STEP}{answer}"),
                    name: string(c, "name").to_string(),
                    input: c.get("args").cloned().unwrap_or_default(),
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

fn results(v: &Value) -> Vec<(Ended, String)> {
    let text = |c: Option<&Value>, kind: &str| match c.and_then(Value::as_str) {
        Some(s) => s.to_string(),
        None => texts(c, kind).join("\n"),
    };
    match kind(v) {
        "user" => list(v.pointer("/message/content"))
            .iter()
            .filter(|b| kind(b) == "tool_result")
            .map(|b| {
                let end = Ended {
                    id: string(b, "tool_use_id").to_string(),
                    failed: b.get("is_error").and_then(Value::as_bool) == Some(true),
                };
                (end, text(b.get("content"), "text"))
            })
            .collect(),
        "response_item" => v
            .get("payload")
            .filter(|p| matches!(kind(p), "function_call_output" | "custom_tool_call_output"))
            .map(|p| {
                let end = Ended {
                    id: string(p, "call_id").to_string(),
                    // It says so in the output's words only.
                    failed: false,
                };
                (end, text(p.get("output"), "input_text"))
            })
            .into_iter()
            .collect(),
        "GENERIC" => {
            let step = v.get("step_index").and_then(Value::as_u64).unwrap_or(0);
            let code = v.get("exit_code").and_then(Value::as_i64).unwrap_or(0);
            let end = Ended {
                id: format!("{STEP}{step}"),
                failed: code != 0 || string(v, "status") != "DONE",
            };
            vec![(end, string(v, "content").to_string())]
        }
        _ => Vec::new(),
    }
}

/// The one line that says what a call does: the agent's own words for it when it gave
/// some, and otherwise what it works on.
fn one_line(input: &Value) -> String {
    const SAYS: [&str; 14] = [
        "toolSummary",
        "description",
        "command",
        "cmd",
        "CommandLine",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
        "skill",
        "title",
        "action",
        "prompt",
    ];
    let said = SAYS
        .iter()
        .find_map(|k| input.get(k)?.as_str())
        .or_else(|| input.pointer("/questions/0/question")?.as_str())
        .or_else(|| input.as_str())
        .unwrap_or_default();
    let line = said.lines().find(|l| !l.trim().is_empty());
    line.unwrap_or_default().trim().chars().take(LINE).collect()
}

fn kind(v: &Value) -> &str {
    string(v, "type")
}

fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list(v: Option<&Value>) -> &[Value] {
    v.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn texts(content: Option<&Value>, of: &str) -> Vec<String> {
    list(content)
        .iter()
        .filter(|b| kind(b) == of)
        .map(|b| string(b, "text").to_string())
        .collect()
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let rest = text.split_once(open)?.1;
    Some(rest.split_once(close)?.0.trim())
}

fn cut(text: &str, most: usize) -> String {
    let text = text.trim();
    if text.len() <= most {
        return text.to_string();
    }
    let end = (0..=most).rev().find(|i| text.is_char_boundary(*i));
    format!("{}\n…", text.get(..end.unwrap_or(0)).unwrap_or_default())
}

fn you(text: &str) -> What {
    What::You {
        text: cut(text, ONE),
        from: None,
    }
}

fn agent(text: &str) -> What {
    let (text, replies) = crate::sender::replies(text);
    What::Agent {
        text: cut(text, ONE),
        replies,
    }
}

fn note(text: &str) -> What {
    What::Note {
        text: cut(text, ONE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn file(name: &str, lines: &[Value]) -> PathBuf {
        let dir = crate::testutil::scratch("thread");
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn said(p: &Page) -> Vec<String> {
        p.blocks
            .iter()
            .map(|b| match &b.what {
                What::You { text, .. } => format!("you: {text}"),
                What::Agent { text, .. } => format!("agent: {text}"),
                What::Note { text } => format!("note: {text}"),
                What::Tool { id, name, line } => format!("{id} {name}: {line}"),
            })
            .collect()
    }

    fn typed(text: &str) -> Value {
        json!({ "type": "user", "message": { "content": text } })
    }

    fn answered(text: &str) -> Value {
        json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } })
    }

    /// Only what somebody said is said, and what a program put in your mouth is a note or
    /// nothing. The shapes are Claude Code 2.1.355's.
    #[test]
    fn a_claude_conversation_is_read_as_a_chat() {
        let path = file(
            "c.jsonl",
            &[
                json!({ "type": "mode", "mode": "default" }),
                json!({ "type": "user", "timestamp": "2026-12-31T10:00:00Z", "origin": { "kind": "human" },
                    "message": { "content": "fix it" } }),
                json!({ "type": "assistant", "message": { "content": [{ "type": "thinking", "thinking": "hm" }] } }),
                json!({ "type": "assistant", "message": { "content": [
                    { "type": "text", "text": "Looking." },
                    { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "\nls\nrm x" } }] } }),
                json!({ "type": "user", "toolUseResult": {}, "message": { "content": [
                    { "type": "tool_result", "tool_use_id": "t1", "is_error": true, "content": "no such file" }] } }),
                json!({ "type": "attachment", "attachment": { "type": "queued_command", "prompt": "and the other" } }),
                json!({ "type": "attachment", "attachment": { "type": "date", "date": "2026-12-31" } }),
                typed("<command-name>/goal</command-name>\n <command-message>goal</command-message>\n <command-args>kiosk</command-args>"),
                typed("<local-command-stdout>Goal set</local-command-stdout>"),
                json!({ "type": "user", "isMeta": true, "message": { "content": "[Image: 1x1]" } }),
                json!({ "type": "user", "isMeta": true, "origin": { "kind": "peer" },
                    "message": { "content": "Another session:\n<cross-session-message from=\"x\" from-name=\"other\">\nhi" } }),
                typed("<task-notification>\n<summary>Build ended</summary>\n</task-notification>"),
                typed("[Request interrupted by user]"),
                json!({ "type": "user", "isCompactSummary": true, "message": { "content": "This session is…" } }),
                json!({ "type": "assistant", "isSidechain": true, "message": { "content": [{ "type": "text", "text": "sub" }] } }),
            ],
        );
        let page = before(&path, None).unwrap();
        assert_eq!(
            said(&page),
            [
                "you: fix it",
                "agent: Looking.",
                "t1 Bash: ls",
                "you: and the other",
                "you: /goal kiosk",
                "note: Message from other",
                "note: Build ended",
                "note: Stopped",
                "note: The conversation was summarized to make room",
            ]
        );
        assert_eq!(page.of, "c");
        assert_eq!(page.start, None);
        assert_eq!(page.blocks[0].when.as_deref(), Some("2026-12-31T10:00:00Z"));
        assert_eq!(
            page.ended,
            [Ended {
                id: "t1".into(),
                failed: true
            }]
        );

        let call = page.blocks[2].at;
        let opened = tool(&path, call, "t1").unwrap().unwrap();
        assert_eq!(opened.output.as_deref(), Some("no such file"));
        assert_eq!(opened.input["command"], "\nls\nrm x");
        assert!(opened.failed);
        assert_eq!(tool(&path, call, "t2").unwrap(), None);
    }

    #[test]
    fn the_other_agents_are_read_too() {
        let item = |p: Value| json!({ "type": "response_item", "payload": p });
        let path = file(
            "rollout-2026-12-31T14-28-05-01a2cc49-4af6-7913-96b2-9eb6c5c0e249.jsonl",
            &[
                item(json!({ "type": "message", "role": "user", "content": [
                    { "type": "input_text", "text": "<environment_context>\n</environment_context>" }] })),
                item(
                    json!({ "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": "You are" }] }),
                ),
                item(
                    json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "go" }] }),
                ),
                item(
                    json!({ "type": "custom_tool_call", "call_id": "c1", "name": "exec", "input": "await run()" }),
                ),
                item(
                    json!({ "type": "custom_tool_call_output", "call_id": "c1", "output": [{ "type": "input_text", "text": "ran" }] }),
                ),
                item(
                    json!({ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "Done." }] }),
                ),
                json!({ "type": "event_msg", "payload": { "type": "turn_aborted" } }),
            ],
        );
        let page = before(&path, None).unwrap();
        assert_eq!(
            said(&page),
            [
                "you: go",
                "c1 exec: await run()",
                "agent: Done.",
                "note: Stopped"
            ]
        );
        let opened = tool(&path, page.blocks[1].at, "c1").unwrap().unwrap();
        assert_eq!(opened.output.as_deref(), Some("ran"));

        let id = "1fc48c03-a528-46be-bb86-60db4c76cb87";
        let path = file(
            &format!("brain/{id}/.system_generated/logs/transcript_full.jsonl"),
            &[
                json!({ "step_index": 0, "type": "USER_INPUT", "created_at": "2026-12-31T13:28:08Z",
                    "content": "<USER_REQUEST>\ngo\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\n…" }),
                json!({ "step_index": 1, "type": "PLANNER_RESPONSE", "status": "DONE", "tool_calls": [
                    { "name": "run_command", "args": { "CommandLine": "touch x", "toolSummary": "Make x" } }] }),
                json!({ "step_index": 2, "type": "GENERIC", "status": "DONE", "exit_code": 0, "content": "No output" }),
                json!({ "step_index": 3, "type": "PLANNER_RESPONSE", "status": "CANCELED", "content": "one\ntwo" }),
            ],
        );
        let page = before(&path, None).unwrap();
        assert_eq!(page.of, id);
        assert_eq!(
            said(&page),
            [
                "you: go",
                "step-2 run_command: Make x",
                "agent: one\ntwo",
                "note: Stopped"
            ]
        );
        let opened = tool(&path, page.blocks[1].at, "step-2").unwrap().unwrap();
        assert_eq!(opened.output.as_deref(), Some("No output"));
    }

    /// Every record is on exactly one page, whichever way they are read, however long one
    /// is and wherever the reads fall in it.
    #[test]
    fn the_pages_join_without_a_gap() {
        let long = "x".repeat(CHUNK as usize + 7);
        let mut lines = Vec::new();
        for i in 0..200 {
            lines.push(typed(&format!("{i}")));
            if i % 50 == 20 {
                lines.push(
                    json!({ "type": "attachment", "attachment": { "type": "big", "x": long } }),
                );
            }
        }
        let path = file("p.jsonl", &lines);
        let all: Vec<String> = (0..200).map(|i| format!("you: {i}")).collect();

        let mut back = Vec::new();
        let mut at = None;
        let mut pages = 0;
        loop {
            let page = before(&path, at).unwrap();
            back.splice(0..0, said(&page));
            pages += 1;
            at = page.start;
            if at.is_none() {
                break;
            }
        }
        assert_eq!(back, all);
        assert_eq!(pages, 3);

        let mut on = after(&path, 0).unwrap();
        let mut forth = said(&on);
        while on.more {
            on = after(&path, on.end).unwrap();
            forth.extend(said(&on));
        }
        assert_eq!(forth, all);
        assert_eq!(on.end, std::fs::metadata(&path).unwrap().len());
    }

    /// A record that is half written is not there yet, and is read once it is whole.
    #[test]
    fn a_record_still_being_written_is_left_for_the_next_read() {
        use std::io::Write;
        let path = file("w.jsonl", &[typed("go")]);
        let whole = format!("{}\n", answered("done"));
        let (a, b) = whole.split_at(20);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(a.as_bytes()).unwrap();

        let first = before(&path, None).unwrap();
        assert_eq!(said(&first), ["you: go"]);
        assert_eq!(said(&after(&path, first.end).unwrap()), [""; 0]);
        f.write_all(b.as_bytes()).unwrap();
        let next = after(&path, first.end).unwrap();
        assert_eq!(said(&next), ["agent: done"]);
        assert_eq!(next.blocks[0].at, first.end);
        assert!(!next.more);
    }

    #[test]
    fn a_page_of_long_texts_stays_small() {
        let lines: Vec<Value> = (0..20).map(|_| answered(&"é".repeat(ONE))).collect();
        let path = file("l.jsonl", &lines);
        let page = before(&path, None).unwrap();
        assert!(serde_json::to_string(&page).unwrap().len() < 512 * 1024);
        assert!(page.start.is_some());
    }

    #[test]
    fn an_empty_file_is_an_empty_page() {
        let page = before(&file("e.jsonl", &[]), None).unwrap();
        assert!(page.blocks.is_empty());
        assert_eq!((page.start, page.end), (None, 0));
    }
}
