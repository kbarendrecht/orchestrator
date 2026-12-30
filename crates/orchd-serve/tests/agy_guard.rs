//! The push guard gives Antigravity the answer it gives Claude Code, in the one form
//! Antigravity listens to.
//!
//! **An integration test because the answer is an exit code.** `agy` runs the command
//! after a hook that exits 2, which is how the guard refuses everybody else, so a
//! refusal that is right in every function and exits wrong stops nothing.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn guard(main: &Path, extra: &[&str], payload: serde_json::Value) -> std::io::Result<Output> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_orch"))
        .args(["guard", "push", "--base", "main", "--main"])
        .arg(main)
        .args(extra)
        // Nobody to ask for a grant, and never the session this test may run in.
        .env_remove("ORCH_URL")
        .env_remove("ORCH_SESSION_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Taken, so it is closed once written.
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(payload.to_string().as_bytes())?;
    }
    child.wait_with_output()
}

#[test]
fn agy_is_refused_what_the_others_are_and_with_exit_0() {
    let main = orchd::testutil::scratch("agy-guard");
    let git = |args: &[&str]| orchd::testutil::git(&main, args);
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "a",
    ]);
    let tree = main.join("wt");
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "story",
        &tree.to_string_lossy(),
    ]);
    let into_main = format!("git -C {} checkout -b x", main.display());

    for (command, refused) in [
        ("git push origin story", false),
        ("ls -la", false),
        ("git push --force", true),
        ("git push origin main", true),
        ("cargo test && git push origin HEAD:main", true),
        (into_main.as_str(), true),
    ] {
        let theirs = guard(
            &main,
            &[],
            serde_json::json!({
                "tool_name": "Bash",
                "tool_input": { "command": command },
                "cwd": tree,
            }),
        )
        .expect("orch ran");
        assert_eq!(theirs.status.code() == Some(2), refused, "{command}");

        let agy = guard(
            &main,
            &["--agent", "agy"],
            serde_json::json!({
                "hookEventName": "PreToolUse",
                "conversationId": "c",
                "rootConversationId": "c",
                "cwd": tree,
                "toolCall": { "name": "run_command", "args": { "CommandLine": command } },
            }),
        )
        .expect("orch ran");
        assert_eq!(agy.status.code(), Some(0), "{command}");
        if refused {
            let said: serde_json::Value = serde_json::from_slice(&agy.stdout).expect("JSON");
            assert_eq!(said["decision"], "deny", "{command}");
            let reason = said["reason"].as_str().expect("a reason");
            assert_eq!(reason, String::from_utf8_lossy(&theirs.stderr).trim());
        } else {
            assert!(agy.stdout.is_empty(), "{command}");
        }
    }
    let _ = std::fs::remove_dir_all(&main);
}
