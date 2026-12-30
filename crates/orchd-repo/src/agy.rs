//! What an Antigravity (`agy`) session is launched with: the folder that carries the
//! daemon's hooks and skills, and the trust its worktree needs.
//!
//! **All of it per process, and nothing in `~/.gemini`**, the rule [`crate::codex`]
//! keeps for `~/.codex`. What each flag rests on is measured in
//! `docs/assumptions.md`, under Antigravity.

use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::config::Config;

/// The switch that stops `agy` from replacing its own binary at start.
///
/// **`true` and not `1`**: versions before 1.6.6 ignore every other value.
pub const NO_SELF_UPDATE: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

/// The folder every session is given with `--add-dir`, which is how `agy` finds the
/// daemon's hooks.
pub fn dir() -> Result<PathBuf> {
    Ok(Config::config_dir()?.join("agy"))
}

/// Where the hooks are read from, inside [`dir`].
pub fn hooks_path() -> Result<PathBuf> {
    Ok(dir()?.join(".agents").join("hooks.json"))
}

/// Write the hooks: every event runs `command`, which reads the event off the payload
/// ([`translate`]), and `guard` judges every command. Without `orch` there is neither,
/// the file goes, and [`flags`] then refuses the spawn.
///
/// Five seconds, as Codex's have: each is a process and a request.
pub fn write_hooks(commands: Option<(&str, &str)>) -> Result<()> {
    let path = hooks_path()?;
    let Some((command, guard)) = commands else {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let run = |command: &str| json!({ "type": "command", "command": command, "timeout": 5 });
    let hook = run(command);
    let any_tool = json!({ "matcher": "*", "hooks": [hook] });
    let hooks = json!({ "orchd": {
        "SessionStart": [hook],
        "PreInvocation": [hook],
        "PreToolUse": [any_tool, { "matcher": "run_command", "hooks": [run(guard)] }],
        "PostToolUse": [any_tool],
        "Stop": [hook],
    }});
    std::fs::write(&path, serde_json::to_string_pretty(&hooks)?)?;
    Ok(())
}

/// One of `agy`'s payloads as the route it belongs to and the body that route reads,
/// which is Claude Code's. `None` for one the daemon has no use for.
///
/// **A subagent sends every event the session does**, under a `conversationId` that is
/// not its `rootConversationId`. It goes out with the session's id and an `agent_id`,
/// and never with its own transcript, or the daemon would take it for the
/// conversation to resume.
pub fn translate(p: &Value) -> Option<(&'static str, Value)> {
    let text = |k: &str| p.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
    let own = text("conversationId")?;
    let root = text("rootConversationId").unwrap_or(own);
    let subagent = own != root;
    let mut body = json!({ "session_id": root, "cwd": text("cwd") });
    if subagent {
        body["agent_id"] = json!(own);
    } else {
        body["transcript_path"] = json!(text("transcriptPath"));
    }
    let route = match text("hookEventName")? {
        "SessionStart" if subagent => "subagent-start",
        "SessionStart" => "session-start",
        // The first request of a turn. The later ones are the same turn going on.
        "PreInvocation" if !subagent && p.get("invocationNum") == Some(&json!(0)) => {
            body["prompt"] = json!(text("lastUserInput"));
            "user-prompt-submit"
        }
        event @ ("PreToolUse" | "PostToolUse") => {
            let (name, input) = tool(p);
            body["tool_name"] = json!(name);
            body["tool_input"] = input;
            if event == "PreToolUse" {
                "pre-edit"
            } else {
                "post-tool-use"
            }
        }
        "Stop" if subagent => "subagent-stop",
        "Stop" if text("terminationReason") == Some("ERROR") => {
            body["error"] = json!(text("error"));
            "stop-failure"
        }
        "Stop" => {
            body["stop_hook_active"] = json!(p.get("continuationActive"));
            // Something is still running, and `agy` does not say what. A command, as
            // far as this can tell: the daemon knows of the subagents.
            if p.get("fullyIdle") == Some(&json!(false)) {
                body["background_tasks"] = json!([{ "type": "shell" }]);
            }
            "stop"
        }
        _ => return None,
    };
    Some((route, body))
}

/// The tool a payload is about, under the name and with the arguments Claude Code has
/// for it, so whatever reads a tool call reads this one too.
fn tool(p: &Value) -> (&str, Value) {
    let arg = |k: &str| p.pointer("/toolCall/args").and_then(|a| a.get(k)).cloned();
    match p.pointer("/toolCall/name").and_then(Value::as_str) {
        Some("run_command") => {
            let said = arg("CommandLine");
            let line = said.as_ref().and_then(Value::as_str).unwrap_or_default();
            // Not every version of the tool has it, and one that does runs there.
            let command = match arg("Cwd").as_ref().and_then(Value::as_str) {
                Some(cwd) if !cwd.is_empty() => format!("cd {cwd} && {line}"),
                _ => line.to_string(),
            };
            ("Bash", json!({ "command": command }))
        }
        Some(name @ ("edit_file" | "write_file")) => (
            if name == "edit_file" { "Edit" } else { "Write" },
            json!({ "file_path": arg("Path") }),
        ),
        Some("ask_question") => ("AskUserQuestion", json!({})),
        name => (name.unwrap_or_default(), json!({})),
    }
}

/// The daemon's answer to a hook, in `agy`'s words. Only a refusal has any: the daemon
/// hands an `agy` session no note this way (`take_inbox_for_hook`).
pub fn answer(said: &Value) -> Value {
    let out = |k: &str| said.pointer(&format!("/hookSpecificOutput/{k}"));
    if out("permissionDecision") == Some(&json!("deny")) {
        return deny(out("permissionDecisionReason").and_then(Value::as_str));
    }
    json!({})
}

/// A refusal of a tool call. **Printed with exit 0**: `agy` ignores a hook that exits
/// anything else, and runs the command.
pub fn deny(reason: Option<&str>) -> Value {
    json!({ "decision": "deny", "reason": reason })
}

/// Whether a transcript line is a tool you said no to.
///
/// **A no ends the turn and no hook says so**: there is no `Stop` and no `PostToolUse`,
/// only this step, and the title that stops asking just as it does for a yes.
pub fn is_refusal(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| {
        v.get("status") == Some(&json!("ERROR"))
            && v.get("error")
                .and_then(Value::as_str)
                .is_some_and(|e| e.contains("user denied permission"))
    })
}

/// Reads off a pane's output whether `agy` says it waits on you.
///
/// It says so in the terminal title and in no hook: `⚑ 1 needs you` starts the title
/// for a permission prompt and a question alike, and goes when it is answered.
#[derive(Default)]
pub struct WaitTitle {
    /// A title that has begun and not ended, since a read may end inside one.
    partial: Vec<u8>,
}

impl WaitTitle {
    /// How long an unfinished title is kept before it is taken for something else.
    const LONGEST: usize = 4096;

    /// What the last whole title in `bytes` says, or `None` when there is none.
    pub fn read(&mut self, bytes: &[u8]) -> Option<bool> {
        self.partial.extend_from_slice(bytes);
        let mut said = None;
        let mut rest = self.partial.as_slice();
        loop {
            let Some(esc) = rest.iter().position(|b| *b == 0x1b) else {
                rest = &[];
                break;
            };
            rest = rest.get(esc..).unwrap_or_default();
            match rest.get(1) {
                None => break,
                Some(b']') => {}
                Some(_) => {
                    rest = rest.get(1..).unwrap_or_default();
                    continue;
                }
            }
            let body = rest.get(2..).unwrap_or_default();
            let Some(end) = body.iter().position(|b| matches!(b, 0x07 | 0x1b)) else {
                break;
            };
            let osc = body.get(..end).unwrap_or_default();
            if let Some(title) = osc.strip_prefix(b"2;").or(osc.strip_prefix(b"0;")) {
                said = Some(title.starts_with("⚑".as_bytes()));
            }
            // The terminator stays: an escape there may open the next sequence.
            rest = body.get(end..).unwrap_or_default();
        }
        self.partial = if rest.len() > Self::LONGEST {
            Vec::new()
        } else {
            rest.to_vec()
        };
        said
    }
}

/// The conversation id in a transcript's path, when `path` is one of `agy`'s:
/// `brain/<id>/.system_generated/logs/transcript_full.jsonl`.
///
/// How the transcript readers know whose file it is, as
/// [`crate::codex::rollout_id`] is for a rollout.
pub fn conversation_id(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    if !name.starts_with("transcript") || !name.ends_with(".jsonl") {
        return None;
    }
    let system = path.parent()?.parent()?;
    if system.file_name()? != ".system_generated" {
        return None;
    }
    let id = system.parent()?.file_name()?.to_str()?;
    uuid::Uuid::parse_str(id).ok()?;
    Some(id.to_string())
}

/// The argv every spawned `agy` carries.
///
/// `--no-server`, because a shared server outlives the session and its hooks would
/// run with somebody else's environment.
///
/// **Fails the spawn when the hooks were never written**, for
/// [`crate::codex::flags`]' reason: a session the rail cannot follow reads `Ready`
/// through every turn and is forgotten when it ends.
pub fn flags(cwd: &Path, main: &Path) -> Result<Vec<String>> {
    if !hooks_path()?.is_file() {
        bail!("the daemon's Antigravity hooks were never written; not starting it");
    }
    let mut v = vec![
        "--no-server".to_string(),
        "--add-dir".to_string(),
        dir()?.to_string_lossy().into_owned(),
    ];
    if let Some(trusted) = trust(&saved_trust(), cwd, main) {
        v.push("--settings".to_string());
        v.push(serde_json::json!({ "trustedWorkspaces": trusted }).to_string());
    }
    Ok(v)
}

/// The folders the user trusted, as `agy` saved them. Empty when it cannot be read,
/// which leaves the question to `agy`.
fn saved_trust() -> Vec<String> {
    let read = || {
        let home = std::env::var_os("HOME")?;
        let path = Path::new(&home).join(".gemini/antigravity-cli/settings.json");
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        serde_json::from_value(v.get("trustedWorkspaces")?.clone()).ok()
    };
    read().unwrap_or_default()
}

/// The trust to launch in `cwd` with, or `None` to let `agy` ask.
///
/// **The daemon passes a yes on, it never gives one.** `agy` asks per folder, a
/// trusted one does not cover those under it, and so every new worktree would stop
/// at the question. The main checkout's answer is the one that counts for its
/// worktrees: until it is there, `agy` asks.
///
/// The whole saved list goes along, because this value replaces it for the launch.
fn trust(saved: &[String], cwd: &Path, main: &Path) -> Option<Vec<String>> {
    let same = |a: &Path, b: &Path| {
        a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
    };
    let trusts = |dir: &Path| saved.iter().any(|s| same(Path::new(s), dir));
    if !trusts(main) || trusts(cwd) {
        return None;
    }
    let mut out = saved.to_vec();
    out.push(cwd.to_string_lossy().into_owned());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_is_trusted_once_its_main_checkout_is() {
        let (main, tree) = (Path::new("/r"), Path::new("/r/.claude/worktrees/a"));
        let saved = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            trust(&saved(&["/other", "/r"]), tree, main),
            Some(saved(&["/other", "/r", "/r/.claude/worktrees/a"])),
            "with the user's own list, which the flag replaces"
        );
        assert_eq!(
            trust(&saved(&["/other"]), tree, main),
            None,
            "nobody said yes"
        );
        assert_eq!(trust(&[], main, main), None, "main's answer is the user's");
        assert_eq!(
            trust(&saved(&["/r"]), main, main),
            None,
            "already saved, so there is nothing to pass"
        );
    }

    /// A payload as 1.6.6 sends it, cut to what is read here.
    fn sent(event: &str, own: &str, more: Value) -> Value {
        let mut v = json!({
            "hookEventName": event,
            "conversationId": own,
            "rootConversationId": "main",
            "transcriptPath": format!("/b/{own}/transcript_full.jsonl"),
            "cwd": "/r",
            "lastUserInput": "go",
        });
        if let (Some(v), Value::Object(more)) = (v.as_object_mut(), more) {
            v.extend(more);
        }
        v
    }

    #[test]
    fn each_event_goes_to_the_route_that_means_it() {
        let route = |event, own, more| translate(&sent(event, own, more)).map(|(r, _)| r);
        let first = || json!({ "invocationNum": 0 });
        let failed = || json!({ "terminationReason": "ERROR", "error": "request failed" });
        for (event, own, more, expected) in [
            ("SessionStart", "main", json!({}), Some("session-start")),
            ("SessionStart", "sub", json!({}), Some("subagent-start")),
            ("PreInvocation", "main", first(), Some("user-prompt-submit")),
            ("PreInvocation", "main", json!({ "invocationNum": 1 }), None),
            ("PreInvocation", "sub", first(), None),
            ("PostInvocation", "main", first(), None),
            ("Stop", "main", json!({}), Some("stop")),
            ("Stop", "main", failed(), Some("stop-failure")),
            ("Stop", "sub", json!({}), Some("subagent-stop")),
            ("Stop", "sub", failed(), Some("subagent-stop")),
        ] {
            assert_eq!(route(event, own, more), expected, "{event} of {own}");
        }
    }

    #[test]
    fn a_subagent_never_passes_for_the_conversation() {
        let more =
            json!({ "toolCall": { "name": "run_command", "args": { "CommandLine": "ls" } } });
        let (_, sub) = translate(&sent("PreToolUse", "sub", more.clone())).unwrap();
        assert_eq!(sub["session_id"], "main");
        assert_eq!(sub["agent_id"], "sub");
        assert!(sub.get("transcript_path").is_none());
        let (_, own) = translate(&sent("PreToolUse", "main", more)).unwrap();
        assert!(own.get("agent_id").is_none());
        assert_eq!(own["transcript_path"], "/b/main/transcript_full.jsonl");
        assert_eq!(own["tool_name"], "Bash");
        assert_eq!(own["tool_input"], json!({ "command": "ls" }));
        let elsewhere = json!({ "toolCall": {
            "name": "run_command",
            "args": { "CommandLine": "git push", "Cwd": "/r/main" },
        }});
        let (_, there) = translate(&sent("PreToolUse", "main", elsewhere)).unwrap();
        assert_eq!(there["tool_input"]["command"], "cd /r/main && git push");
    }

    #[test]
    fn a_refusal_is_said_in_its_own_words() {
        let deny = json!({ "hookSpecificOutput": {
            "permissionDecision": "deny",
            "permissionDecisionReason": "STALE BUFFER",
        }});
        assert_eq!(
            answer(&deny),
            json!({ "decision": "deny", "reason": "STALE BUFFER" })
        );
        assert_eq!(answer(&json!({})), json!({}));
    }

    #[test]
    fn a_no_is_read_off_the_transcript() {
        let step = |status: &str, error: &str| {
            json!({ "type": "GENERIC", "status": status, "error": error }).to_string()
        };
        let no = "permission check failed for unsandboxed \"touch a\": user denied permission to run command:\ntouch a";
        assert!(is_refusal(&step("ERROR", no)));
        assert!(!is_refusal(&step("ERROR", "stream reading error")));
        let quoted = json!({ "type": "USER_INPUT", "status": "DONE", "content": no });
        assert!(!is_refusal(&quoted.to_string()), "said by you, not to you");
        assert!(!is_refusal("half a li"));
    }

    #[test]
    fn a_wait_is_read_off_the_title_wherever_a_read_ends() {
        let up = "text\x1b[2J\x1b]2;⚑ 1 needs you · Antigravity CLI · Run\x07more".as_bytes();
        for cut in 0..=up.len() {
            let mut t = WaitTitle::default();
            let (a, b) = up.split_at(cut);
            assert_eq!(t.read(a).or(t.read(b)), Some(true), "cut at {cut}");
        }
        let mut t = WaitTitle::default();
        assert_eq!(t.read(b"\x1b]11;?\x07\x1b[1mhi"), None, "not a title");
        assert_eq!(t.read(b"\x1b]2;Antigravity CLI\x1b\\"), Some(false));
        let both = [up, b"\x1b]2;\x07"].concat();
        assert_eq!(t.read(&both), Some(false), "the last one counts");
        assert_eq!(
            t.read(&[b"\x1b]2;".as_slice(), &[b'x'; 5000]].concat()),
            None
        );
        assert!(t.partial.is_empty(), "an endless title is let go");
    }

    #[test]
    fn a_transcript_is_known_by_where_it_lies() {
        let id = "f2556db4-cf36-4d8b-9701-f0fffe961422";
        let at = |s: &str| conversation_id(Path::new(s));
        assert_eq!(
            at(&format!(
                "/h/.gemini/antigravity-cli/brain/{id}/.system_generated/logs/transcript_full.jsonl"
            )),
            Some(id.to_string())
        );
        assert_eq!(at(&format!("/h/.claude/projects/-r/{id}.jsonl")), None);
        assert_eq!(
            at("/x/not-an-id/.system_generated/logs/transcript.jsonl"),
            None
        );
    }
}
