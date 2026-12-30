//! The vendored skills, handed to every session as a plugin directory.
//!
//! `skills/*/SKILL.md` are compiled in with `include_str!` for the same reason
//! the vendored prompts were: the daemon carries what it depends on
//! rather than resolving it from the agent's skill path, which holds whatever the
//! person running the daemon happens to have installed. The difference is what a
//! skill *is*. A vendored prompt is a first turn the daemon types; a skill is a
//! capability the session can reach for at any turn, including one a human is
//! driving by hand in the pane. `orch` is exactly that shape — every session gets
//! the binary and the environment for it, and until now nothing told a session it
//! was there.
//!
//! # `--plugin-dir` is per invocation, and that is the whole trap
//!
//! Measured against Claude Code 2.1.260: a session spawned with `--plugin-dir`
//! runs the skill both ways, typed as `/orchd:orch` and picked up by the model
//! from its description. Resuming that same session id *without* the flag answers
//! `Unknown command`. So the flag is not a property of the conversation, it is a
//! property of the process — and every spawn has to push it, resumes and forks
//! included. It reaches them through [`crate::launch::session_flags`], beside the
//! settings file, because these sites have drifted before: that is the whole story
//! in [`crate::launch::session_env`]'s docblock.
//!
//! A missing directory is not an error to Claude Code — it starts and says
//! nothing — which is why the flag is pushed unconditionally and [`write_plugin`]
//! is allowed to fail non-fatally. The degraded outcome is a session without the
//! skill, never a session that would not start.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

use crate::config::Config;

/// What a session can ask the daemon for. Teaches the `orch` CLI, which is on
/// every session's `PATH` already.
pub const ORCH: &str = include_str!("../../../skills/orch/SKILL.md");

/// Getting a PR green, mechanically: take the base in, fix the red, amend, push,
/// watch.
///
/// Converted from `commands/fix-pr.md`, and the six values that prompt substituted
/// reach it through the *environment* rather than a context call. That is not
/// symmetry with `triage` for its own sake: the daemon is already building that
/// run's environment, so a context route would be a second way to read values it
/// holds at that moment.
pub const FIX_PR: &str = include_str!("../../../skills/fix-pr/SKILL.md");

/// Working a PR's review threads in a pane, with a person watching.
///
/// **The answer to the rail's review button**: one agent and one terminal in front
/// of you. There was a second review verb, an overlay of cards; it was removed.
///
/// Vendored from the monorepo's own `/resolve`, which is where it was proven —
/// and generalised on the way, per this repo's own rule about one repo not being
/// the specification: no owner/repo hardcoded, no tracker tool named (the repo's
/// tracker skill knows those), and the task runner hedged.
///
/// It asks with `AskUserQuestion` rather than over the ask channel, which is right
/// for a pane: the person is reading the terminal.
pub const HANDLE_REVIEW: &str = include_str!("../../../skills/handle-review/SKILL.md");

/// Reviewing a PR, usually someone else's, in a pane with a person watching.
///
/// Generalised from the monorepo's own review skill: its evidence bar and its
/// re-review verdicts are kept, and its rules are not. A repo's rules are found in
/// the repo (`CLAUDE.md`, `AGENTS.md`, lint configs, its own review guidance), so the
/// skill means something in a repo it has never seen. A repo with a review it
/// already trusts sets `review_prompt` and this one is never typed.
pub const REVIEW: &str = include_str!("../../../skills/review/SKILL.md");

/// Questions in rounds on the Refine tab, answered through the session's queue.
pub const REFINE: &str = include_str!("../../../skills/refine/SKILL.md");

/// A PR explained in chapters, and then whichever review the checkout uses.
///
/// It names no rule and no repo: the review to run is an argument, so a repo's own
/// review skill needs no change to be used from it. Gated, see [`GATED`].
pub const WALKTHROUGH: &str = include_str!("../../../skills/walkthrough/SKILL.md");
/// The directory [`WALKTHROUGH`] is written to, which is the name it is typed by.
pub const WALKTHROUGH_NAME: &str = "walkthrough";

/// The four values a fix run finds in its environment.
///
/// Named here because **the two halves must agree**: `spawn::spawn_fix_pr_session`
/// sets these and `skills/fix-pr/SKILL.md` reads them, and a rename on one side
/// alone is silent — the skill would fall back to asking `gh` for a value the
/// daemon had already handed it, or stop for one it thinks is missing.
pub const VAR_PR: &str = "ORCH_PR";
pub const VAR_UPSTREAM: &str = "ORCH_UPSTREAM";
pub const VAR_UPSTREAM_REMOTE: &str = "ORCH_UPSTREAM_REMOTE";
pub const VAR_LOGIN: &str = "ORCH_LOGIN";
/// The daemon's authorship answer, `yes` or `no`: may this session rewrite and
/// force-push the PR's branch. `forge::Pr::push_refusal` decides it, and the
/// skills read it rather than asking whose name is on the head repo — which is
/// the question the daemon stopped asking because it was wrong both ways.
pub const VAR_MAY_PUSH: &str = "ORCH_MAY_PUSH";
/// The pane review pass: what language to write a reply in when the thread it
/// answers does not settle it.
pub const VAR_LANGUAGE: &str = "ORCH_LANGUAGE";

/// Every vendored skill, as `(directory name, body)`.
///
/// A table rather than a write per skill, because the writer and the frontmatter
/// test both walk it: adding a skill is then a line here, and it cannot be
/// written out without also being checked.
pub const VENDORED: &[(&str, &str)] = &[
    ("orch", ORCH),
    ("fix-pr", FIX_PR),
    ("handle-review", HANDLE_REVIEW),
    ("refine", REFINE),
    ("review", REVIEW),
];

/// Skills written only while the checkout has `walkthrough_preview` on, and removed
/// while it does not: every session reads the description of each one it finds.
pub const GATED: &[(&str, &str)] = &[(WALKTHROUGH_NAME, WALKTHROUGH)];

/// The file behind a slash command an agent printed, `/research` or
/// `/orchd:review`, when the session it was printed in could run it.
///
/// **Only where Claude Code looks for one on disk**: the workspace's own
/// `.claude/skills/<n>/SKILL.md` and `.claude/commands/<n>.md`, the same two under
/// `home`'s `.claude`, and this daemon's vendored skills for the `orchd:`
/// namespace. A command namespace (`/a:b`) is a subfolder of `commands/`. Built-in
/// commands and marketplace plugins have no file here and are never offered, which
/// is the safe way round for a link that runs what it names.
///
/// `None` for a name that is not a plain command name, so nothing a terminal
/// printed can make this read outside those folders.
pub fn command_file(name: &str, workspace: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let plain = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let parts: Vec<&str> = name.split(':').collect();
    if parts.is_empty() || parts.len() > 2 || !parts.iter().all(|p| plain(p)) {
        return None;
    }
    if let [ns, skill] = parts[..] {
        if ns == "orchd" {
            return VENDORED
                .iter()
                .any(|(n, _)| *n == skill)
                .then(|| {
                    plugin_dir()
                        .ok()
                        .map(|d| d.join("skills").join(skill).join("SKILL.md"))
                })
                .flatten();
        }
    }
    let roots = std::iter::once(workspace.join(".claude")).chain(home.map(|h| h.join(".claude")));
    for root in roots {
        let candidates = match parts[..] {
            [one] => vec![
                root.join("skills").join(one).join("SKILL.md"),
                root.join("commands").join(format!("{one}.md")),
            ],
            [ns, one] => vec![root.join("commands").join(ns).join(format!("{one}.md"))],
            _ => vec![],
        };
        if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
            return Some(found);
        }
    }
    None
}

/// Whose skill it is, as the automations page groups them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts", rename = "SkillOwner")
)]
pub enum Owner {
    /// The checkout's `.claude`.
    Project,
    /// The user's own `~/.claude`.
    You,
}

/// A skill or command somebody wrote, as it is typed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts", rename = "OwnSkill")
)]
pub struct Own {
    pub name: String,
    pub owner: Owner,
    /// The first line of its frontmatter description, or empty.
    pub about: String,
}

/// The most skills listed for one owner, and the most read of one file's head.
const MAX_OWN: usize = 300;
const MAX_HEAD: u64 = 8 * 1024;

/// Every skill and command [`command_file`] would find by name, for a picker.
///
/// A name in both places is the project's, the order `command_file` looks in.
/// Marketplace plugins are left out for the reason they are there: they have no file
/// in a place this knows.
pub fn own(workspace: &Path, home: Option<&Path>) -> Vec<Own> {
    let mut out: Vec<Own> = Vec::new();
    let roots = [(Owner::Project, Some(workspace)), (Owner::You, home)];
    for (owner, root) in roots {
        let Some(root) = root.map(|r| r.join(".claude")) else {
            continue;
        };
        let mut names = names_in(&root.join("skills"));
        for n in names_in(&root.join("commands")) {
            // A folder of commands is a namespace, `/a:b`.
            let sub = root.join("commands").join(&n);
            if sub.is_dir() {
                names.extend(names_in(&sub).into_iter().map(|c| format!("{n}:{c}")));
            }
            names.push(n);
        }
        names.sort();
        names.dedup();
        for name in names.into_iter().take(MAX_OWN) {
            if out.iter().any(|o| o.name == name) {
                continue;
            }
            // Asked of the one function that decides what a name runs, so the picker
            // cannot offer a line nothing answers.
            let Some(file) = command_file(&name, workspace, home) else {
                continue;
            };
            let about = head_of(&file)
                .and_then(|h| description(&h))
                .unwrap_or_default();
            out.push(Own { name, owner, about });
        }
    }
    out
}

fn names_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".md").map_or(n.clone(), str::to_string)
        })
        .collect()
}

fn head_of(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let f = std::fs::File::open(path).ok()?;
    f.take(MAX_HEAD).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The `description:` of a frontmatter block, its first 200 characters. A block
/// scalar (`>`, `|`) is read from the line under it.
fn description(head: &str) -> Option<String> {
    let block = head.strip_prefix("---")?.split("\n---").next()?;
    let mut lines = block.lines();
    let first = lines.find_map(|l| l.strip_prefix("description:"))?.trim();
    let text = match first {
        ">" | "|" | ">-" | "|-" => lines.next()?.trim(),
        t => t.trim_matches(['"', '\'']),
    };
    Some(text.chars().take(200).collect())
}

/// The plugin manifest.
///
/// `name` is the namespace a skill is invoked through — `/orchd:orch` — so it is
/// part of the interface and not free to change. The version is the daemon's, so
/// a report saying which skill it had says which daemon wrote it.
const MANIFEST: &str = concat!(
    r#"{"name":"orchd","description":"What a session can ask the orchestrator it runs inside for.","version":""#,
    env!("CARGO_PKG_VERSION"),
    r#""}"#
);

/// Where the plugin directory lives.
///
/// Under the daemon's own config dir, never inside the checkout it is driving —
/// the same rule as the rendered prompts and for the same two reasons: the repo's
/// worktree-edit-boundary hook blocks a write under the main checkout that lands
/// outside the worktree, and a file inside a worktree would make that tree dirty,
/// which the review flow then reads as your work.
pub fn plugin_dir() -> Result<PathBuf> {
    Ok(Config::config_dir()?.join("plugin"))
}

/// The plugin-dir argv, or nothing when the directory could not be resolved at
/// all.
///
/// Reached through [`crate::launch::session_flags`], which is what every spawn
/// site calls. Uniform on purpose: a site that opts out is a site that silently
/// differs, and the cost of carrying it is two argv words.
///
/// It used to say the story run's `--allowedTools` would not let it invoke a skill
/// anyway. That was never measured and is false — the module doc above has the
/// measurement.
pub fn flag() -> Vec<String> {
    match plugin_dir() {
        Ok(dir) => vec![
            "--plugin-dir".to_string(),
            dir.to_string_lossy().into_owned(),
        ],
        Err(e) => {
            tracing::warn!("no plugin dir, sessions get no orch skill: {e:#}");
            Vec::new()
        }
    }
}

/// What tells a Codex session the daemon's skills are there.
///
/// **Codex has no `--plugin-dir`.** It finds skills in a repo's `.agents/skills`,
/// which it reads only for a project it trusts and which would put the daemon's
/// files in your checkout, and in `~/.agents/skills`, which would hand them to
/// every Codex you run. Its plugins install into a cache that outlives the
/// process. So the skills stay where [`write_plugin`] puts them for Claude Code,
/// and these instructions name each one and its file, handed to the process as
/// `developer_instructions`, the per-invocation layer Codex does have. Measured on
/// 0.162.1: told the path that way, it reads the file and follows it.
///
/// The line a run types is [`crate::agent::Agent::skill_line`]'s, which is what
/// the first sentence teaches it to recognise.
pub fn codex_instructions() -> Option<String> {
    let dir = plugin_dir().ok()?.join("skills");
    let mut out = String::from(
        "You are running inside orchd, the orchestrator that started this session. \
         It carries skills of its own as files. When a message is `orchd:<name>` \
         followed by arguments, or a task matches one of the descriptions below, read \
         that skill's file and follow it, taking the arguments as its input.\n",
    );
    // A gated skill only when [`write_plugin`] put it there: naming a file that is
    // not on disk would send Codex to read nothing.
    let gated = GATED
        .iter()
        .filter(|(name, _)| dir.join(name).join("SKILL.md").is_file());
    for (name, body) in VENDORED.iter().chain(gated) {
        let description = body
            .split("---")
            .nth(1)
            .and_then(|head| head.lines().find_map(|l| l.strip_prefix("description:")))
            .map(str::trim)
            .unwrap_or("");
        out.push_str(&format!(
            "- orchd:{name} ({}): {description}\n",
            dir.join(name).join("SKILL.md").display()
        ));
    }
    Some(out)
}

/// Write the plugin directory, returning where it went.
///
/// Every start and always overwriting, because this is the daemon's file the way
/// `hooks.json` is: the shipped copy is the only correct one, and an edit to it
/// would be a skill describing a daemon that is no longer running.
pub fn write_plugin(walkthrough: bool) -> Result<PathBuf> {
    let dir = plugin_dir()?;
    write_plugin_at(&dir, walkthrough)?;
    write_agy(&crate::agy::dir()?, walkthrough)?;
    Ok(dir)
}

/// The same skills for Antigravity, in the folder its sessions are given
/// ([`crate::agy::dir`]), and what tells it that `orchd:<name>` means one of them.
///
/// It lists the skills to the model itself, so unlike [`codex_instructions`] this
/// names none. It says where they are, because a repo may have a skill of the same
/// name, and that `orch` needs the network: Antigravity's sandbox keeps a command off
/// the daemon's port, and every call failed once before it was run again without.
fn write_agy(dir: &Path, walkthrough: bool) -> Result<()> {
    let skills = dir.join(".agents").join("skills");
    write_skills(&skills, walkthrough)?;
    let at = dir.join("AGENTS.md");
    let text = format!(
        "You are running inside orchd, the orchestrator that started this session. When a \
         message is `orchd:<name>` followed by arguments, follow the skill of that name in \
         {}, taking the arguments as its input. The `orch` command talks to a local \
         port, which the sandbox blocks: run it with `BypassSandbox` set to true.\n",
        skills.display()
    );
    std::fs::write(&at, text).with_context(|| format!("writing {}", at.display()))
}

/// The half that takes a directory, so a test can exercise the layout without
/// setting `ORCHD_CONFIG_DIR` — one process-wide variable would race the tests
/// beside it (the same reasoning as `firstrun`'s `tmp`).
fn write_plugin_at(dir: &Path, walkthrough: bool) -> Result<()> {
    let meta = dir.join(".claude-plugin");
    std::fs::create_dir_all(&meta).with_context(|| format!("creating {}", meta.display()))?;
    std::fs::write(meta.join("plugin.json"), MANIFEST)
        .with_context(|| format!("writing {}", meta.join("plugin.json").display()))?;
    write_skills(&dir.join("skills"), walkthrough)
}

/// Every vendored skill under `skills`, and nothing left of the ones that went.
fn write_skills(skills: &Path, walkthrough: bool) -> Result<()> {
    let gated = GATED.iter().filter(|_| walkthrough);
    for (name, body) in VENDORED.iter().chain(gated) {
        let at = skills.join(name);
        std::fs::create_dir_all(&at).with_context(|| format!("creating {}", at.display()))?;
        std::fs::write(at.join("SKILL.md"), body)
            .with_context(|| format!("writing {}", at.join("SKILL.md").display()))?;
    }
    if !walkthrough {
        // Turned off after a start that wrote them: the directory outlives the
        // process, and Claude Code loads whatever it finds there.
        for (name, _) in GATED {
            remove_written(skills, name);
        }
    }
    prune(skills);
    Ok(())
}

/// The skills an earlier build shipped and this one does not.
///
/// **Named, not inferred from [`VENDORED`].** A folder in the plugin dir that is
/// not vendored may be one this daemon wrote, or one somebody put there by hand,
/// and only the first is the writer's to remove.
const RETIRED: &[&str] = &["green", "grill", "preview", "story"];

/// Remove a skill an earlier build wrote and this one no longer ships.
///
/// The directory outlives the build that wrote it, and Claude Code loads every
/// skill it finds there, so a skill dropped from [`VENDORED`] would otherwise stay
/// callable in every session forever. Only [`RETIRED`] names are touched, only the
/// `SKILL.md` this writer put there is removed, and the directory only once it is
/// empty. Best effort: a leftover is a stale skill, not a broken start.
fn prune(skills: &Path) {
    for name in RETIRED {
        remove_written(skills, name);
    }
}

/// Remove the `SKILL.md` this writer put under `name`, and the directory once it is
/// empty — never anything else somebody left beside it.
fn remove_written(skills: &Path, name: &str) {
    let at = skills.join(name);
    let _ = std::fs::remove_file(at.join("SKILL.md"));
    let _ = std::fs::remove_dir(&at);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frontmatter name is what `/orchd:<name>` resolves through, and the
    /// description is the whole of what the model has to decide on. A skill
    /// missing either loads as nothing, silently.
    #[test]
    fn every_vendored_skill_has_frontmatter() {
        for (name, body) in VENDORED.iter().chain(GATED) {
            let head = body.split("---").nth(1).expect("frontmatter block");
            assert!(
                head.contains(&format!("name: {name}")),
                "{name}'s frontmatter must name it {name}"
            );
            assert!(head.contains("description:"), "{name} needs a description");
        }
    }

    /// Antigravity gets every skill where it looks for them, and is told what the line
    /// a run types means ([`crate::agent::Agent::skill_line`]).
    #[test]
    fn antigravity_has_the_same_skills() {
        let dir = std::env::temp_dir().join(format!("orchd-agy-skills-{}", std::process::id()));
        write_agy(&dir, false).unwrap();
        for (name, body) in VENDORED {
            let at = dir.join(".agents/skills").join(name).join("SKILL.md");
            assert_eq!(std::fs::read_to_string(at).unwrap(), *body);
        }
        let told = std::fs::read_to_string(dir.join("AGENTS.md")).unwrap();
        assert!(told.contains("`orchd:<name>`"), "{told}");
        assert!(told.contains(&dir.join(".agents/skills").display().to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A skill an earlier build shipped is gone after the next write, and a skill
    /// the writer never shipped is not its to remove — not even its `SKILL.md`.
    #[test]
    fn a_skill_no_longer_shipped_is_removed() {
        let dir = std::env::temp_dir().join(format!("orchd-prune-{}", std::process::id()));
        let old = dir.join("skills").join("green");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("SKILL.md"), "---\nname: green\n---\n").unwrap();
        let kept = dir.join("skills").join("mine");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("SKILL.md"), "---\nname: mine\n---\n").unwrap();
        // Beside a retired skill, a file that is not the writer's.
        let leftover = dir.join("skills").join("story");
        std::fs::create_dir_all(&leftover).unwrap();
        std::fs::write(leftover.join("SKILL.md"), "---\nname: story\n---\n").unwrap();
        std::fs::write(leftover.join("notes.txt"), "not the daemon's").unwrap();

        write_plugin_at(&dir, false).unwrap();

        assert!(!old.exists(), "a dropped skill must not stay callable");
        assert!(
            kept.join("SKILL.md").exists(),
            "a skill somebody else put there is not the writer's"
        );
        assert!(!leftover.join("SKILL.md").exists(), "a retired skill goes");
        assert!(
            leftover.join("notes.txt").exists(),
            "and only its SKILL.md is the writer's"
        );
        for (name, _) in VENDORED {
            assert!(dir.join("skills").join(name).join("SKILL.md").exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A printed `/name` is a command only where a file says so, and nothing a
    /// terminal printed reads outside the command folders.
    #[test]
    fn a_printed_command_is_one_only_where_its_file_is() {
        let ws = std::env::temp_dir().join(format!("orchd-cmdfile-ws-{}", std::process::id()));
        let home = std::env::temp_dir().join(format!("orchd-cmdfile-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(ws.join(".claude/skills/research")).unwrap();
        std::fs::write(ws.join(".claude/skills/research/SKILL.md"), "x").unwrap();
        std::fs::create_dir_all(ws.join(".claude/commands/team")).unwrap();
        std::fs::write(ws.join(".claude/commands/team/sync.md"), "x").unwrap();
        std::fs::create_dir_all(home.join(".claude/commands")).unwrap();
        std::fs::write(home.join(".claude/commands/mine.md"), "x").unwrap();

        let found = |n: &str| command_file(n, &ws, Some(&home)).is_some();
        assert!(found("research"), "the repo's skill");
        assert!(found("team:sync"), "a namespaced command is a subfolder");
        assert!(found("mine"), "the user's own command");
        assert!(found("orchd:review"), "the daemon's own");
        assert!(!found("thingy"), "a name with no file is not a command");
        assert!(!found("orchd:thingy"), "nor one the daemon does not ship");
        for hostile in ["../etc", "a/b", "", "a:b:c", "re search"] {
            assert!(!found(hostile), "{hostile:?} is not a command name");
        }
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A name back in [`VENDORED`] has to leave [`RETIRED`], or the prune that runs
    /// after the write deletes the skill it just wrote, on every start.
    #[test]
    fn no_shipped_skill_is_also_retired() {
        for name in RETIRED {
            assert!(
                !VENDORED.iter().any(|(v, _)| v == name),
                "{name} is shipped and retired, so the prune removes it right after the write"
            );
        }
    }

    #[test]
    fn the_picker_lists_what_a_typed_name_would_run() {
        let dir = std::env::temp_dir().join(format!("own-{}", uuid::Uuid::new_v4()));
        let (ws, home) = (dir.join("ws"), dir.join("home"));
        let put = |root: &Path, at: &str, body: &str| {
            let p = root.join(".claude").join(at);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        };
        put(
            &ws,
            "skills/plan/SKILL.md",
            "---\nname: plan\ndescription: Write a plan\n---\nx",
        );
        put(&ws, "skills/empty/notes.md", "no skill here");
        put(
            &home,
            "skills/plan/SKILL.md",
            "---\ndescription: mine\n---\n",
        );
        put(
            &home,
            "commands/git/tidy.md",
            "---\ndescription: >-\n  Folded text\n---\n",
        );
        let got = own(&ws, Some(&home));
        let rows: Vec<_> = got
            .iter()
            .map(|o| (o.name.as_str(), o.owner, o.about.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("plan", Owner::Project, "Write a plan"),
                ("git:tidy", Owner::You, "Folded text")
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Codex is told each skill by name, file and description, and a skill
    /// whose description did not make it is one the model never reaches for.
    #[test]
    fn codex_is_told_every_skill_and_what_it_is_for() {
        let text = codex_instructions().expect("a plugin dir in a test");
        for (name, _) in VENDORED {
            let line = text
                .lines()
                .find(|l| l.starts_with(&format!("- orchd:{name} (")))
                .unwrap_or_else(|| panic!("{name} is not named"));
            assert!(line.contains(&format!("/skills/{name}/SKILL.md): ")));
            assert!(
                line.len() > format!("- orchd:{name} ()").len() + 40,
                "{name} has no description: {line}"
            );
        }
    }

    /// The fix run's two halves, checked against each other.
    ///
    /// A run gets these four out of its environment rather than out of a context
    /// call, so nothing at runtime would complain if the skill read a name the
    /// spawner does not set: it would quietly take the `gh` fallback for a value
    /// it had been given, and the run would rebase onto whatever it worked out for
    /// itself. That is the failure this test exists for.
    #[test]
    fn a_skill_reads_the_variables_its_run_is_given() {
        for (name, body, vars) in [
            (
                "fix-pr",
                FIX_PR,
                &[
                    VAR_PR,
                    VAR_UPSTREAM,
                    VAR_UPSTREAM_REMOTE,
                    VAR_LOGIN,
                    VAR_MAY_PUSH,
                ][..],
            ),
            // The pane pass gets three and reads all of them. It deliberately does
            // *not* read `VAR_LOGIN`, which its run does not set: its authorship
            // stop reads the daemon's `VAR_MAY_PUSH`, and asks `gh` the same
            // question when typed by hand.
            (
                "handle-review",
                HANDLE_REVIEW,
                &[VAR_PR, VAR_LANGUAGE, VAR_MAY_PUSH][..],
            ),
            (
                "review",
                REVIEW,
                &[VAR_PR, VAR_LANGUAGE, VAR_UPSTREAM, VAR_UPSTREAM_REMOTE][..],
            ),
        ] {
            for v in vars {
                assert!(
                    body.contains(&format!("${v}")),
                    "skills/{name}/SKILL.md never reads ${v}, which its run sets"
                );
            }
        }
        // And the other way for the one variable that is easy to reach for and is
        // not there: the pane pass has no `$ORCH_LOGIN`, so a stop written against
        // it would compare against the empty string and pass.
        assert!(
            !HANDLE_REVIEW.contains(&format!("${VAR_LOGIN}")),
            "handle-review reads ${VAR_LOGIN}, which its run does not set"
        );
    }

    /// No vendored skill may name a task runner.
    ///
    /// **A file shipped with the daemon guessing at the repo it lands in.** Four of
    /// them said `mise run pre-commit:run`, hedged as "where it exists" — and that
    /// hedge was carrying the whole sentence, because the task exists in no repo
    /// this was ever run against: one calls it `pre-commit`, one has `lint` and
    /// `test`, and this repo has only a git hook. A run following that line either
    /// found nothing or checked nothing, and neither said so.
    ///
    /// They say `run this repo's checks` now, and there is deliberately no setting
    /// behind it — a `checks_command` was built and reverted, because a repo with
    /// many kinds of check has no single answer to put in one, and a config field
    /// only moves the guess from the skill into the daemon. The agent is in the
    /// repo and can read what it says.
    ///
    /// **Matched on whole words, and the list holds only unambiguous ones.** Two
    /// drafts of this failed on the skills' own prose: `just`, `rake` and `invoke`
    /// are task runners *and* ordinary English, and `promise` contains `mise`. A
    /// check that fires on a sentence is one people learn to work around, which is
    /// the argument `clippy::indexing_slicing` already lost here.
    #[test]
    fn no_vendored_skill_names_a_task_runner() {
        for (name, body) in VENDORED {
            // Whole words, so `promise` is not `mise`. Split the same way the
            // language check below does.
            for word in body.split(|c: char| !c.is_alphanumeric()) {
                assert!(
                    word != "mise",
                    "skills/{name} names `mise`, which is one repo's task runner"
                );
            }
            // Phrases are unambiguous on their own and need no boundary.
            for runner in ["npm run", "yarn run", "pnpm run", "bundle exec", "nx run"] {
                assert!(
                    !body.contains(runner),
                    "skills/{name} names `{runner}`, which is one repo's task runner"
                );
            }
        }
        /* And every skill that pushes still asks for the checks, so the line was not
        deleted along with the command it named.

        **Over `VENDORED` rather than a second list**, which is the whole reason
        that table exists: a fifth pushing skill added there would have been written
        to disk and checked for `mise` while silently escaping this half. */
        for (name, body) in VENDORED {
            /* **Derived from the body, not from a list of names.** Naming the four
            was a second list by another spelling — the thing the paragraph above
            says this avoids — so a fifth pushing skill would have been written to
            disk, checked for `mise`, and skipped by the `continue`. A skill that
            pushes says `--force-with-lease`, because the daemon's guard denies
            every other form. */
            if !body.contains("--force-with-lease") {
                continue;
            }
            assert!(
                body.contains("this repo's checks"),
                "skills/{name} pushes without running this repo's checks"
            );
        }
    }

    /// The language a run writes replies in is a setting, and a skill cannot have
    /// it substituted — so it has to *read* it. Moved here from `prompt.rs`, where
    /// the same rule was checked against the rendered template this replaced.
    #[test]
    fn the_review_skill_reads_the_language_rather_than_naming_one() {
        assert!(
            HANDLE_REVIEW.contains(&format!("${VAR_LANGUAGE}")),
            "the review skill hardcodes a language"
        );
        for (name, body) in VENDORED {
            for word in body.split(|c: char| !c.is_alphabetic()) {
                assert!(
                    !["Dutch", "Portuguese", "Nederlands"].contains(&word),
                    "{name} names a language instead of asking for one"
                );
            }
        }
    }

    #[test]
    fn manifest_is_json_and_names_the_namespace() {
        let v: serde_json::Value = serde_json::from_str(MANIFEST).expect("valid json");
        assert_eq!(
            v["name"], "orchd",
            "the namespace `/orchd:orch` resolves through"
        );
    }

    /// The two paths are Claude Code's, not ours: a manifest somewhere else is a
    /// plugin with no namespace, and a `SKILL.md` somewhere else is not found at
    /// all. Neither failure says anything at spawn time.
    #[test]
    fn writing_lays_out_what_claude_code_looks_for() {
        let dir = std::env::temp_dir().join(format!("orchd-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_plugin_at(&dir, false).expect("write the plugin");
        assert!(dir.join(".claude-plugin/plugin.json").is_file());
        assert!(dir.join("skills/orch/SKILL.md").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The walkthrough exists only where a review starts one: written with the flag on,
    /// gone when it is turned off, and nothing beside it goes with it.
    #[test]
    fn a_gated_skill_follows_the_flag_both_ways() {
        let dir = std::env::temp_dir().join(format!("orchd-gated-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let at = dir.join("skills").join(WALKTHROUGH_NAME);

        write_plugin_at(&dir, true).unwrap();
        assert!(at.join("SKILL.md").is_file(), "the flag on wrote no skill");
        std::fs::write(at.join("notes.txt"), "mine").unwrap();

        write_plugin_at(&dir, false).unwrap();
        assert!(!at.join("SKILL.md").exists(), "still callable with it off");
        assert!(
            at.join("notes.txt").exists(),
            "a file that is not ours went"
        );
        assert!(dir.join("skills/orch/SKILL.md").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
