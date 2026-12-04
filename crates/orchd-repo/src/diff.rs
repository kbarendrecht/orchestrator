use anyhow::{bail, Result};
use serde::Serialize;
use std::path::Path;

use orchd_base::git::git;
// The shapes this module measures; they live with the rest of the data model.
use orchd_base::model::DiffFile;

/// Eager cap: past this a file is listed but its hunks are only fetched on
/// explicit request (§5).
pub const EAGER_LINE_CAP: usize = 2000;

// ---------------------------------------------------------------------------
// Base
// ---------------------------------------------------------------------------

/// What the diff is taken against (§5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Base {
    /// Everything done on the branch, including uncommitted work.
    #[default]
    Upstream,
    /// Uncommitted work only.
    Head,
    /// What exists only here: commits on no remote, and the working tree.
    Pushed,
    /// The PR's own base branch.
    PrBase,
}

/// Resolve a base to a concrete commit.
///
/// Two-dot against the merge-base **commit**, not the ref, or develop's own
/// commits appear as your deletions (§5). This matches how `worktree-create`
/// bases branches and how `gh pr create` resolves the PR base, so the diff view
/// and the PR agree.
pub fn resolve_base(
    cwd: &Path,
    base: Base,
    upstream: &str,
    pr_base: Option<&str>,
) -> Result<String> {
    match base {
        Base::Upstream => Ok(git(cwd, &["merge-base", upstream, "HEAD"])?
            .trim()
            .to_string()),
        Base::Head => Ok("HEAD".to_string()),
        /* **What exists only here**: the commits on no remote at all, and the
        working tree on top. The diff is against the parent of the oldest of
        them, or `HEAD` when there are none, so it is always an ancestor and
        nothing ever shows as a revert.

        Asked of git directly rather than through a rule about which ref a
        branch tracks. That rule was tried: measured against a ref's *tip*, a
        base branch whose remote had moved ahead listed the new upstream commits
        as reverts, and a same-name tracking rule missed a fork cloned the usual
        way. `--remotes` holds every remote's refs, so a commit that reached any
        of them has gone out. */
        Base::Pushed => {
            let only_here = git(
                cwd,
                &["rev-list", "--reverse", "HEAD", "--not", "--remotes"],
            )?;
            match only_here.lines().next() {
                None => Ok(git(cwd, &["rev-parse", "HEAD"])?.trim().to_string()),
                Some(oldest) => match git(
                    cwd,
                    &["rev-parse", "--verify", "--quiet", &format!("{oldest}^")],
                ) {
                    Ok(parent) => Ok(parent.trim().to_string()),
                    // A root commit has no parent: everything is unpushed, so the
                    // base is the same one "since it branched" uses.
                    Err(_) => resolve_base(cwd, Base::Upstream, upstream, pr_base),
                },
            }
        }
        Base::PrBase => {
            let r = pr_base.unwrap_or(upstream);
            // The PR base lives on the remote PRs are opened against, which is the
            // remote in `upstream_ref`, not a remote called `upstream`: on a repo
            // whose real remote is `origin` the hardcoded name resolved nothing and
            // the review diff failed with "could not resolve the PR base".
            // A local base has no remote; `origin` is the one place a PR base can be.
            let parsed = orchd_base::git::Base::parse(upstream);
            let remote = parsed.remote().unwrap_or("origin");
            let candidates = [format!("{remote}/{r}"), r.to_string()];
            for c in &candidates {
                if let Ok(out) = git(cwd, &["merge-base", c, "HEAD"]) {
                    return Ok(out.trim().to_string());
                }
            }
            bail!("could not resolve the PR base {r}")
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub struct DiffSummary {
    pub base: String,
    pub files: Vec<DiffFile>,
    pub added: u32,
    pub deleted: u32,
}

/// `--numstat` first so the file list renders immediately; hunks come later,
/// per file (§5).
///
/// **`-z` on both halves, and the shared parser for the numstat.** The plain form
/// applies `core.quotePath`, so a non-ASCII path arrives quoted and escaped, and it
/// collapses a rename into the single field `dir/{old.txt => new.txt}`. Neither
/// matched the `--name-status` map, which is keyed on the new path alone: the
/// lookup could not hit, so *every* renamed file came back `status: "M"` with no
/// `old_path` and a brace-form `path` that the SPA then used to request hunks and
/// open the file. `patch::parse_numstat_z` already knew the record shapes, so this
/// is the third parser of one format retired rather than a fourth written.
pub fn summary(cwd: &Path, base: &str) -> Result<DiffSummary> {
    let numstat = git(cwd, &["diff", "--numstat", "-z", base])?;
    let namestatus = git(cwd, &["diff", "--name-status", "-z", base])?;

    // `-z` makes this a flat NUL-separated stream rather than lines: a status, then
    // its path, and for a rename or a copy the old path and the new one in turn.
    let mut statuses = std::collections::HashMap::new();
    let mut fields = namestatus.split('\0').filter(|f| !f.is_empty());
    while let Some(code) = fields.next() {
        let Some(first) = fields.next() else { break };
        let renamed = code.starts_with('R') || code.starts_with('C');
        let (path, old) = if renamed {
            match fields.next() {
                Some(new) => (new.to_string(), Some(first.to_string())),
                None => break,
            }
        } else {
            (first.to_string(), None)
        };
        statuses.insert(path, (code.to_string(), old));
    }

    let mut files = Vec::new();
    let (mut total_add, mut total_del) = (0u32, 0u32);
    for row in crate::patch::parse_numstat_z(&numstat) {
        // A binary file reports "-" for both counts, which the parser surfaces as
        // zero; the two are told apart by asking the row whether it counted lines.
        let binary = row.binary;
        total_add += row.added;
        total_del += row.deleted;
        let (status, old_path) = statuses
            .get(&row.path)
            .cloned()
            // A rename the numstat saw and name-status did not is still a rename,
            // and the row carries the old path itself.
            .unwrap_or_else(|| {
                let code = if row.from.is_some() { "R" } else { "M" };
                (code.to_string(), row.from.clone())
            });
        files.push(DiffFile {
            path: row.path,
            status,
            added: row.added,
            deleted: row.deleted,
            binary,
            // Binary and generated content is collapsed rather than rendered.
            eager: !binary && (row.added + row.deleted) as usize <= EAGER_LINE_CAP,
            old_path,
            // A diff against a ref knows nothing about the index, so both are
            // answered by [`mark_worktree_state`] rather than here.
            staged: false,
            unstaged: false,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));

    Ok(DiffSummary {
        base: base.to_string(),
        files,
        added: total_add,
        deleted: total_del,
    })
}

/// Join `git status`'s two answers onto a diff's rows, by path.
///
/// **One function because a fill-it-yourself contract fails silently.** Both
/// fields default to `false`, which is indistinguishable from a real answer, and
/// only one of `summary`'s two callers filled them: the pane drew the same file
/// with `stage` and `discard changes` from the rail's list and with no git verbs
/// at all from `/api/diff`, depending on which one had produced the row.
///
/// Untracked rows are not touched. `DiffFile::untracked` sets them itself, since a
/// file git has never seen is unstaged by definition.
pub fn mark_worktree_state(files: &mut [DiffFile], set: &orchd_base::model::FileSet) {
    let by_path = |rows: &[orchd_base::model::ChangedFile]| -> std::collections::HashSet<String> {
        rows.iter().map(|f| f.path.clone()).collect()
    };
    let staged = by_path(&set.staged);
    let unstaged = by_path(&set.unstaged);
    for f in files {
        f.staged = staged.contains(&f.path);
        f.unstaged = unstaged.contains(&f.path);
    }
}

/// Add the untracked files to a summary, one row each, after the tracked ones.
///
/// **A diff never lists an untracked file**, so with the overlay open the pane,
/// which then shows this summary, dropped every `?` row the moment you clicked
/// one. They are added from `git status` instead. One row per file rather than
/// per folder: a collapsed `newdir/` looks like a file and cannot be diffed.
/// Capped, because an un-ignored build folder would be thousands of rows.
pub fn add_untracked(
    files: &mut Vec<DiffFile>,
    untracked: &[orchd_base::model::ChangedFile],
    cap: usize,
) {
    let mut have: std::collections::HashSet<String> =
        files.iter().map(|f| f.path.clone()).collect();
    let mut new: Vec<DiffFile> = untracked
        .iter()
        .filter(|f| !f.path.ends_with('/') && have.insert(f.path.clone()))
        .map(DiffFile::untracked)
        .collect();
    new.sort_by(|a, b| a.path.cmp(&b.path));
    new.truncate(cap);
    files.extend(new);
}

// ---------------------------------------------------------------------------
// Hunks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    Context,
    Del,
    Add,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub struct Row {
    pub kind: RowKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
    /// Byte ranges within `text` that actually differ, for word-level
    /// highlighting. Computed here so the browser's main thread never pays for
    /// it (§5). Non-overlapping and in ascending order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    // The skip above means the field is *absent* on an unchanged row, and the
    // generated type has to say so or the SPA reads a guarantee that is not there.
    #[cfg_attr(
        any(test, feature = "test-util"),
        ts(type = "[number, number][] | undefined")
    )]
    pub words: Vec<(usize, usize)>,
    /// This line is its side's last and has no newline after it: git's
    /// `\ No newline at end of file`. The revert arrow needs it, or putting a
    /// block back at the end of a file adds or drops that newline.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "true | undefined"))]
    pub no_eol: bool,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub struct Hunk {
    pub old_start: u32,
    pub new_start: u32,
    pub header: String,
    /// Unchanged lines skipped before this hunk, so the client can render a
    /// fold bar and expand on click.
    pub gap_before: u32,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub struct FileDiff {
    pub path: String,
    pub hunks: Vec<Hunk>,
    pub binary: bool,
    pub truncated: bool,
    /// A lockfile, or a file the repo marks `linguist-generated`, so the pane
    /// folds it to one line ([`is_generated`]).
    pub generated: bool,
}

/// Who last changed one line, for the viewer's blame gutter.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub struct BlameLine {
    pub line: u32,
    /// Empty for a line nobody has committed yet.
    pub commit: String,
    pub author: String,
    /// Seconds since the epoch, the author's.
    #[cfg_attr(any(test, feature = "test-util"), ts(type = "number"))]
    pub time: i64,
    pub summary: String,
}

/// `git blame` over lines `from..=to` of the file as it is on disk.
///
/// Only the lines the viewer has drawn, because blame is the slowest thing git
/// does per line and a file can be long. A file git does not track has nobody
/// to blame, and comes back empty rather than as an error.
pub fn blame(cwd: &Path, path: &str, from: u32, to: u32) -> Result<Vec<BlameLine>> {
    let range = format!("{},{}", from.max(1), to.max(from.max(1)));
    let Ok(out) = git(cwd, &["blame", "--porcelain", "-L", &range, "--", path]) else {
        return Ok(Vec::new());
    };
    Ok(parse_blame(&out))
}

/// Read `--porcelain`: a header per line, the commit's details only the first
/// time a commit appears, and the line itself after a tab.
fn parse_blame(raw: &str) -> Vec<BlameLine> {
    #[derive(Default, Clone)]
    struct Info {
        author: String,
        time: i64,
        summary: String,
    }
    let mut seen: std::collections::HashMap<String, Info> = std::collections::HashMap::new();
    let mut out = Vec::new();
    let mut cur: Option<(String, u32)> = None;
    for line in raw.lines() {
        if line.starts_with('\t') {
            if let Some((sha, n)) = cur.take() {
                let info = seen.get(&sha).cloned().unwrap_or_default();
                let uncommitted = sha.bytes().all(|b| b == b'0');
                out.push(BlameLine {
                    line: n,
                    commit: if uncommitted {
                        String::new()
                    } else {
                        sha.chars().take(8).collect()
                    },
                    author: info.author,
                    time: info.time,
                    summary: info.summary,
                });
            }
            continue;
        }
        let mut words = line.split(' ');
        let first = words.next().unwrap_or_default();
        if first.len() == 40 && first.bytes().all(|b| b.is_ascii_hexdigit()) {
            let n = words.nth(1).and_then(|w| w.parse().ok()).unwrap_or(0);
            seen.entry(first.to_string()).or_default();
            cur = Some((first.to_string(), n));
            continue;
        }
        let Some((sha, _)) = &cur else { continue };
        let Some(info) = seen.get_mut(sha) else {
            continue;
        };
        if let Some(v) = line.strip_prefix("author ") {
            info.author = v.to_string();
        } else if let Some(v) = line.strip_prefix("author-time ") {
            info.time = v.parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("summary ") {
            info.summary = v.to_string();
        }
    }
    out
}

/// One commit the changes pane is counting, for the list its header shows.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub struct Commit {
    pub sha: String,
    pub subject: String,
}

/// How many commits the header lists. A tooltip, not a log, and `ahead` in the
/// snapshot has the real count. [`commits`] returns one more than this when there
/// are more, so the page can tell a list of exactly 50 from a cut one.
pub const COMMITS_CAP: usize = 50;

/// The commits between `base` and `HEAD`, newest first. `base` is what
/// [`resolve_base`] answered, so the list is the one the diff beside it counts:
/// since the branch point, or only the unpushed ones. Merges are left out because
/// a rebase-only branch has none, and on one that does, a merge subject says
/// nothing the pane needs.
pub fn commits(cwd: &Path, base: &str) -> Result<Vec<Commit>> {
    let cap = format!("-n{}", COMMITS_CAP + 1);
    let out = git(
        cwd,
        &[
            "log",
            "--no-merges",
            &cap,
            "--format=%h%x00%s",
            &format!("{base}..HEAD"),
            "--",
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_once('\0'))
        .map(|(sha, subject)| Commit {
            sha: sha.to_string(),
            subject: subject.to_string(),
        })
        .collect())
}

/// A file as it exists at `base`, for the read-only left pane in edit mode.
pub fn show_at(cwd: &Path, base: &str, path: &str) -> Result<String> {
    // `--` so a path that looks like a rev is still treated as a path.
    git(cwd, &["show", &format!("{base}:{path}")]).or_else(|_| Ok(String::new()))
}

/// Hunks for one file. `context` widens `-U`, which is how expand-on-click is
/// served without a second diff format. `ignore_ws` is `-w`: a block an agent
/// re-indented then shows only the lines that changed.
///
/// `old` is a rename's old path, and git has to be given it: a pathspec of the new
/// path alone hides the other half of the pair, so git cannot detect the rename and
/// the whole file came back as added, with nothing on the left.
pub fn file_diff(
    cwd: &Path,
    base: &str,
    path: &str,
    old: Option<&str>,
    context: u32,
    ignore_ws: bool,
) -> Result<FileDiff> {
    let mut diff = file_hunks(cwd, base, path, old, context, ignore_ws)?;
    diff.generated = is_generated(cwd, path);
    Ok(diff)
}

/// Hunks between two files on disk, `left` as the old side and `right` as the
/// new: the compare view, for a pair git does not relate (`.env` and its
/// template). `label` names the right file, the one the pane writes into. Both
/// paths are already resolved and bounded by the caller.
pub fn compare_files(
    cwd: &Path,
    left: &Path,
    right: &Path,
    label: &str,
    context: u32,
    ignore_ws: bool,
) -> Result<FileDiff> {
    let out = orchd_base::git::diff_no_index(
        cwd,
        &left.to_string_lossy(),
        &right.to_string_lossy(),
        context,
        ignore_ws,
    )?;
    Ok(parse_unified(label, &out))
}

/// Lockfiles by name, because every package manager writes one and no repo
/// reads it in a review. A repo can still say otherwise with
/// `linguist-generated=false`.
const LOCKFILES: &[&str] = &[
    "Cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "composer.lock",
    "Gemfile.lock",
    "poetry.lock",
    "uv.lock",
    "Pipfile.lock",
    "go.sum",
    "mix.lock",
    "pubspec.lock",
    "flake.lock",
];

/// Whether `path` is generated: git's `linguist-generated` attribute when the
/// repo sets it either way, else whether it is a lockfile by name. The
/// attribute is GitHub's own, so a repo that already folds a file in its PRs
/// folds it here with nothing new to configure. The conflict marks skip these
/// too ([`crate::overlap`]).
pub fn is_generated(cwd: &Path, path: &str) -> bool {
    let said = git(cwd, &["check-attr", "linguist-generated", "--", path]).unwrap_or_default();
    // `<path>: linguist-generated: <value>`, and the path itself may hold a colon.
    match said.trim_end().rsplit(": ").next().unwrap_or("") {
        "set" | "true" => true,
        "unset" | "false" => false,
        _ => {
            let name = path.rsplit('/').next().unwrap_or(path);
            LOCKFILES.contains(&name)
        }
    }
}

fn file_hunks(
    cwd: &Path,
    base: &str,
    path: &str,
    old: Option<&str>,
    context: u32,
    ignore_ws: bool,
) -> Result<FileDiff> {
    let ctx = format!("-U{context}");
    let mut args = vec!["diff", "-M", &ctx];
    if ignore_ws {
        args.push("-w");
    }
    args.extend([base, "--"]);
    args.extend(old);
    args.push(path);
    let out = git(cwd, &args)?;
    let diff = parse_unified(path, &out);
    /* **An empty diff has two meanings, and only one of them is "nothing here".**
    A file git has never seen produces no output at all, so the pane showed every
    newly created file as "No textual changes against this base" — on precisely the
    rows where the whole file is the change. The list already carries them
    (`DiffFile::untracked`); this is what makes one readable when you open it.
    The question is only asked when the ordinary diff came back empty, which is the
    rare case, and it is asked rather than assumed: taking an empty diff *as*
    untracked would show a tracked, unmodified file as entirely added. */
    if diff.hunks.is_empty() && !diff.binary && orchd_base::git::is_untracked(cwd, path) {
        let out = orchd_base::git::diff_untracked(cwd, path, context)?;
        return Ok(parse_unified(path, &out));
    }
    Ok(diff)
}

fn parse_unified(path: &str, raw: &str) -> FileDiff {
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut binary = false;
    let mut old_line = 0u32;
    let mut new_line = 0u32;
    let mut last_old_end = 1u32;

    for line in raw.lines() {
        if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            binary = true;
            continue;
        }
        if line.starts_with("@@") {
            let (os, ns) = parse_hunk_header(line);
            old_line = os;
            new_line = ns;
            let gap = os.saturating_sub(last_old_end);
            hunks.push(Hunk {
                old_start: os,
                new_start: ns,
                header: line.to_string(),
                gap_before: gap,
                rows: Vec::new(),
            });
            continue;
        }
        let Some(h) = hunks.last_mut() else { continue };

        // Diff metadata lines. `---`/`+++` only appear before the first hunk,
        // so anything reaching here with those prefixes is real content.
        if line.starts_with("diff --git")
            || line.starts_with("index ")
            || line.starts_with("similarity ")
            || line.starts_with("rename ")
            || line.starts_with("new file")
            || line.starts_with("deleted file")
        {
            continue;
        }
        if line == "\\ No newline at end of file" {
            // It names the row before it, on whichever side that row is.
            if let Some(row) = h.rows.last_mut() {
                row.no_eol = true;
            }
            continue;
        }

        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (RowKind::Add, &line[1..]),
            Some(b'-') => (RowKind::Del, &line[1..]),
            Some(b' ') => (RowKind::Context, &line[1..]),
            // An empty line in the body is an unchanged empty line.
            None => (RowKind::Context, ""),
            _ => continue,
        };

        let (old, new) = match kind {
            RowKind::Context => (Some(old_line), Some(new_line)),
            RowKind::Del => (Some(old_line), None),
            RowKind::Add => (None, Some(new_line)),
        };
        h.rows.push(Row {
            kind,
            old,
            new,
            text: text.to_string(),
            words: Vec::new(),
            no_eol: false,
        });
        // A side's counter moves only when the row exists on that side.
        if old.is_some() {
            old_line += 1;
        }
        if new.is_some() {
            new_line += 1;
        }
        last_old_end = old_line;
    }

    for h in &mut hunks {
        mark_words(&mut h.rows);
    }

    FileDiff {
        path: path.to_string(),
        hunks,
        binary,
        truncated: false,
        generated: false,
    }
}

fn parse_hunk_header(line: &str) -> (u32, u32) {
    // @@ -old,count +new,count @@ optional section heading
    //
    // **Only the text between the two `@@`.** What follows the second one is git's
    // funcname heading, which is a line of the file and therefore arbitrary code —
    // and scanning the whole line read tokens out of it: git's default heading for
    // Rust is the enclosing `fn` signature, so `-> Result<()>` parsed as an old
    // range of `>` (nothing, so 0, floored to 1) and `count += 1;` as a new range
    // of `= 1;`. Every gutter number and gap fold in the hunk was then wrong, on
    // essentially every hunk inside a function with a return type. The old test
    // only used a `class Foo {` heading, which carries no `-` or `+`.
    let ranges = line
        .strip_prefix("@@")
        .and_then(|rest| rest.split_once("@@"))
        .map_or(line, |(ranges, _heading)| ranges);
    let mut old = 0;
    let mut new = 0;
    for tok in ranges.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('-') {
            old = rest.split(',').next().unwrap_or("0").parse().unwrap_or(0);
        } else if let Some(rest) = tok.strip_prefix('+') {
            new = rest.split(',').next().unwrap_or("0").parse().unwrap_or(0);
        }
    }
    (old.max(1), new.max(1))
}

/// Pair each run of deletions with the following run of additions and mark the
/// words that actually differ.
///
/// This is the single biggest readability win over GitHub's line granularity
/// (§5), and pairing by position within the run is what makes a one-word edit
/// on line three of a block highlight only that word.
fn mark_words(rows: &mut [Row]) {
    let mut i = 0;
    while i < rows.len() {
        if rows[i].kind != RowKind::Del {
            i += 1;
            continue;
        }
        let del_start = i;
        while i < rows.len() && rows[i].kind == RowKind::Del {
            i += 1;
        }
        let add_start = i;
        while i < rows.len() && rows[i].kind == RowKind::Add {
            i += 1;
        }
        let dels = del_start..add_start;
        let adds = add_start..i;

        // Only pair when the two runs line up; a 3-for-1 replacement has no
        // meaningful per-line pairing and highlighting it all adds noise.
        if dels.len() != adds.len() {
            continue;
        }
        for k in 0..dels.len() {
            let (a, b) = (del_start + k, add_start + k);
            let (dw, aw) = word_ranges(&rows[a].text, &rows[b].text);
            rows[a].words = dw;
            rows[b].words = aw;
        }
    }
}

/// The `(start, end)` token spans a row highlights, one side of a pair.
type WordRanges = Vec<(usize, usize)>;

/// Token-level diff of two lines, returned as byte ranges into each.
///
/// A single span covering everything between the common prefix and suffix is
/// cheap but wrong for a line with two separate edits: it paints the untouched
/// middle as changed. This runs a real LCS over the tokens so each edit gets
/// its own range.
fn word_ranges(a: &str, b: &str) -> (WordRanges, WordRanges) {
    let ta = tokenize(a);
    let tb = tokenize(b);

    // Common prefix and suffix first. Most edits are a small change inside an
    // otherwise identical line, and trimming keeps the LCS table small.
    let mut pre = 0;
    while pre < ta.len() && pre < tb.len() && ta[pre].1 == tb[pre].1 {
        pre += 1;
    }
    let mut suf = 0;
    while suf < ta.len() - pre
        && suf < tb.len() - pre
        && ta[ta.len() - 1 - suf].1 == tb[tb.len() - 1 - suf].1
    {
        suf += 1;
    }

    let a_mid = &ta[pre..ta.len() - suf];
    let b_mid = &tb[pre..tb.len() - suf];
    if a_mid.is_empty() && b_mid.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let whole = |toks: &[(usize, &str)]| -> Vec<(usize, usize)> {
        match (toks.first(), toks.last()) {
            (Some(f), Some(l)) => vec![(f.0, l.0 + l.1.len())],
            _ => Vec::new(),
        }
    };

    // A minified bundle on one line would make the table enormous; one span is
    // a fine answer there.
    const MAX: usize = 400;
    if a_mid.len() > MAX || b_mid.len() > MAX {
        return (whole(a_mid), whole(b_mid));
    }
    // One side empty means a pure insertion or deletion.
    if a_mid.is_empty() || b_mid.is_empty() {
        return (whole(a_mid), whole(b_mid));
    }

    let (n, m) = (a_mid.len(), b_mid.len());
    let mut dp = vec![0u16; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[at(i, j)] = if a_mid[i].1 == b_mid[j].1 {
                dp[at(i + 1, j + 1)] + 1
            } else {
                dp[at(i + 1, j)].max(dp[at(i, j + 1)])
            };
        }
    }

    let mut a_out: Vec<(usize, usize)> = Vec::new();
    let mut b_out: Vec<(usize, usize)> = Vec::new();
    let push = |out: &mut Vec<(usize, usize)>, tok: (usize, &str)| {
        let (s, e) = (tok.0, tok.0 + tok.1.len());
        // Adjacent differing tokens read as one edit, not several.
        match out.last_mut() {
            Some(last) if last.1 == s => last.1 = e,
            _ => out.push((s, e)),
        }
    };

    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a_mid[i].1 == b_mid[j].1 {
            i += 1;
            j += 1;
        } else if dp[at(i + 1, j)] >= dp[at(i, j + 1)] {
            push(&mut a_out, a_mid[i]);
            i += 1;
        } else {
            push(&mut b_out, b_mid[j]);
            j += 1;
        }
    }
    while i < n {
        push(&mut a_out, a_mid[i]);
        i += 1;
    }
    while j < m {
        push(&mut b_out, b_mid[j]);
        j += 1;
    }

    (a_out, b_out)
}

/// Split into words, punctuation and whitespace runs, keeping byte offsets.
fn tokenize(s: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let c = bytes[i];
        let class = |b: u8| {
            if b.is_ascii_alphanumeric() || b == b'_' {
                0
            } else if b.is_ascii_whitespace() {
                1
            } else {
                2
            }
        };
        let k = class(c);
        // Punctuation is one token each, so `->` and `.` do not glue together.
        if k == 2 {
            i += 1;
        } else {
            while i < bytes.len() && class(bytes[i]) == k {
                i += 1;
            }
        }
        // Multi-byte UTF-8 is not split: advance to the next char boundary.
        while i < bytes.len() && !s.is_char_boundary(i) {
            i += 1;
        }
        out.push((start, &s[start..i]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The PR base is looked up on the configured remote. A repo whose only
    /// remote is `origin` has no `upstream/<branch>` to find, and the diff view
    /// used to fail on exactly that.
    #[test]
    fn the_pr_base_is_resolved_on_the_configured_remote() {
        let dir = std::env::temp_dir().join(format!("orchd-prbase-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run(&["init", "-q", "-b", "main"]);
        run(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ]);
        let head = run(&["rev-parse", "HEAD"]);
        // The PR's base branch exists only as a remote-tracking ref on `origin`.
        run(&["update-ref", "refs/remotes/origin/dev", "HEAD"]);

        let sha = resolve_base(&dir, Base::PrBase, "origin/main", Some("dev")).unwrap();
        assert_eq!(sha, head);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The pushed view diffs against the newest commit some remote has: the
    /// parent of the oldest commit on no remote, or `HEAD` when every commit has
    /// gone out. Never a remote tip ahead of you, which would read as reverts.
    #[test]
    fn the_pushed_base_is_where_the_commits_only_here_start() {
        let dir = crate::testutil::scratch_repo("diff-pushed");
        let g = |args: &[&str]| crate::testutil::git(&dir, args);
        let commit = |file: &str| {
            std::fs::write(dir.join(file), "x\n").unwrap();
            g(&["add", "-A"]);
            g(&["commit", "-q", "-m", file]);
        };
        g(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let root = g(&["rev-parse", "HEAD"]);
        g(&["checkout", "-q", "-b", "feature"]);
        commit("first.txt");
        let base = |_: ()| resolve_base(&dir, Base::Pushed, "origin/main", None).unwrap();
        assert_eq!(
            base(()),
            root,
            "nothing pushed: everything since the remote's copy"
        );

        g(&["update-ref", "refs/remotes/origin/feature", "HEAD"]);
        let pushed = g(&["rev-parse", "HEAD"]);
        commit("second.txt");
        assert_eq!(base(()), pushed, "from the last commit a remote has");
        let paths: Vec<_> = summary(&dir, &base(()))
            .unwrap()
            .files
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(paths, ["second.txt"], "what went out is not listed again");

        // A remote that moved ahead of you, as `upstream/develop` does between
        // rebases: its new commits are not yours and must not read as reverts.
        g(&["checkout", "-q", "-b", "ahead"]);
        commit("upstream-only.txt");
        g(&["update-ref", "refs/remotes/upstream/feature", "HEAD"]);
        g(&["checkout", "-q", "feature"]);
        g(&["update-ref", "refs/remotes/origin/feature", "HEAD"]);
        let at = g(&["rev-parse", "HEAD"]);
        assert_eq!(base(()), at, "all pushed: only the working tree is left");
        assert!(
            summary(&dir, &base(())).unwrap().files.is_empty(),
            "no reverts of the ref ahead"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The header's list is the commits the diff beside it counts: since the
    /// branch point, or only the ones no remote has, and nothing for `HEAD`.
    #[test]
    fn the_commit_list_follows_the_base() {
        let dir = crate::testutil::scratch_repo("diff-commits");
        let g = |args: &[&str]| crate::testutil::git(&dir, args);
        let commit = |file: &str| {
            std::fs::write(dir.join(file), "x\n").unwrap();
            g(&["add", "-A"]);
            g(&["commit", "-q", "-m", &format!("add {file}")]);
        };
        g(&["update-ref", "refs/remotes/upstream/main", "HEAD"]);
        g(&["checkout", "-q", "-b", "feature"]);
        commit("one.txt");
        g(&["update-ref", "refs/remotes/origin/feature", "HEAD"]);
        commit("two.txt");

        let subjects = |base: Base| -> Vec<String> {
            let at = resolve_base(&dir, base, "upstream/main", None).unwrap();
            commits(&dir, &at)
                .unwrap()
                .into_iter()
                .map(|c| c.subject)
                .collect()
        };
        assert_eq!(subjects(Base::Upstream), ["add two.txt", "add one.txt"]);
        assert_eq!(subjects(Base::Pushed), ["add two.txt"]);
        assert!(subjects(Base::Head).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two files git does not relate, an ignored one among them: the compare view's
    /// case. The left file is the old side, the right file is named, and a pair
    /// with nothing between them is no hunks rather than an error (exit 0).
    #[test]
    fn two_files_compare_whether_git_tracks_them_or_not() {
        let dir = crate::testutil::scratch_repo("diff-compare");
        std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
        std::fs::write(dir.join(".env.template"), "A=\nB=default\nC=\n").unwrap();
        std::fs::write(dir.join(".env"), "A=1\nB=default\n").unwrap();
        let diff = compare_files(
            &dir,
            &dir.join(".env.template"),
            &dir.join(".env"),
            ".env",
            3,
            false,
        )
        .unwrap();
        assert_eq!(diff.path, ".env");
        let rows: Vec<_> = diff.hunks.iter().flat_map(|h| &h.rows).collect();
        let said = |kind: RowKind| -> Vec<&str> {
            rows.iter()
                .filter(|r| r.kind == kind)
                .map(|r| r.text.as_str())
                .collect()
        };
        assert_eq!(
            said(RowKind::Del),
            ["A=", "C="],
            "the template's lines are the left"
        );
        assert_eq!(said(RowKind::Add), ["A=1"], "the env's are the right");

        let same =
            compare_files(&dir, &dir.join(".env"), &dir.join(".env"), ".env", 3, false).unwrap();
        assert!(
            same.hunks.is_empty(),
            "one file against itself has nothing between"
        );
    }

    /// A rename and a non-ASCII path, which the plain `--numstat` got wrong in the
    /// same way: it prints `dir/{old => new}` for the first and a quoted, escaped
    /// string for the second, while the `--name-status` map is keyed on the real new
    /// path. The lookup could never hit, so every rename came back `M` with no
    /// `old_path` and a brace-form `path` the SPA then asked for hunks on.
    #[test]
    fn a_rename_and_a_non_ascii_path_survive_the_summary() {
        let dir = crate::testutil::scratch_repo("diff-rename");
        let g = |args: &[&str]| crate::testutil::git(&dir, args);

        std::fs::write(dir.join("old.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("café.md"), "bonjour\n").unwrap();
        g(&["add", "-A"]);
        g(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "base",
        ]);
        let base = orchd_base::git::head_sha(&dir).unwrap();

        g(&["mv", "old.txt", "new.txt"]);
        std::fs::write(dir.join("café.md"), "bonjour\nencore\n").unwrap();
        g(&["add", "-A"]);
        g(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "rename",
        ]);

        let s = summary(&dir, &base).unwrap();
        let renamed = s
            .files
            .iter()
            .find(|f| f.path == "new.txt")
            .expect("the rename is named by its new path, not by a brace form");
        assert!(
            renamed.status.starts_with('R'),
            "status was {}",
            renamed.status
        );
        assert_eq!(renamed.old_path.as_deref(), Some("old.txt"));

        // The hunks pair the two halves, so only the real edit is a change. Asked
        // for by the new path alone, git saw an added file and every line was green.
        let d = file_diff(&dir, &base, "new.txt", Some("old.txt"), 3, false).unwrap();
        assert!(
            d.hunks.is_empty(),
            "a pure rename has no lines to show: {:?}",
            d.hunks
        );

        let accented = s
            .files
            .iter()
            .find(|f| f.path == "café.md")
            .expect("a non-ASCII path arrives raw, not quoted and escaped");
        assert_eq!(accented.status, "M");
        assert_eq!(accented.added, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn highlights_only_the_changed_word() {
        let (d, a) = word_ranges("let total = price * qty;", "let total = price * count;");
        assert_eq!(d.len(), 1);
        assert_eq!(a.len(), 1);
        let (ds, de) = d[0];
        assert_eq!(&"let total = price * qty;"[ds..de], "qty");
        let (as_, ae) = a[0];
        assert_eq!(&"let total = price * count;"[as_..ae], "count");
    }

    #[test]
    fn two_separate_edits_get_two_ranges() {
        let a = "foo(alpha, 1, beta)";
        let b = "foo(gamma, 1, delta)";
        let (d, _) = word_ranges(a, b);
        assert_eq!(d.len(), 2, "expected two ranges, got {d:?}");
        assert_eq!(&a[d[0].0..d[0].1], "alpha");
        assert_eq!(&a[d[1].0..d[1].1], "beta");
    }

    #[test]
    fn a_pure_insertion_marks_only_the_new_side() {
        let (d, a) = word_ranges("call(x)", "call(x, y)");
        assert!(d.is_empty(), "nothing was deleted, got {d:?}");
        assert_eq!(a.len(), 1);
    }

    #[test]
    fn ranges_are_ordered_and_do_not_overlap() {
        let a = "a1 b2 c3 d4 e5";
        let b = "aX b2 cY d4 eZ";
        let (d, _) = word_ranges(a, b);
        for w in d.windows(2) {
            assert!(w[0].1 <= w[1].0, "overlapping ranges {d:?}");
        }
        assert!(d.iter().all(|(s, e)| s < e && *e <= a.len()));
    }

    #[test]
    fn identical_lines_highlight_nothing() {
        let (d, a) = word_ranges("same", "same");
        assert!(d.is_empty() && a.is_empty());
    }

    #[test]
    fn tokenizer_keeps_multibyte_intact() {
        let toks = tokenize("héllo wörld");
        let joined: String = toks.iter().map(|(_, t)| *t).collect();
        assert_eq!(joined, "héllo wörld");
    }

    /// The marker names the line before it, so a revert at the end of a file
    /// knows which side lacked the newline.
    #[test]
    fn a_missing_newline_at_the_end_is_kept_on_its_row() {
        let raw = "\
@@ -1,2 +1,2 @@
 one
-two
\\ No newline at end of file
+two
";
        let d = parse_unified("x", raw);
        let rows = &d.hunks[0].rows;
        assert_eq!(rows.len(), 3, "the marker is not a row");
        assert!(!rows[0].no_eol);
        assert!(rows[1].no_eol, "the old side ended without one");
        assert!(!rows[2].no_eol, "the new side has it");
    }

    #[test]
    fn parses_line_numbers_from_a_unified_diff() {
        let raw = "\
diff --git a/x b/x
index 111..222 100644
--- a/x
+++ b/x
@@ -10,4 +10,4 @@ class Foo
 context one
-old line
+new line
 context two
";
        let d = parse_unified("x", raw);
        assert_eq!(d.hunks.len(), 1);
        let rows = &d.hunks[0].rows;
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].old, Some(10));
        assert_eq!(rows[0].new, Some(10));
        assert_eq!(rows[1].kind, RowKind::Del);
        assert_eq!(rows[1].old, Some(11));
        assert_eq!(rows[1].new, None);
        assert_eq!(rows[2].kind, RowKind::Add);
        assert_eq!(rows[2].new, Some(11));
        // The paired del/add gets word ranges.
        assert!(!rows[1].words.is_empty());
        assert!(!rows[2].words.is_empty());
        // Context after a replacement keeps both sides in step.
        assert_eq!(rows[3].old, Some(12));
        assert_eq!(rows[3].new, Some(12));
    }

    /// The funcname heading is a line of the file, so it can hold anything — and
    /// git's default heading for Rust is the enclosing `fn` signature. Scanning the
    /// whole header read `->` as an old range and `+=` as a new one, which put the
    /// wrong number on every row of the hunk. The `class Foo` case above never
    /// caught it because that heading carries neither token.
    #[test]
    fn a_funcname_heading_is_not_parsed_as_a_range() {
        assert_eq!(
            parse_hunk_header("@@ -10,6 +10,7 @@ pub fn foo() -> Result<()> {"),
            (10, 10),
            "`->` in a Rust signature is not an old range"
        );
        assert_eq!(
            parse_hunk_header("@@ -40,6 +40,7 @@ count += 1;"),
            (40, 40),
            "`+=` in the heading is not a new range"
        );
        // A single-line hunk has no count, and a heading may be absent entirely.
        assert_eq!(parse_hunk_header("@@ -3 +7 @@"), (3, 7));
        assert_eq!(parse_hunk_header("@@ -10,4 +10,4 @@ class Foo"), (10, 10));
    }

    #[test]
    fn records_the_gap_between_hunks_for_the_fold_bar() {
        let raw = "\
@@ -1,2 +1,2 @@
 a
-b
+B
@@ -40,2 +40,2 @@
 c
-d
+D
";
        let d = parse_unified("x", raw);
        assert_eq!(d.hunks.len(), 2);
        assert_eq!(d.hunks[0].gap_before, 0);
        // Lines 3..39 are unchanged and not shown.
        assert!(d.hunks[1].gap_before > 30);
    }

    #[test]
    fn unbalanced_runs_are_not_word_paired() {
        // Three lines replaced by one: per-line pairing would be noise.
        let raw = "\
@@ -1,4 +1,2 @@
-one
-two
-three
+single
 tail
";
        let d = parse_unified("x", raw);
        assert!(d.hunks[0].rows.iter().all(|r| r.words.is_empty()));
    }

    /// Blame names the commit per line, carries a commit's details to every
    /// line it owns (porcelain gives them once), and says nobody for a line
    /// that is not committed yet.
    #[test]
    fn blame_reads_each_line_and_the_uncommitted_ones() {
        let dir = crate::testutil::scratch_repo("diff-blame");
        let g = |args: &[&str]| crate::testutil::git(&dir, args);
        std::fs::write(dir.join("f.txt"), "one\ntwo\nthree\n").unwrap();
        g(&["add", "-A"]);
        g(&["commit", "-q", "-m", "the first three"]);
        let sha = g(&["rev-parse", "HEAD"]);
        std::fs::write(dir.join("f.txt"), "one\ntwo\nthree\nfour\n").unwrap();

        let lines = blame(&dir, "f.txt", 2, 4).unwrap();
        assert_eq!(
            lines.iter().map(|l| l.line).collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
        assert_eq!(lines[0].commit, sha[..8]);
        assert_eq!(
            lines[1].summary, "the first three",
            "the details reach every line"
        );
        assert_eq!(lines[1].author, "t");
        assert!(lines[2].commit.is_empty(), "line four is not committed");
        assert!(
            blame(&dir, "nope.txt", 1, 3).unwrap().is_empty(),
            "an unknown file blames nobody"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Untracked files join the summary once each, sorted, never as a folder
    /// row, and never past the cap.
    #[test]
    fn untracked_files_join_the_summary_one_row_each() {
        let row = |p: &str| orchd_base::model::ChangedFile {
            path: p.to_string(),
            status: orchd_base::model::FileStatus::Untracked,
            code: "??".to_string(),
        };
        let mut files = vec![DiffFile::untracked(&row("tracked.rs"))];
        add_untracked(
            &mut files,
            &[
                row("newdir/zz.txt"),
                row("empty.txt"),
                row("newdir/"),
                row("tracked.rs"),
            ],
            10,
        );
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["tracked.rs", "empty.txt", "newdir/zz.txt"]);
        assert!(files[1..].iter().all(|f| f.status == "?"));
        let mut capped = Vec::new();
        add_untracked(&mut capped, &[row("a"), row("b"), row("c")], 2);
        assert_eq!(capped.len(), 2);
    }

    #[test]
    fn a_binary_file_is_flagged_not_parsed() {
        let d = parse_unified("img.png", "Binary files a/img.png and b/img.png differ\n");
        assert!(d.binary);
        assert!(d.hunks.is_empty());
    }

    /// Deterministic noise, so a failure is a bug report rather than a rerun.
    ///
    /// No `rand` dependency for eight lines of xorshift, and a fixed seed because
    /// a generator that picks its own gives you a test that fails on somebody
    /// else's machine and passes on yours.
    struct Noise(u64);

    impl Noise {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn upto(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        /// A line built from the pieces that break byte-wise string handling.
        fn line(&mut self, pieces: usize) -> String {
            // One, two, three and four byte encodings, a combining mark that makes
            // one glyph out of two code points, a zero-width joiner, and the plain
            // ASCII the tokenizer classifies three ways.
            const PARTS: [&str; 16] = [
                "name", "_x", "42", " ", "  ", "\t", ".", "->", "(", ")", "\"q\"", "é", "世", "🎉",
                "e\u{301}", "\u{200d}",
            ];
            let mut out = String::new();
            for _ in 0..pieces {
                out.push_str(PARTS[self.upto(PARTS.len())]);
            }
            out
        }
    }

    /// What every byte range this module hands out has to be true of.
    ///
    /// **The char-boundary half is the new one, and it is the one with a
    /// consumer.** `diff.js` turns each range into a character offset with
    /// `TextDecoder` over a byte slice, so a range landing mid-character does not
    /// throw — it decodes a replacement character and silently highlights the
    /// wrong span, which is the failure nobody reports. The ordering half
    /// `ranges_are_ordered_and_do_not_overlap` already asserts; what it asserts it
    /// over is one hand-picked ASCII pair, and what this is for is everything
    /// else.
    fn ranges_are_sane(text: &str, ranges: &[(usize, usize)], what: &str) {
        let mut prev_end = 0;
        for &(s, e) in ranges {
            assert!(
                s < e,
                "{what}: empty or inverted range ({s}, {e}) in {text:?}"
            );
            assert!(
                e <= text.len(),
                "{what}: range ({s}, {e}) past the end of {text:?}"
            );
            assert!(
                text.is_char_boundary(s) && text.is_char_boundary(e),
                "{what}: range ({s}, {e}) splits a character in {text:?}"
            );
            assert!(
                s >= prev_end,
                "{what}: ranges overlap or run backwards at ({s}, {e}) in {text:?}"
            );
            prev_end = e;
        }
    }

    /// The word-level diff is indexed and sliced throughout, and this is what says
    /// the indices are in range.
    ///
    /// **`clippy::indexing_slicing` is not on for this crate, and this test is the
    /// reason it does not need to be.** Twenty-nine of the workspace's sites are in
    /// this one file, and every one is an LCS table walk or a tokenizer offset —
    /// the shape where `[i]` *is* the algorithm and `.get(i)` would turn a bug into
    /// a wrong answer instead of a panic. So the sites stay, and a thousand
    /// adversarial pairs say what the lint would only have gestured at: they are in
    /// range, and the ranges they produce keep the promise `Row::words` makes.
    #[test]
    fn the_word_diff_survives_adversarial_lines() {
        let mut noise = Noise(0x5eed_1234_9abc_def0);
        for _ in 0..1000 {
            let a = noise.line(noise.0 as usize % 12);
            let b = noise.line(noise.0 as usize % 12);

            let toks = tokenize(&a);
            let joined: String = toks.iter().map(|(_, t)| *t).collect();
            assert_eq!(joined, a, "the tokenizer lost or reordered bytes");
            for &(at, tok) in &toks {
                assert!(
                    a.is_char_boundary(at),
                    "token offset {at} splits a character"
                );
                assert_eq!(
                    &a[at..at + tok.len()],
                    tok,
                    "token offset does not point at its own text"
                );
            }

            let (da, db) = word_ranges(&a, &b);
            ranges_are_sane(&a, &da, "the deleted side");
            ranges_are_sane(&b, &db, "the added side");
        }
    }

    /// The same, over the two boundaries the generator above will not reach on its
    /// own: an empty side, and a line long enough to take the `MAX` escape.
    #[test]
    fn the_word_diff_survives_its_own_edges() {
        let mut noise = Noise(0x0dd_c0ffee);
        // 400 tokens is the cap, so this crosses it from both sides.
        let long_a = noise.line(1200);
        let long_b = noise.line(1200);
        for (a, b) in [
            ("", ""),
            ("", "added"),
            ("removed", ""),
            ("same", "same"),
            ("é", "e\u{301}"),
            ("🎉", ""),
            (long_a.as_str(), long_b.as_str()),
            (long_a.as_str(), ""),
        ] {
            let (da, db) = word_ranges(a, b);
            ranges_are_sane(a, &da, "the deleted side");
            ranges_are_sane(b, &db, "the added side");
        }
    }

    /// `mark_words` walks two runs with hand-managed indices, and an unbalanced
    /// pair is the case that made it `continue` without advancing. Driven over
    /// generated runs rather than the three fixtures above it.
    #[test]
    fn pairing_runs_of_any_shape_terminates_and_stays_in_range() {
        let mut noise = Noise(0xfeed_face_cafe_babe);
        for _ in 0..300 {
            let mut rows = Vec::new();
            for _ in 0..noise.upto(12) {
                let kind = match noise.upto(3) {
                    0 => RowKind::Context,
                    1 => RowKind::Del,
                    _ => RowKind::Add,
                };
                rows.push(Row {
                    kind,
                    old: None,
                    new: None,
                    text: noise.line(noise.0 as usize % 8),
                    words: Vec::new(),
                    no_eol: false,
                });
            }
            mark_words(&mut rows);
            for row in &rows {
                ranges_are_sane(&row.text, &row.words, "a paired row");
            }
        }
    }

    #[test]
    fn a_lockfile_or_a_marked_file_is_generated_and_whitespace_can_be_ignored() {
        let dir = orchd_base::testutil::scratch_repo("diff-generated");
        std::fs::create_dir_all(dir.join("web")).unwrap();
        std::fs::write(
            dir.join(".gitattributes"),
            "web/*.d.ts linguist-generated\nyarn.lock -linguist-generated\n",
        )
        .unwrap();
        for f in ["Cargo.lock", "yarn.lock", "web/types.d.ts", "src.rs"] {
            std::fs::write(dir.join(f), "a\n").unwrap();
        }
        assert!(is_generated(&dir, "Cargo.lock"), "a lockfile by name");
        assert!(
            is_generated(&dir, "web/types.d.ts"),
            "a file the repo marks"
        );
        assert!(
            !is_generated(&dir, "yarn.lock"),
            "a lockfile the repo unmarks"
        );
        assert!(!is_generated(&dir, "src.rs"));

        std::fs::write(dir.join("src.rs"), "fn a() {\n    b();\n}\n").unwrap();
        orchd_base::testutil::git(&dir, &["add", "-A"]);
        orchd_base::testutil::git(&dir, &["commit", "-q", "-m", "base"]);
        std::fs::write(
            dir.join("src.rs"),
            "fn a() {\n    if x {\n        b();\n    }\n}\n",
        )
        .unwrap();
        let changed = |ignore| -> usize {
            file_diff(&dir, "HEAD", "src.rs", None, 3, ignore)
                .unwrap()
                .hunks
                .iter()
                .flat_map(|h| h.rows.iter())
                .filter(|r| r.kind != RowKind::Context)
                .count()
        };
        assert_eq!(changed(false), 4, "the re-indented line shows as a change");
        assert_eq!(changed(true), 2, "and with -w only the two new lines do");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file git has never seen is entirely the change, and the pane said the
    /// opposite of that.
    ///
    /// `git diff <base> -- <path>` answers nothing for an untracked path, which is
    /// the same empty answer a tracked-and-unmodified file gives — so every file a
    /// session had just created opened on "No textual changes against this base".
    #[test]
    fn an_untracked_file_diffs_as_entirely_added() {
        let dir = orchd_base::testutil::scratch_repo("diff-untracked");
        std::fs::write(dir.join("tracked.txt"), "one\ntwo\n").unwrap();
        orchd_base::testutil::git(&dir, &["add", "-A"]);
        orchd_base::testutil::git(&dir, &["commit", "-q", "-m", "base"]);

        // The new file, never added.
        std::fs::write(dir.join("fresh.txt"), "alpha\nbeta\n").unwrap();

        let d = file_diff(&dir, "HEAD", "fresh.txt", None, 3, false).expect("a diff");
        assert!(
            !d.hunks.is_empty(),
            "an untracked file must show its contents"
        );
        let added: Vec<&str> = d
            .hunks
            .iter()
            .flat_map(|h| h.rows.iter())
            .filter(|r| r.kind == RowKind::Add)
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(added, ["alpha", "beta"], "every line of it, as additions");

        // And the case it must not break: a tracked file with nothing to say still
        // says nothing, rather than reporting itself as entirely new.
        let clean = file_diff(&dir, "HEAD", "tracked.txt", None, 3, false).expect("a diff");
        assert!(
            clean.hunks.is_empty(),
            "an unmodified tracked file is not an addition: {:?}",
            clean.hunks
        );
    }
}
