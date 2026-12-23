//! The page a session shows on its Preview tab (`orch preview open`).
//!
//! One path per session, relative to the session's own directory, so a worktree
//! that moves keeps pointing at its page. A file per session for the reason the
//! queue and the refinement have one: a resume rebuilds the record and would drop it.
//! The page itself is never copied here — `preview.rs` serves it from the
//! worktree, so an agent's edit is what the next load shows.

use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use crate::model::SessionId;

/// The page a session shows, and how many times it was opened.
///
/// `opened` is what makes the tab reload. An agent edits its page and runs `orch
/// preview open` again with the same path; without a counter the snapshot would not
/// change and the tab would keep showing the page before the edit.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "snapshot.d.ts", rename = "ShownPage")
)]
pub struct Shown {
    pub path: String,
    #[serde(default)]
    pub opened: u32,
}

/// Check a path an agent asked to show, against the directory its session runs in,
/// and answer it relative to that directory.
///
/// Refused: anything that is not an `.html` file that exists, and anything that
/// leaves the directory — the tab serves from the worktree, and a path out of it
/// would be a way to put any file on the machine in front of the page.
pub fn check(cwd: &Path, asked: &str) -> Result<String, String> {
    let asked = asked.trim();
    if asked.is_empty() {
        return Err("no file named".into());
    }
    let p = Path::new(asked);
    let rel: PathBuf = if p.is_absolute() {
        p.strip_prefix(cwd)
            .map_err(|_| {
                format!(
                    "{asked} is outside this session's worktree ({})",
                    cwd.display()
                )
            })?
            .to_path_buf()
    } else {
        p.to_path_buf()
    };
    if rel
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!("{asked} leaves this session's worktree"));
    }
    if !rel
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
    {
        return Err(format!("{asked} is not an .html file"));
    }
    if !cwd.join(&rel).is_file() {
        return Err(format!("{asked} does not exist in this session's worktree"));
    }
    Ok(rel.to_string_lossy().into_owned())
}

fn dir() -> Result<PathBuf> {
    Ok(crate::config::Config::config_dir()?.join("shown"))
}

fn path_in(dir: &Path, id: SessionId) -> PathBuf {
    dir.join(format!("{id}.json"))
}

/// Write one session's shown page. Under the global write lock, on the queue's
/// terms (`crate::queue::save`).
pub fn save(id: SessionId, page: &Shown) -> Result<()> {
    let path = path_in(&dir()?, id);
    let bytes = serde_json::to_vec(page)?;
    orchd_base::atomic::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))
}

/// The pages of the sessions that exist. Reads only; [`prune`] is the boot's sweep,
/// for the reason `crate::queue::load_all` gives.
pub fn load_all(known: &HashSet<SessionId>) -> HashMap<SessionId, Shown> {
    let mut out = HashMap::new();
    let Ok(d) = dir() else {
        return out;
    };
    for id in known {
        let path = path_in(&d, *id);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        match serde_json::from_slice::<Shown>(&bytes).ok() {
            Some(p) => {
                out.insert(*id, p);
            }
            None => orchd_base::atomic::set_aside(&path, &"not a shown page"),
        }
    }
    out
}

/// Delete the files of sessions that are gone. See [`crate::queue::prune`].
pub fn prune(known: &HashSet<SessionId>) {
    if let Ok(d) = dir() {
        crate::queue::prune_in(&d, known, "shown page");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_html_file_inside_the_worktree_is_shown() {
        let cwd = std::env::temp_dir().join(format!("orchd-shown-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(cwd.join(".plan/preview/settings")).unwrap();
        std::fs::write(cwd.join(".plan/preview/settings/index.html"), "<p>x</p>").unwrap();
        std::fs::write(cwd.join("notes.txt"), "x").unwrap();

        assert_eq!(
            check(&cwd, ".plan/preview/settings/index.html").unwrap(),
            ".plan/preview/settings/index.html"
        );
        let abs = cwd.join(".plan/preview/settings/index.html");
        assert_eq!(
            check(&cwd, &abs.to_string_lossy()).unwrap(),
            ".plan/preview/settings/index.html"
        );
        for (asked, why) in [
            ("notes.txt", "not an .html"),
            ("gone.html", "does not exist"),
            ("../elsewhere.html", "leaves"),
            ("/etc/passwd.html", "outside"),
            ("", "no file"),
        ] {
            let e = check(&cwd, asked).unwrap_err();
            assert!(e.contains(why), "{asked}: {e}");
        }
        let _ = std::fs::remove_dir_all(&cwd);
    }
}
