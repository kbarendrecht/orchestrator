//! What an Antigravity (`agy`) session is launched with: the folder that carries the
//! daemon's hooks and skills, and the trust its worktree needs.
//!
//! **All of it per process, and nothing in `~/.gemini`**, the rule [`crate::codex`]
//! keeps for `~/.codex`. What each flag rests on is measured in
//! `docs/assumptions.md`, under Antigravity.

use anyhow::{bail, Result};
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
