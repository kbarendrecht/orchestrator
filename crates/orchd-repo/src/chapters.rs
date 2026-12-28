//! A pull request's diff cut into the places a chapter names, and what is left over.
//!
//! The agent names lines and the daemon reads the code, so a chapter cannot show code
//! the PR does not have. What no chapter names is worked out here too, rather than
//! left to the agent's own count.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::diff::{FileDiff, Hunk, Row, RowKind};

/// Unchanged lines kept around a change, as in the diff pane.
const CONTEXT: u32 = 3;

/// Lines of one file. On the new side, unless `old` says otherwise.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts", rename = "ReviewPlace")
)]
pub struct Place {
    pub path: String,
    /// The first line. 0 is the whole file.
    #[serde(default)]
    pub from: u32,
    /// The last line. 0 is `from` alone.
    #[serde(default)]
    pub to: u32,
    #[serde(default)]
    pub old: bool,
}

impl Place {
    /// `after` is the new-side line a removed row stands before, so removed lines go
    /// with the new ones that replaced them.
    fn covers(&self, row: &Row, after: u32) -> bool {
        if self.from == 0 {
            return true;
        }
        let to = self.to.max(self.from);
        match (self.old, row.old, row.new) {
            (true, Some(n), _) | (false, _, Some(n)) => (self.from..=to).contains(&n),
            (true, None, _) => false,
            (false, _, None) => (self.from..=to + 1).contains(&after),
        }
    }

    pub fn name(&self) -> String {
        match (self.from, self.to) {
            (0, _) => self.path.clone(),
            (a, b) if b > a => format!("{}:{a}-{b}", self.path),
            (a, _) => format!("{}:{a}", self.path),
        }
    }
}

/// One changed file of the PR, with the name it had before.
pub struct Changed {
    pub old_path: Option<String>,
    pub diff: FileDiff,
}

impl Changed {
    fn is(&self, path: &str) -> bool {
        self.diff.path == path || self.old_path.as_deref() == Some(path)
    }
}

/// The PR's files between two commits, or only those `places` names.
pub fn read(cwd: &Path, base: &str, head: &str, places: Option<&[Place]>) -> Result<Vec<Changed>> {
    let range = format!("{base}..{head}");
    let mut out = Vec::new();
    for f in crate::diff::summary(cwd, &range)?.files {
        let named = |p: &Place| p.path == f.path || f.old_path.as_deref() == Some(&*p.path);
        if places.is_some_and(|places| !places.iter().any(named)) {
            continue;
        }
        let old = f.old_path.as_deref();
        out.push(Changed {
            diff: crate::diff::file_diff(cwd, &range, &f.path, old, CONTEXT, false)?,
            old_path: f.old_path,
        });
    }
    Ok(out)
}

/// The parts of the diff that `places` name, in the order they name the files.
pub fn named(files: &[Changed], places: &[Place]) -> Vec<FileDiff> {
    let mut order: Vec<&Changed> = Vec::new();
    for p in places {
        if let Some(f) = files.iter().find(|f| f.is(&p.path)) {
            if !order.iter().any(|o| o.diff.path == f.diff.path) {
                order.push(f);
            }
        }
    }
    order
        .into_iter()
        .map(|f| {
            cut(&f.diff, |row, after| {
                places.iter().any(|p| f.is(&p.path) && p.covers(row, after))
            })
        })
        .collect()
}

/// The parts no place names. A file with nothing to show line by line, a rename or a
/// binary, counts as named once a place has its path.
pub fn left_over(files: &[Changed], places: &[Place]) -> Vec<FileDiff> {
    files
        .iter()
        .filter_map(|f| {
            let mine: Vec<&Place> = places.iter().filter(|p| f.is(&p.path)).collect();
            if f.diff.hunks.is_empty() {
                return mine.is_empty().then(|| f.diff.clone());
            }
            let rest = cut(&f.diff, |row, after| {
                !mine.iter().any(|p| p.covers(row, after))
            });
            (!rest.hunks.is_empty()).then_some(rest)
        })
        .collect()
}

/// The first place that holds no change of this PR, which is a wrong path or lines
/// counted wrong.
pub fn missing<'a>(files: &[Changed], places: &'a [Place]) -> Option<&'a Place> {
    places.iter().find(|p| {
        let Some(f) = files.iter().find(|f| f.is(&p.path)) else {
            return true;
        };
        !f.diff.hunks.is_empty()
            && cut(&f.diff, |row, after| p.covers(row, after))
                .hunks
                .is_empty()
    })
}

/// Whether GitHub takes an inline comment on this line: one inside a hunk.
pub fn takes_comment(files: &[Changed], path: &str, line: u32, old: bool) -> bool {
    files
        .iter()
        .filter(|f| f.diff.path == path)
        .flat_map(|f| &f.diff.hunks)
        .flat_map(|h| &h.rows)
        .any(|r| if old { r.old } else { r.new } == Some(line))
}

/// `file` with only the changed rows `keep` takes, and the unchanged lines around them.
fn cut(file: &FileDiff, keep: impl Fn(&Row, u32) -> bool) -> FileDiff {
    let mut hunks = Vec::new();
    for h in &file.hunks {
        let mut after = h.new_start;
        let mut taken = Vec::with_capacity(h.rows.len());
        for row in &h.rows {
            taken.push(row.kind != RowKind::Context && keep(row, after));
            after = row.new.map_or(after, |n| n + 1);
        }
        let near = |i: usize| {
            let reach = CONTEXT as usize;
            taken
                .iter()
                .skip(i.saturating_sub(reach))
                .take(reach + 1 + reach.min(i))
                .any(|t| *t)
        };
        let mut open: Option<Hunk> = None;
        for (i, row) in h.rows.iter().enumerate() {
            let shown = match row.kind {
                RowKind::Context => near(i),
                _ => taken.get(i) == Some(&true),
            };
            if !shown {
                hunks.extend(open.take());
                continue;
            }
            open.get_or_insert_with(|| Hunk {
                old_start: row.old.unwrap_or(h.old_start),
                new_start: row.new.unwrap_or(h.new_start),
                header: h.header.clone(),
                gap_before: 0,
                rows: Vec::new(),
            })
            .rows
            .push(row.clone());
        }
        hunks.extend(open);
    }
    // A run of context alone is what stood between two parts that went elsewhere.
    hunks.retain(|h| h.rows.iter().any(|r| r.kind != RowKind::Context));
    FileDiff {
        hunks,
        ..file.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchd_base::git::git;

    /// Two changes far apart in `a.rs`, one new file and one rename.
    fn repo(tag: &str) -> (std::path::PathBuf, String, String) {
        let dir = std::env::temp_dir().join(format!("orchd-chapters-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| git(&dir, args).unwrap();
        run(&["init", "-q"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@example.com"]);
        let lines = |edit: &dyn Fn(u32) -> String| (1..=40).map(edit).collect::<String>();
        std::fs::write(dir.join("a.rs"), lines(&|n| format!("line {n}\n"))).unwrap();
        std::fs::write(dir.join("old.txt"), "same\n".repeat(9)).unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "base"]);
        let base = run(&["rev-parse", "HEAD"]).trim().to_string();
        std::fs::write(
            dir.join("a.rs"),
            lines(&|n| match n {
                5 => "five\n".into(),
                30 => String::new(),
                _ => format!("line {n}\n"),
            }),
        )
        .unwrap();
        std::fs::write(dir.join("b.rs"), "one\ntwo\nthree\n").unwrap();
        run(&["mv", "old.txt", "new.txt"]);
        run(&["add", "."]);
        run(&["commit", "-qm", "change"]);
        let head = run(&["rev-parse", "HEAD"]).trim().to_string();
        (dir, base, head)
    }

    fn at(path: &str, from: u32, to: u32) -> Place {
        Place {
            path: path.into(),
            from,
            to,
            old: false,
        }
    }

    fn changed(files: &[FileDiff]) -> Vec<(String, String)> {
        files
            .iter()
            .flat_map(|f| {
                f.hunks
                    .iter()
                    .flat_map(|h| &h.rows)
                    .filter(|r| r.kind != RowKind::Context)
                    .map(|r| (f.path.clone(), r.text.clone()))
            })
            .collect()
    }

    /// Every changed line is in a chapter or left over, and never in both.
    #[test]
    fn what_no_chapter_names_is_left_over() {
        let (dir, base, head) = repo("rest");
        let files = read(&dir, &base, &head, None).unwrap();
        let places = [at("a.rs", 5, 5), at("b.rs", 1, 2)];

        let shown = changed(&named(&files, &places));
        let words: Vec<&str> = shown.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(words, ["line 5", "five", "one", "two"]);

        let rest = left_over(&files, &places);
        let words: Vec<String> = changed(&rest).into_iter().map(|(_, t)| t).collect();
        assert_eq!(words, ["line 30", "three"]);
        assert!(
            rest.iter().any(|f| f.path == "new.txt"),
            "a rename nobody named was dropped"
        );
        let all = [at("a.rs", 0, 0), at("b.rs", 0, 0), at("old.txt", 0, 0)];
        assert!(left_over(&files, &all).is_empty(), "old names count too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_removed_line_is_named_from_either_side() {
        let (dir, base, head) = repo("removed");
        let files = read(&dir, &base, &head, None).unwrap();
        let old = Place {
            old: true,
            ..at("a.rs", 30, 30)
        };
        for place in [old, at("a.rs", 29, 30)] {
            let shown = changed(&named(&files, std::slice::from_ref(&place)));
            assert_eq!(shown.len(), 1, "{place:?}");
            assert_eq!(shown[0].1, "line 30");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_place_without_a_change_is_named() {
        let (dir, base, head) = repo("missing");
        let files = read(&dir, &base, &head, None).unwrap();
        for wrong in [at("a.rs", 15, 18), at("nope.rs", 0, 0)] {
            let places = [at("a.rs", 5, 5), wrong.clone()];
            assert_eq!(missing(&files, &places), Some(&wrong));
        }
        assert_eq!(missing(&files, &[at("new.txt", 0, 0)]), None);
        assert!(takes_comment(&files, "a.rs", 7, false), "context in a hunk");
        assert!(!takes_comment(&files, "a.rs", 15, false));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
