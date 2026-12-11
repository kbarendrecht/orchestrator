use anyhow::{bail, Context, Result};
use std::path::Path;

use super::*;

// ---------------------------------------------------------------------------
// Worktrees
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize)]
pub struct WorktreeEntry {
    pub path: String,
    pub branch: Option<String>,
    pub head: Option<String>,
}

pub fn worktree_list(main: &Path) -> Result<Vec<WorktreeEntry>> {
    let out = git(main, &["worktree", "list", "--porcelain"])?;
    let mut entries = Vec::new();
    let mut cur: Option<WorktreeEntry> = None;
    for line in out.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(e) = cur.take() {
                entries.push(e);
            }
            cur = Some(WorktreeEntry {
                path: path.to_string(),
                branch: None,
                head: None,
            });
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            if let Some(e) = cur.as_mut() {
                e.head = Some(head.to_string());
            }
        } else if let Some(branch) = line.strip_prefix("branch ") {
            if let Some(e) = cur.as_mut() {
                e.branch = Some(branch.trim_start_matches("refs/heads/").to_string());
            }
        }
    }
    if let Some(e) = cur {
        entries.push(e);
    }
    Ok(entries)
}

/// Removal is `git worktree remove` followed by `git worktree prune` (§2), with
/// one narrow retry: a worktree stale-locked by a dead `claude --worktree` is
/// unlocked and removed, still without `--force`. See the body for why that is
/// not an escalation.
///
/// **Never `rm -rf` a worktree.** It can contain directories symlinked back to
/// main — a shared plan dir, a `vendor/` full of per-package symlinks. A recursive
/// delete that follows symlinks destroys the main checkout. If this refuses for
/// any reason other than a stale lock, the refusal is surfaced — it is never
/// escalated to `--force` and never falls back to a filesystem delete.
pub fn worktree_remove(main: &Path, path: &Path) -> Result<()> {
    let path_str = path.to_string_lossy().into_owned();
    // Already gone is a success, not an error.
    //
    // This runs after the repo's `WorktreeRemove` hook, which may have done the
    // whole job — so the ordinary outcome in a repo that declares one is that
    // there is nothing left here to remove. `git worktree remove` on a path that
    // is not there fails with "is not a working tree", which would turn a
    // completed teardown into a reported failure. Pruning is still owed: the hook
    // deleted a directory, and git's own registration of it is what is left.
    if !path.exists() {
        let _ = git(main, &["worktree", "prune"]);
        return Ok(());
    }
    if let Err(e) = git(main, &["worktree", "remove", &path_str]) {
        // A plain `git worktree remove` refuses for exactly two reasons: a dirty
        // tree, or a lock. Teardown's preflight already guaranteed the tree is
        // clean and no session is live, so the only thing left to trip on is a
        // *stale* lock — and `claude --worktree` leaves one on every worktree it
        // cuts, orphaned the moment the daemon kills the session (which is how
        // sessions end). Clearing a lock whose owner is dead is not the same as
        // `--force`: the retry is still a plain remove, so a dirty tree still
        // refuses, and nothing does a filesystem delete that could follow the
        // symlinks into main. A lock whose pid is still alive, or one with no pid
        // to check, is left to refuse — surfacing it beats unlocking something
        // that might mean what it says.
        if stale_lock_pid(main, path).is_some_and(|pid| !crate::pty::pid_alive(pid)) {
            let _ = git(main, &["worktree", "unlock", &path_str]);
            git(main, &["worktree", "remove", &path_str]).with_context(|| {
                format!(
                    "git worktree remove refused for {} even after clearing a stale claude lock",
                    path.display()
                )
            })?;
        } else {
            return Err(e).with_context(|| {
                format!(
                    "git worktree remove refused for {}; not escalating to --force",
                    path.display()
                )
            });
        }
    }
    let _ = git(main, &["worktree", "prune"]);
    Ok(())
}

/// Delete a branch, and **refuse one that carries commits**.
///
/// `git branch -d`, never `-D`. The lowercase flag is the whole point: git itself
/// refuses to delete a branch holding commits that are not reachable from where it
/// would be merged, so the guarantee is git's rather than a check this daemon
/// performs and could get wrong.
///
/// Written for the spare pool, which cuts a `worktree-<name>` branch per spare and
/// would otherwise leave one behind on every discard. That is also why the refusal
/// matters more than the deletion: a spare that somehow acquired a commit is not
/// silt, and the pool promotes it to an ordinary workspace instead. The error is
/// returned rather than logged, so the caller can tell the two outcomes apart.
pub fn branch_delete(main: &Path, branch: &str) -> Result<()> {
    git(main, &["branch", "-d", branch])
        .with_context(|| format!("git refused to delete {branch}"))?;
    Ok(())
}

/// The pid holding a worktree's lock, if it is locked and the lock reason names
/// one. `claude --worktree` writes `claude session <name> (pid <PID> start <N>)`,
/// which is the only lock this daemon ever expects to see — a plain checkout
/// never locks a worktree itself. Returns `None` when the worktree is not
/// locked or the reason carries no `pid`, both of which mean "do not touch it".
pub(super) fn stale_lock_pid(main: &Path, path: &Path) -> Option<u32> {
    let list = git(main, &["worktree", "list", "--porcelain"]).ok()?;
    // Both sides resolved before comparing, because **git reports the real path**
    // and the caller's may be reached through a symlink. On macOS that is the
    // normal case rather than the exotic one — `/tmp`, `/var` and `$TMPDIR` all
    // live under `/private` — and a string compare simply missed, so the lock was
    // never recognised as stale and teardown refused forever: the very bug this
    // function exists to fix, back again on one platform. Caught by CI on the
    // macos runner, not by reading.
    let resolve = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let want = resolve(path);
    // Records are blank-line separated; find the one for this path and read its
    // `locked` line without letting a later record's lock leak into the answer.
    let mut in_record = false;
    for line in list.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            in_record = resolve(Path::new(p)) == want;
        } else if in_record {
            if let Some(reason) = line.strip_prefix("locked") {
                return reason
                    .split_once("pid ")
                    .and_then(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next())
                    .and_then(|d| d.parse().ok());
            }
        }
    }
    None
}

/// Freshen a base ref that can go stale, then prove it resolves.
///
/// The repo's own `WorktreeCreate` hook opens with `git fetch upstream develop`, and
/// this is the path taken when there was no usable hook — `create_worktree` falls
/// through to the daemon's own creation — so without the fetch here those trees
/// started from whatever the last fetch happened to leave behind.
/// Non-fatal exactly as the hook has it: offline is a reason to cut from the
/// last-known base, not a reason to refuse.
///
/// Only fetches a remote-tracking base. A sha has no `/` and a local branch has no
/// remote to ask, so both fall through to the resolve check alone — which is what
/// lets a caller skip the fetch entirely by resolving `base` to a sha first.
pub(super) fn freshen_base(main: &Path, base: &str) -> Result<()> {
    // Through `Base::fetch`, the one fetch rule: it also records `<remote>/HEAD`,
    // which a plain `git fetch origin HEAD` here did not. Only when the part before
    // the slash is a remote — a local branch can have a slash in its name too.
    let parsed = Base::parse(base);
    if parsed.remote().is_some_and(|r| has_remote(main, r)) && parsed.fetch(main).is_err() {
        tracing::warn!("could not fetch {base}; using the last-known copy");
    }
    // A base that does not resolve would otherwise cut from HEAD silently, which
    // is a different branch than the caller asked for.
    if !git_ok(main, &["rev-parse", "--verify", "--quiet", base]) {
        bail!("base ref {base} does not resolve");
    }
    Ok(())
}

/// The remote-tracking ref for a branch this checkout has no local copy of, or
/// `None` when no remote carries it.
///
/// `origin` first: PRs are opened from the fork, which is `origin` by convention
/// (§6), so that one fetch answers the ordinary case. Only when it comes up empty
/// does this fall back to every remote — a fork whose push remote is named
/// something other than `origin` (a personal remote, `fork`, `mine`) still
/// resolves rather than failing with "exists neither locally nor on origin". The
/// fallback's `fetch --all` runs only on that miss, never on the common path.
pub(super) fn remote_branch(main: &Path, branch: &str) -> Option<String> {
    remote_branch_from(main, branch, None)
}

/// [`remote_branch`], told which remote the branch lives on.
///
/// **A named remote is the only one asked.** The search above takes the first
/// remote with a branch of that name, which is the right guess when nothing is
/// known and the wrong answer when something is: a PR headed from `upstream`
/// whose name your fork on `origin` also has would be checked out from the fork.
/// `HeadCheck::fetch_from` names the remote the PR's head repository is, and a
/// miss there is a miss — never a fall back to a same-named branch elsewhere.
pub(super) fn remote_branch_from(main: &Path, branch: &str, from: Option<&str>) -> Option<String> {
    if let Some(remote) = from {
        let _ = git_net_ok(
            main,
            &["fetch", remote, branch, "--no-tags"],
            "a branch fetch",
        );
        let at = format!("{remote}/{branch}");
        return git_ok(main, &["rev-parse", "--verify", "--quiet", &at]).then_some(at);
    }
    let _ = git_net_ok(
        main,
        &["fetch", "origin", branch, "--no-tags"],
        "a branch fetch",
    );
    let origin = format!("origin/{branch}");
    if git_ok(main, &["rev-parse", "--verify", "--quiet", &origin]) {
        return Some(origin);
    }
    let _ = git_net_ok(main, &["fetch", "--all", "--no-tags"], "the fallback fetch");
    let listed = git(
        main,
        &["for-each-ref", "--format=%(refname:short)", "refs/remotes/"],
    )
    .ok()?;
    // The short ref is `<remote>/<branch>`; match the branch part exactly so a
    // slash in the branch name (`feature/x`) does not misfire against a shorter
    // one, and so branch `x` never matches `origin/feature/x`.
    listed
        .lines()
        .map(str::trim)
        .find(|s| s.split_once('/').is_some_and(|(_, b)| b == branch))
        .map(String::from)
}

/// Where a branch lives: `None` for local, `Some("<remote>/x")` when only a remote
/// has it, and an error when none does.
///
/// One function because the rule is one rule (§6): PRs are opened from the fork, so
/// a head ref this checkout has never seen is the ordinary case rather than a
/// failure. Both the worktree-add and the checkout path ask it.
///
/// `from` names the remote the branch must come from when it is not local — see
/// [`remote_branch_from`] — and the refusal then names that remote.
pub(super) fn locate_branch(
    main: &Path,
    branch: &str,
    from: Option<&str>,
) -> Result<Option<String>> {
    if branch_exists(main, branch) {
        return Ok(None);
    }
    fetch_missing(main, branch, from).map(Some)
}

/// The remote-tracking ref for a branch that is not local, or the refusal naming
/// where it was looked for.
fn fetch_missing(main: &Path, branch: &str, from: Option<&str>) -> Result<String> {
    match (remote_branch_from(main, branch, from), from) {
        (Some(remote), _) => Ok(remote),
        (None, Some(from)) => bail!("branch {branch} is neither local nor on {from}"),
        (None, None) => bail!("branch {branch} exists neither locally nor on any remote"),
    }
}

/// Refuse to move a tree that is carrying work.
///
/// A freshly created worktree is clean, so anything here is a hook having left
/// something behind, and moving it silently onto another branch is how that stops
/// being noticed. Tracked changes only: untracked files survive a checkout.
pub(super) fn refuse_if_dirty(tree: &Path, branch: &str) -> Result<()> {
    let set = status(tree, None, Untracked::Collapsed)?;
    if !set.staged.is_empty() || !set.unstaged.is_empty() {
        bail!(
            "{} has uncommitted work; not moving it onto {branch}",
            tree.display()
        );
    }
    Ok(())
}

/// Cut a worktree on a **new** branch, based on `base`.
///
/// The daemon's own version of what `claude --worktree` does, for a repo whose
/// worktrees do not live where that command puts them. Mirrors its naming
/// (`worktree-<name>`) so a worktree is recognisable whichever path created it.
pub fn worktree_add_new(main: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
    if branch_exists(main, branch) {
        bail!("branch {branch} already exists");
    }
    let path_str = path.to_string_lossy().into_owned();
    freshen_base(main, base)?;
    git(main, &["worktree", "add", &path_str, "-b", branch, base])?;
    Ok(())
}

/// Put an existing tree onto a new branch cut from `base`.
///
/// For a worktree the repo's `WorktreeCreate` hook made on a base of its own
/// choosing. `-B` rather than `-b`: the daemon owns this branch name, and a retry
/// after a half-finished attempt must not fail because the name is taken.
pub fn checkout_new_branch(main: &Path, tree: &Path, branch: &str, base: &str) -> Result<()> {
    freshen_base(main, base)?;
    refuse_if_dirty(tree, branch)?;
    git(tree, &["checkout", "-q", "-B", branch, base])?;
    Ok(())
}

/// Put an existing tree onto a branch that already exists, locally or on origin.
///
/// The PR half of the pair. If another worktree already holds the branch git
/// refuses, and the caller falls back on that error rather than a check here.
pub fn checkout_existing_branch(
    main: &Path,
    tree: &Path,
    branch: &str,
    from: Option<&str>,
) -> Result<()> {
    refuse_if_dirty(tree, branch)?;
    match locate_branch(main, branch, from)? {
        None => git(tree, &["checkout", "-q", branch])?,
        Some(remote) => git(tree, &["checkout", "-q", "-B", branch, &remote])?,
    };
    Ok(())
}

/// Add a worktree checked out on an **existing** branch.
///
/// `claude --worktree` always cuts a fresh `worktree-<name>` from
/// `upstream/develop`, which is wrong for `/resolve`: that has to land on the
/// PR's own head branch (§8). The repo's `worktree-create` hook is therefore
/// not involved here, but `worktree-link` still runs at `SessionStart` and does
/// the symlinks, which is the same path §2 describes for rebuilding a worktree
/// on resume.
pub fn worktree_add_existing(
    main: &Path,
    path: &Path,
    branch: &str,
    from: Option<&str>,
) -> Result<()> {
    let path_str = path.to_string_lossy().into_owned();
    match locate_branch(main, branch, from)? {
        None => git(main, &["worktree", "add", &path_str, branch])?,
        Some(remote) => git(main, &["worktree", "add", &path_str, "-b", branch, &remote])?,
    };
    Ok(())
}

/// The commit a PR's head is at, fetched from `remote` so it is in this repo.
///
/// Read by number, not by branch: a PR under review is usually someone else's, from
/// a fork this checkout has no remote for, and `refs/pull/<n>/head` is where GitHub
/// keeps every PR's head on the base repository. The sha comes from `ls-remote`
/// rather than `FETCH_HEAD`, because the daemon fetches in the background and a
/// second fetch can rewrite `FETCH_HEAD` between this one and the read.
pub fn fetch_pr_head(main: &Path, remote: &str, pr: u64) -> Result<String> {
    let reference = format!("refs/pull/{pr}/head");
    let listed = git(main, &["ls-remote", remote, &reference])?;
    let Some(sha) = listed.split_whitespace().next().map(str::to_string) else {
        bail!("{remote} has no {reference}: is #{pr} a pull request on that remote?");
    };
    git(main, &["fetch", "-q", remote, &reference])?;
    // A push between the two calls fetches the newer head; the older one may then
    // not be here, and saying so beats a worktree add failing on an unknown object.
    git(main, &["cat-file", "-e", &format!("{sha}^{{commit}}")])
        .with_context(|| format!("#{pr} moved while it was being fetched, try again"))?;
    Ok(sha)
}

/// Add a worktree with no branch, at `at`.
///
/// For a review of someone else's PR: nothing in it is committed or pushed, so a
/// branch would only be a name to clean up afterwards.
pub fn worktree_add_detached(main: &Path, path: &Path, at: &str) -> Result<()> {
    let path_str = path.to_string_lossy().into_owned();
    git(main, &["worktree", "add", "-q", "--detach", &path_str, at])?;
    Ok(())
}

/// Put an existing tree on `at`, with no branch. The detached half of
/// [`checkout_existing_branch`], for a tree the repo's `WorktreeCreate` hook made.
pub fn checkout_detached(tree: &Path, at: &str) -> Result<()> {
    refuse_if_dirty(tree, at)?;
    git(tree, &["checkout", "-q", "--detach", at])?;
    Ok(())
}

/// Rebuild an archived session's worktree at the path it was recorded under.
///
/// Transcripts are keyed by working directory, so `--resume` only finds the
/// conversation when the path is identical (§2) — the caller passes the recorded
/// `cwd`, not a freshly chosen one.
///
/// §2 step 1: the branch may be gone, merged and deleted. Recreate it, from
/// `origin` if the head ref is still there and from the recorded commit if it is
/// not. Step 3: the branch may have moved on instead, in which case the working
/// tree the conversation describes is not the one being rebuilt — that comes back
/// as the tip so the caller can say so.
///
/// Only origin is asked when the recorded commit is still local. A branch that was
/// never pushed is the common way to get here, and searching every remote for it
/// was a `fetch --all` that could not succeed, 4s on a Mac against a big upstream.
/// A branch on some other remote then resumes at the recorded commit, which is the
/// code the conversation ran on anyway.
pub fn worktree_rebuild(
    main: &Path,
    path: &Path,
    branch: &str,
    recorded: &str,
) -> Result<Option<String>> {
    let path_str = path.to_string_lossy().into_owned();
    if branch_exists(main, branch) {
        git(main, &["worktree", "add", &path_str, branch])?;
    } else {
        let reachable = git_ok(main, &["cat-file", "-e", &format!("{recorded}^{{commit}}")]);
        // The head ref lives on the fork; `remote_branch` tries origin first and
        // then any remote, so a fork not named origin still resolves (§6).
        let remote = if reachable {
            remote_branch_from(main, branch, Some("origin"))
        } else {
            remote_branch(main, branch)
        };
        if let Some(remote) = remote {
            git(main, &["worktree", "add", &path_str, "-b", branch, &remote])?;
        } else if reachable {
            // Nothing to track, but the commit the conversation ran on is still
            // reachable, so the branch is recreated where it left off.
            git(
                main,
                &["worktree", "add", &path_str, "-b", branch, recorded],
            )?;
        } else {
            bail!(
                "branch {branch} is gone and {} is unreachable, so there is nothing \
                 to rebuild this conversation on",
                short(recorded)
            );
        }
    }

    let tip = head_sha(path)?;
    Ok((tip != recorded).then_some(tip))
}

/// Put a checkout on `branch`, fetching it from origin when it is not local yet.
///
/// Git refuses a branch that another worktree already has checked out, and that
/// refusal is the right answer: two trees on one branch is how you get a rebase
/// in one of them rewriting the other's HEAD underneath it.
pub fn switch_branch(cwd: &Path, branch: &str) -> Result<()> {
    switch_branch_from(cwd, branch, None)
}

/// [`switch_branch`], fetching a missing branch from `from` only — a PR's head
/// repository, when it is known. See [`remote_branch_from`].
pub fn switch_branch_from(cwd: &Path, branch: &str, from: Option<&str>) -> Result<()> {
    if branch_exists(cwd, branch) {
        git(cwd, &["switch", branch])?;
        return Ok(());
    }
    // The head ref lives on the fork; `remote_branch` tries origin first and then
    // any remote, so a fork not named origin still resolves (§6).
    let remote = fetch_missing(cwd, branch, from)?;
    git(cwd, &["switch", "-c", branch, "--track", &remote])?;
    Ok(())
}

pub(super) fn branch_exists(main: &Path, branch: &str) -> bool {
    git_ok(
        main,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
}

/// How far this branch has drifted from the upstream base.
///
/// `behind` is what makes the rebase affordance appear: commits on
/// `upstream/develop` that this branch does not have, i.e. other people's work
/// that has landed since you branched.
pub fn divergence(cwd: &Path, upstream: &str) -> Result<(u32, u32)> {
    let range = format!("{upstream}...HEAD");
    let out = git(cwd, &["rev-list", "--left-right", "--count", &range])?;
    let mut parts = out.split_whitespace();
    let behind = parts.next().unwrap_or("0").parse().unwrap_or(0);
    let ahead = parts.next().unwrap_or("0").parse().unwrap_or(0);
    Ok((behind, ahead))
}

/// How many commits this branch holds that its own remote does not.
///
/// Counted against `origin/<branch>`, not `@{upstream}`: on this fork layout
/// `@{upstream}` is the *base* (`upstream/develop`), which answers a different
/// question — see [`unpushed()`], which had to say the same thing.
///
/// With no remote counterpart the measure falls back to the commits beyond the
/// base, the same reading [`unpushed()`]'s `NeverPushed` arm takes: on a branch that
/// was never pushed, everything it added is unpushed. Zero rather than an error
/// when git cannot answer, since this feeds a count in an overview and a
/// transient failure should not read as work to push.
pub fn unpushed_count(cwd: &Path, branch: &str, upstream: &str) -> u32 {
    let (range, _) = unpushed_range(cwd, branch, upstream);
    git(cwd, &["rev-list", "--count", &range])
        .ok()
        .and_then(|out| out.trim().parse().ok())
        .unwrap_or(0)
}

/// The range holding this branch's unpushed commits, and whether origin has the
/// branch at all. Beyond `origin/<branch>` when it exists; else beyond the
/// upstream base, which is exactly the set of commits that exist nowhere but
/// here. The one place that decides it, for [`unpushed()`] and [`unpushed_count`].
pub(super) fn unpushed_range(cwd: &Path, branch: &str, upstream: &str) -> (String, bool) {
    match pushed_ref(cwd, branch) {
        Some(pushed) => (format!("{pushed}..HEAD"), true),
        None => (format!("{upstream}..HEAD"), false),
    }
}

/// `origin/<branch>` when origin has this branch: where this layout pushes one.
///
/// The unpushed count and teardown's "unpushed work" check read this. It is not
/// what the changes pane's pushed view diffs against any more: that asks which
/// commits are on no remote at all (`diff::resolve_base`), which needs no rule
/// about tracking. A same-name tracking rule was tried here and reverted: it
/// missed a fork cloned the usual way and made teardown refuse over commits that
/// were on origin.
pub fn pushed_ref(cwd: &Path, branch: &str) -> Option<String> {
    let remote_ref = format!("refs/remotes/origin/{branch}");
    git_ok(cwd, &["rev-parse", "--verify", "--quiet", &remote_ref])
        .then(|| format!("origin/{branch}"))
}

/// Whether a rebase is stopped part-way in this worktree.
///
/// Checked on disk rather than inferred: a button that offers to rebase a tree
/// already mid-rebase would make a mess that is annoying to unpick.
///
/// `--absolute-git-dir` rather than `--path-format=absolute --git-dir`, which
/// says the same thing and needs git 2.31. The error arm here returns `false`,
/// so on an older git every caller would read "not rebasing" and every guard
/// that gates on it would open — silently, on the machine that has the older
/// git and nowhere else. `head_file` already spells it this way.
pub fn rebase_in_progress(cwd: &Path) -> bool {
    let Ok(dir) = git(cwd, &["rev-parse", "--absolute-git-dir"]) else {
        return false;
    };
    let dir = Path::new(dir.trim());
    dir.join("rebase-merge").exists() || dir.join("rebase-apply").exists()
}

/// Which multi-step operation this tree is stopped in the middle of, if any.
///
/// The rebase is the swap's refusal; a merge, a cherry-pick and a revert are the
/// same shape for anything that would end the tree. Each can stop with a clean
/// `git status` — a rebase at `edit` or `break`, a cherry-pick whose conflict was
/// resolved and staged-then-reset — so "clean" says nothing about whether somebody
/// is half way through rewriting the branch, and removing the tree then takes the
/// state that operation needs to finish or abort.
pub fn operation_in_progress(cwd: &Path) -> Option<&'static str> {
    if rebase_in_progress(cwd) {
        return Some("a rebase");
    }
    let dir = git(cwd, &["rev-parse", "--absolute-git-dir"]).ok()?;
    let dir = Path::new(dir.trim());
    [
        ("MERGE_HEAD", "a merge"),
        ("CHERRY_PICK_HEAD", "a cherry-pick"),
        ("REVERT_HEAD", "a revert"),
    ]
    .into_iter()
    .find(|(file, _)| dir.join(file).exists())
    .map(|(_, what)| what)
}

/// Rebase onto the upstream base.
///
/// Never a merge: history stays linear, which is how this repo is worked (§5's
/// base choice depends on it too). A rebase that stops on conflicts is left
/// stopped — that is the state you resolve from — and reported rather than
/// silently aborted.
pub fn rebase_onto(cwd: &Path, upstream: &str) -> Result<()> {
    rebase_with(cwd, &["rebase", upstream])
}

/// Rebase onto `onto`, or put the tree back as it was.
///
/// For a rebase nobody asked for (the daemon's own restack), where a stop would
/// leave a tree mid-rebase under an agent that did not start it. A stop is
/// aborted here, and the error says why it stopped.
///
/// `from` is `--onto`'s cut: replay only the commits after it. A stack whose
/// lower branch was squash-merged needs it, because the squash has a change no
/// lower commit has, so git cannot tell those commits are already in.
pub fn rebase_or_abort(cwd: &Path, onto: &str, from: Option<&str>) -> Result<()> {
    let done = match from {
        Some(from) => rebase_with(cwd, &["rebase", "--onto", onto, from]),
        None => rebase_with(cwd, &["rebase", onto]),
    };
    if done.is_err() && rebase_in_progress(cwd) {
        let _ = run(cwd, &["rebase", "--abort"]);
    }
    done
}

/// [`rebase_or_abort`] for a branch that is pushed: all of it or none of it.
///
/// The branch is fetched first and must be exactly what origin has, so nothing
/// unpushed rides along and nobody else's push is replaced. The push is
/// `--force-with-lease` on the commit that was checked, never a plain force, and
/// a refused push puts the branch back where it was, so the tree and origin never
/// disagree. Answers the commit the branch was on.
pub fn restack_pushed(
    cwd: &Path,
    branch: &str,
    onto: &str,
    from: Option<&str>,
    base: Option<&str>,
) -> Result<String> {
    if base == Some(branch) {
        bail!("{branch} is the base branch");
    }
    let tracking = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
    git_net_ok(
        cwd,
        &["fetch", "--no-tags", "origin", &tracking],
        "the branch fetch",
    )?;
    let head = git(cwd, &["rev-parse", "HEAD"])?.trim().to_string();
    let remote = git(
        cwd,
        &["rev-parse", &format!("refs/remotes/origin/{branch}")],
    )?;
    if remote.trim() != head {
        bail!("{branch} here is not what origin has, so it was left alone");
    }
    if rebase_in_progress(cwd) || !is_clean(cwd).unwrap_or(false) {
        bail!("the tree is not clean");
    }
    rebase_or_abort(cwd, onto, from)?;
    let lease = format!("--force-with-lease=refs/heads/{branch}:{head}");
    let target = format!("HEAD:refs/heads/{branch}");
    let pushed = git_net(
        cwd,
        &["push", &lease, "origin", &target],
        "the restack push",
    );
    let refused = match &pushed {
        Ok(out) if out.status.success() => None,
        Ok(out) => Some(
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no output")
                .to_string(),
        ),
        Err(e) => Some(format!("{e:#}")),
    };
    if let Some(why) = refused {
        // Clean before the rebase, so a hard reset loses nothing but the rebase.
        let _ = git(cwd, &["reset", "-q", "--hard", &head]);
        bail!("the push was refused, so the branch is back where it was: {why}");
    }
    Ok(head)
}

fn rebase_with(cwd: &Path, args: &[&str]) -> Result<()> {
    let out = run(cwd, args).context("running git rebase")?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    if rebase_in_progress(cwd) {
        let files = conflicted_files(cwd).unwrap_or_default();
        bail!(
            "rebase stopped on conflicts in {} file(s): {}. Resolve them in a session, \
             or abort.",
            files.len(),
            files.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
        );
    }
    /* **An untracked file in the way is the one dirty-tree case a bank cannot
    clear**, since `stash create` carries tracked changes only, so it is worth
    its own sentence. Git's own is a header with the paths on the lines below
    it, and the generic arm underneath prints only that header — "would be
    overwritten by checkout" with nothing said about what. */
    let both = format!("{stderr}{stdout}");
    let blocked = untracked_in_the_way(&both);
    if !blocked.is_empty() {
        bail!(
            "not rebased: the base adds {}, and this tree has {} that git has never seen. \
             Move {} aside, or commit {}.",
            blocked.join(", "),
            if blocked.len() == 1 { "one" } else { "files" },
            if blocked.len() == 1 { "it" } else { "them" },
            if blocked.len() == 1 { "it" } else { "them" },
        );
    }
    bail!(
        "rebase failed: {}",
        stderr
            .lines()
            .chain(stdout.lines())
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no output")
    );
}

/// The paths git listed under its untracked-would-be-overwritten header.
///
/// Matched on the header rather than on a whole-message shape, because the same
/// list follows it for `checkout`, `merge` and `rebase` alike, and the advice
/// paragraph after the paths always starts unindented.
pub(super) fn untracked_in_the_way(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut collecting = false;
    for line in text.lines() {
        if line.contains("untracked working tree files would be overwritten") {
            collecting = true;
            continue;
        }
        if !collecting {
            continue;
        }
        // Git indents each path and then leaves the margin for its advice.
        match line.strip_prefix('\t').or_else(|| line.strip_prefix("  ")) {
            Some(path) if !path.trim().is_empty() => out.push(path.trim().to_string()),
            _ => break,
        }
    }
    out
}

pub fn rebase_abort(cwd: &Path) -> Result<()> {
    git(cwd, &["rebase", "--abort"])?;
    Ok(())
}

/// Paths git has left unmerged, whatever put them there.
///
/// [`conflicted_files`]'s public twin. Kept as one call rather than folded into
/// `status`, because the callers want the *paths* and `FileSet` deliberately
/// files both sides of a conflict under `unstaged` — the pane's question, not
/// this one.
pub fn unmerged(cwd: &Path) -> Result<Vec<String>> {
    conflicted_files(cwd)
}

pub(super) fn conflicted_files(cwd: &Path) -> Result<Vec<String>> {
    let out = git(cwd, &["diff", "--name-only", "--diff-filter=U"])?;
    Ok(out.lines().map(|l| l.to_string()).collect())
}

/// The branch `<remote>/HEAD` points at, as a plain name (`main`), or `None`
/// when the symref does not exist.
pub(super) fn default_branch(main: &Path, remote: &str) -> Option<String> {
    let out = git(
        main,
        &[
            "symbolic-ref",
            "--short",
            &format!("refs/remotes/{remote}/HEAD"),
        ],
    )
    .ok()?;
    let full = out.trim();
    // `origin/main` -> `main`.
    Some(full.strip_prefix(&format!("{remote}/"))?.to_string())
}

pub(super) fn has_remote(main: &Path, name: &str) -> bool {
    git(main, &["remote", "get-url", name]).is_ok()
}

/// The base ref a first run should adopt, when the checkout already answers.
///
/// A fork workflow is not the common case, but it is unmistakable when it is
/// there: an `upstream` remote beside `origin` means branches are pushed to one
/// and measured against the other. Detecting it means a fork user never has to
/// learn that there are two keys to set, while everyone else gets the generic
/// pair and never sees this.
///
/// `None` is "no opinion" — not a git repo, or no `upstream` — and the caller
/// keeps the defaults. Only ever consulted when writing a *first* config; an
/// existing `config.json` is never second-guessed.
pub fn detect_base(main: &Path) -> Option<(String, String)> {
    if !has_remote(main, "upstream") {
        return None;
    }
    // `upstream/HEAD` only resolves once that remote has been fetched, so fall
    // back to the symbolic form rather than guessing a branch name.
    // `Base::fetch` refreshes the symref either way.
    let branch = default_branch(main, "upstream").unwrap_or_else(|| "HEAD".to_string());
    Some((format!("upstream/{branch}"), "upstream".to_string()))
}

/// The remote-tracking branches (`<remote>/<branch>`), for the first-run base-branch
/// picker. `*/HEAD` symrefs are dropped: they are pointers, not branches to build
/// from. Empty on any error, which the picker treats as "nothing to offer".
pub fn remote_branches(main: &Path) -> Vec<String> {
    git(
        main,
        &["for-each-ref", "--format=%(refname:short)", "refs/remotes/"],
    )
    .map(|out| {
        out.lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.ends_with("/HEAD"))
            .map(String::from)
            .collect()
    })
    .unwrap_or_default()
}

/// What a swap did. See [`Swap::wip_error`] for why re-applying the uncommitted
/// work failing is a field here rather than an `Err`.
pub struct Swap {
    /// The branch main has now.
    pub main_now: String,
    /// The branch the worktree has now.
    pub worktree_now: String,
    /// Set when the branches exchanged but the banked work would not re-apply.
    ///
    /// Deliberately not an `Err`. Once the exchange commits, "swapped" is what
    /// happened, and returning an error made the caller bail before it forgot the
    /// traded branches, reconciled the two panes and moved the conversations — so
    /// git described the swapped world while the daemon went on describing the
    /// pre-swap one, and the SPA said only "failed". The work itself is never at
    /// risk: it is in the WIP commit this message names.
    pub wip_error: Option<String>,
}

/// Exchange the branches checked out in two trees.
///
/// The tree a worktree *is* cannot be swapped with main — worktrees live inside
/// main, so one would have to contain its own parent, and git will not move the
/// main worktree anyway. What can be exchanged is what each has checked out, which
/// is what the swap is actually for: getting the work into main, where the managed
/// processes and the dev stack live.
///
/// # Why three steps
///
/// Git refuses a branch that is already checked out elsewhere, so the obvious
/// `switch` in each tree fails on the first one:
///
/// ```text
/// fatal: 'feature/b' is already used by worktree at '…/.claude/worktrees/w'
/// ```
///
/// So the worktree detaches first, which frees its branch; main takes it, which
/// frees main's; the worktree takes that. Measured, not assumed — the sequence and
/// its failure are both pinned by a test.
///
/// # On failure
///
/// The rollback matters more than the happy path. Step two is the one that can
/// fail on real repos (a stale index, a file that would be overwritten), and it
/// fails with the worktree *detached* — a state nobody asked for. So a failure
/// there puts the worktree back on its own branch before returning the error, and
/// the caller sees "nothing happened" rather than a repo it has to unpick.
///
/// # The base branch stays home
///
/// `base` is the local branch of the base (`develop` for `upstream/develop`).
/// When main is on it, the worktree gets that commit **detached** instead of the
/// branch: a worktree that holds the base branch keeps main from ever going back
/// to it, and a swap back out of main then has no branch to exchange (#60). The
/// other way round, a worktree detached at the base gives main the base branch.
pub fn swap_branches(main: &Path, worktree: &Path, base: Option<&str>) -> Result<Swap> {
    let main_branch = current_branch(main)?;
    let tree_branch = current_branch(worktree)?;
    if main_branch == tree_branch {
        bail!("both are on {main_branch}, so there is nothing to exchange");
    }
    let leaves_base = base.filter(|b| *b == main_branch);
    /* **A detached tree has no branch to give, and `current_branch` says `HEAD`.**
    Taken as a name, it let main take the worktree's branch and then failed in
    step three on `git switch -c HEAD`, with a rollback that could not put main
    back on a branch it never had (#50). Refused here, before anything moves,
    except for a worktree detached on the base, which gives main the base branch.
    Only *on* the base, at it or behind it: its work is re-applied on the base
    branch in main, and a commit of its own would be dropped. Behind is allowed
    because somebody may have moved the base branch while main was off it. */
    let mut returns_to_base = None;
    for (tree, branch) in [(main, &main_branch), (worktree, &tree_branch)] {
        if branch != "HEAD" {
            continue;
        }
        if tree == worktree {
            if let Some(b) = base {
                let on_base = git_ok(
                    worktree,
                    &[
                        "merge-base",
                        "--is-ancestor",
                        "HEAD",
                        &format!("refs/heads/{b}"),
                    ],
                );
                if on_base {
                    returns_to_base = Some(b);
                    continue;
                }
                bail!(
                    "{} is on a detached HEAD that is not on {b}, so it has no branch to \
                     exchange; check a branch out there first",
                    tree.display()
                );
            }
        }
        bail!(
            "{} is on a detached HEAD, so it has no branch to exchange; \
             check a branch out there first",
            tree.display()
        );
    }
    // Main on the base and the worktree detached on it: neither has a branch the
    // other wants, and going ahead would move the sessions for nothing.
    if let (Some(b), Some(_)) = (leaves_base, returns_to_base) {
        bail!("both are on {b}, so there is nothing to exchange");
    }
    let main_gets = returns_to_base.unwrap_or(&tree_branch).to_string();
    // The worktree back where it was after a failure: on its branch, or still
    // detached, which it never left.
    let tree_home = || match returns_to_base {
        Some(_) => Ok(()),
        None => switch_branch(worktree, &tree_branch),
    };

    // Uncommitted work travels with its branch, or the swap moves the code and
    // leaves the edits behind — which is worse than refusing, because you would
    // find out by looking.
    //
    // Captured *before* anything moves, and crosswise afterwards: what was on top
    // of `tree_branch` is re-applied in main, which by then has `tree_branch`
    // checked out. Same base both sides, so an apply cannot conflict — that is what
    // makes this safe rather than hopeful.
    let main_wip = capture_wip(main)?;
    /* **Every way out before the exchange puts the work back where it was.** Each
    of these returned with the trees reset and the work never re-applied, which
    the carry ref now keeps from being a loss — but a refusal that says "nothing
    happened" has to leave the edits in the tree, not in a ref. Each tree is on its
    own branch again by then, so the apply is onto the commit it was taken from. */
    let home = |e: anyhow::Error, tree_wip: &Option<String>| -> anyhow::Error {
        let mut e = e;
        for (cwd, wip) in [(main, &main_wip), (worktree, tree_wip)] {
            if let Some(sha) = wip {
                if let Err(back) = apply_carry(cwd, sha, "the swap was refused") {
                    e = e.context(format!("{back:#}"));
                }
            }
        }
        e
    };
    let tree_wip = match capture_wip(worktree) {
        Ok(wip) => wip,
        Err(e) => return Err(home(e, &None)),
    };

    // Detaching is the only free move: it takes a branch out of use without
    // needing another one to be available.
    if let Err(e) = switch_detach(worktree) {
        return Err(home(e, &tree_wip));
    }

    if let Err(e) = switch_branch(main, &main_gets) {
        // Undo the detach, or the worktree is left off its branch for a failure
        // that changed nothing else.
        if let Err(back) = tree_home() {
            return Err(home(
                anyhow::anyhow!(
                    "{e:#} — and {} could not be put back on {tree_branch}: {back:#}",
                    worktree.display()
                ),
                &tree_wip,
            ));
        }
        return Err(home(
            e.context(format!("{} could not take {main_gets}", main.display())),
            &tree_wip,
        ));
    }

    let tree_took = match leaves_base {
        Some(b) => git(worktree, &["switch", "--detach", "-q", b]).map(|_| ()),
        None => switch_branch(worktree, &main_branch),
    };
    if let Err(e) = tree_took {
        // Main already moved. Putting it back frees `tree_branch` again, so the
        // worktree can return to it and the pair is where it started.
        //
        // **Checked, because the log is the only record of where they are.** Both
        // results were dropped, and the error said "both were put back" over a
        // main still on the worktree's branch and a worktree left detached (#50).
        let undone = switch_branch(main, &main_branch)
            .with_context(|| format!("main is still on {main_gets}"))
            .and_then(|()| {
                tree_home().with_context(|| format!("{} is left detached", worktree.display()))
            });
        let said = match undone {
            Ok(()) => format!(
                "{} could not take {main_branch}; both were put back",
                worktree.display()
            ),
            Err(back) => format!(
                "{} could not take {main_branch}, and putting them back failed: {back:#}",
                worktree.display()
            ),
        };
        return Err(home(e.context(said), &tree_wip));
    }

    // Crosswise, and after both branches are in place. A failure here is reported,
    // not rolled back: the WIP commit still holds the work and is named in the
    // error, so nothing is lost even in the case that should not happen.
    //
    // Reported *alongside the swap*, not instead of it — the branches are already
    // exchanged by the time this runs, so an `Err` here would deny something that
    // has happened. See `Swap::wip_error`.
    let mut carried = Ok(());
    if let Some(wip) = &tree_wip {
        carried = carried.and(apply_carry(main, wip, "the branches swapped"));
    }
    if let Some(wip) = &main_wip {
        carried = carried.and(apply_carry(worktree, wip, "the branches swapped"));
    }

    Ok(Swap {
        main_now: main_gets,
        // `HEAD` is what `current_branch` reads for a detached tree, so the caller
        // stamps and compares the same word it would read back.
        worktree_now: match leaves_base {
            Some(_) => "HEAD".to_string(),
            None => main_branch,
        },
        wip_error: carried.err().map(|e| format!("{e:#}")),
    })
}

/// What a move out of main did.
#[derive(Debug)]
pub struct MovedOut {
    /// The branch now checked out in the new worktree: the one that left main, or
    /// the one cut for the work when main had nothing but base.
    pub branch: String,
    /// What main is on now.
    pub base: String,
    /// Whether that branch was created here rather than handed over.
    pub created: bool,
    /// See [`Swap::wip_error`]: the branch has already moved by the time the carry
    /// runs, so a failure is reported beside the move rather than undoing it.
    pub wip_error: Option<String>,
}

/// Move main's branch into a worktree of its own and put main back on `base`.
///
/// The one-directional half of [`swap_branches`]. There is no second branch to
/// exchange, so main returns to base and the branch gets a tree cut for it — which
/// is only possible in this order: git refuses a worktree for a branch that is
/// still checked out somewhere, so main has to let go of it first.
///
/// Same WIP contract as the swap: uncommitted work is carried rather than refused,
/// untracked files stay where they are (`stash create` cannot take them, and the
/// caller names them), and everything up to the worktree existing is undoable —
/// a refusal puts main back on its branch with its edits.
///
/// `new_branch` is only used when main is sitting on `base` — you were working in
/// main directly and it turned into something. Then there is no branch to hand
/// over, so the work gets one cut for it and main does not move at all. Uniquified
/// here rather than by the caller, because deciding it needs the repo.
pub fn move_branch_out(main: &Path, dest: &Path, base: &str, new_branch: &str) -> Result<MovedOut> {
    let branch = current_branch(main)?;
    if rebase_in_progress(main) {
        bail!("the main checkout has a rebase stopped part-way; finish or abort it first");
    }

    // Banked and the tree cleaned: a switch would otherwise carry the edits onto
    // base, which is the one outcome you cannot press back out of.
    let wip = capture_wip(main)?;

    // Main is on base: nothing to hand over and nothing to switch, so this is the
    // simpler half despite being the one that creates a branch. Main stays exactly
    // where it is, on base and clean.
    if branch == base {
        let branch = free_branch(main, new_branch);
        let path = dest.to_string_lossy().into_owned();
        if let Err(e) = git(main, &["worktree", "add", "-b", &branch, &path]) {
            let mut err = e.context(format!("no worktree could be cut for {branch}"));
            // Nothing moved but the work, so putting that back is the whole undo.
            if let Some(sha) = &wip {
                if let Err(back) = apply_carry(main, sha, "the branches swapped") {
                    err = err.context(format!(
                        "and its uncommitted work is still in commit {sha}: {back:#}"
                    ));
                }
            }
            return Err(err);
        }
        let wip_error = match &wip {
            Some(sha) => apply_carry(dest, sha, "the branches swapped")
                .err()
                .map(|e| format!("{e:#}")),
            None => None,
        };
        return Ok(MovedOut {
            branch,
            base: base.to_string(),
            created: true,
            wip_error,
        });
    }
    // Put main back the way it was, work included. Only correct while nothing else
    // has moved, which is why it is not called after the worktree exists.
    let undo = |mut err: anyhow::Error| -> anyhow::Error {
        if let Err(back) = switch_branch(main, &branch) {
            return err.context(format!("and main is left on {base}: {back:#}"));
        }
        if let Some(sha) = &wip {
            if let Err(back) = apply_carry(main, sha, "the branches swapped") {
                err = err.context(format!(
                    "and its uncommitted work is still in commit {sha}: {back:#}"
                ));
            }
        }
        err
    };

    if let Err(e) = switch_branch(main, base) {
        let e = e.context(format!("the main checkout could not go back to {base}"));
        // Nothing to switch back — it never left — so only the work needs restoring.
        if let Some(sha) = &wip {
            if let Err(back) = apply_carry(main, sha, "the branches swapped") {
                return Err(e.context(format!(
                    "and its uncommitted work is still in commit {sha}: {back:#}"
                )));
            }
        }
        return Err(e);
    }

    if let Err(e) = worktree_add_existing(main, dest, &branch, None) {
        return Err(undo(
            e.context(format!("no worktree could be cut for {branch}")),
        ));
    }

    let wip_error = match &wip {
        Some(sha) => apply_carry(dest, sha, "the branches swapped")
            .err()
            .map(|e| format!("{e:#}")),
        None => None,
    };
    Ok(MovedOut {
        branch,
        base: base.to_string(),
        created: false,
        wip_error,
    })
}

/// Undo a [`move_branch_out`]: the branch and its uncommitted work go back into
/// main, and the tree cut for them is removed.
///
/// For a move whose session would not start in the new tree: the move is all or
/// nothing, and git and a starting agent cannot share a lock, so the git half is
/// what gets taken back. The work is banked before the tree goes, and put back in
/// the tree if the removal is refused, so a failure here loses nothing.
///
/// A branch that was *created* for the move is deleted again: main never left base,
/// and the branch holds no commit of its own. A handed-over branch goes back into
/// main.
pub fn move_branch_back(main: &Path, dest: &Path, moved: &MovedOut) -> Result<()> {
    let branch = &moved.branch;
    let wip = capture_wip(dest)?;
    // Where the work is, for every error below: a stash commit is unreachable, so an
    // error that does not name it has lost the work as surely as a delete.
    let named = |e: anyhow::Error| match &wip {
        Some(sha) => e.context(format!(
            "the uncommitted work is in commit {sha}, held at {}",
            carry_ref(sha)
        )),
        None => e,
    };
    // Back into the tree it came from, for a failure that leaves the tree standing.
    let restore = |e: anyhow::Error| -> anyhow::Error {
        match &wip {
            Some(sha) => match apply_carry(dest, sha, "the move was being undone") {
                Ok(()) => e,
                Err(back) => e.context(format!(
                    "and its uncommitted work is still in commit {sha}: {back:#}"
                )),
            },
            None => e,
        }
    };

    /* **Main takes the branch back before the tree goes**, so no step that can fail
    comes after the work has left the tree. Detaching the tree is what frees the
    branch for main; a switch that fails then puts the tree back on it, with its
    work, and nothing has moved. It used to remove the tree first, and a switch
    refused after that returned before the work was applied anywhere. */
    if !moved.created {
        if let Err(e) = switch_detach(dest) {
            return Err(restore(
                e.context(format!("{branch} could not be freed from its tree")),
            ));
        }
        if let Err(e) = switch_branch(main, branch) {
            let _ = switch_branch(dest, branch);
            return Err(restore(
                e.context(format!("main could not take {branch} back")),
            ));
        }
    }

    /* `--force`, because the tree holds untracked files the undo cannot bank:
    whatever the repo's worktree hooks made in a tree this daemon cut a moment ago.
    A plain remove refused every undo in a repo whose setup writes a file git does
    not ignore. The tracked work is banked above; the rest is the hooks' output. */
    let at = dest.to_string_lossy().into_owned();
    if let Err(e) = git(main, &["worktree", "remove", "--force", "--force", &at]) {
        let e = e.context(format!("the tree for {branch} could not be removed"));
        // A handed-over branch is in main by now, so its work goes there.
        return Err(if moved.created {
            restore(e)
        } else {
            match &wip {
                Some(sha) => match apply_carry(main, sha, "the move was undone") {
                    Ok(()) => e,
                    Err(back) => named(e.context(format!("{back:#}"))),
                },
                None => e,
            }
        });
    }

    if let Some(sha) = &wip {
        apply_carry(main, sha, "the move was undone").map_err(named)?;
    }
    // Last, because it is the one step that can fail with the work already home: a
    // branch cut for the move and left behind costs a name and nothing else.
    if moved.created {
        branch_delete(main, branch).map_err(|e| {
            e.context(format!(
                "the work is back in main; the empty branch {branch} is left over"
            ))
        })?;
    }
    Ok(())
}

/// `stem`, or the first `stem-N` no branch has taken.
///
/// A worktree cut for work that had no branch is named after the tree, and a tree
/// deleted long ago can leave its branch behind — so the free directory the caller
/// found does not on its own mean the branch is free too.
pub(super) fn free_branch(main: &Path, stem: &str) -> String {
    if !branch_exists(main, stem) {
        return stem.to_string();
    }
    for n in 2..100 {
        let candidate = format!("{stem}-{n}");
        if !branch_exists(main, &candidate) {
            return candidate;
        }
    }
    stem.to_string()
}

/// Detach a tree at its current commit, releasing the branch it held.
pub(super) fn switch_detach(cwd: &Path) -> Result<()> {
    git(cwd, &["switch", "--detach", "-q"]).map(|_| ())
}

/// Untracked paths in a tree, which a swap cannot carry.
///
/// `stash create` banks tracked changes only, so these stay where they are. Named
/// so the caller can say which, rather than leaving you to notice that half your
/// work did not travel.
pub fn untracked_in(cwd: &Path, exclude: Option<&str>) -> Result<Vec<String>> {
    let set = status(cwd, exclude, Untracked::Each)?;
    Ok(set.untracked.iter().map(|f| f.path.clone()).collect())
}

/// What carrying untracked files from one tree to another did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Carried {
    /// Moved, and so what an undo moves back.
    pub moved: Vec<String>,
    /// Not moved because the other tree has a different file at that path. Named
    /// to the person, since neither copy can win on its own.
    pub left: Vec<String>,
}

/// Move untracked files `paths` from `from` to the same place under `to`.
///
/// **Untracked files are the half a branch move did not carry**, because the
/// bank is `git stash create`, which takes tracked changes only. So a session
/// moved into main arrived with its edits and without the files it had created,
/// and its branch was broken there until someone copied them by hand. They move
/// after the branches have, with plain renames: nothing here touches git.
///
/// Three things stay put. A path the other tree already has with the same bytes
/// is a copy worktree setup made (`.worktreeinclude`), so it stays without a word.
/// A path it has with different bytes is a conflict neither side can win, so it
/// stays and is named. And a symlink stays, because the ones in a worktree are
/// the daemon's own, with targets relative to where they are.
pub fn carry_untracked(from: &Path, to: &Path, paths: &[String]) -> Carried {
    let mut out = Carried::default();
    for rel in paths {
        let src = from.join(rel);
        let dst = to.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&src) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if std::fs::symlink_metadata(&dst).is_ok() {
            let same = matches!(
                (std::fs::read(&src), std::fs::read(&dst)),
                (Ok(a), Ok(b)) if a == b
            );
            if !same {
                out.left.push(rel.clone());
            }
            continue;
        }
        if let Some(dir) = dst.parent() {
            if std::fs::create_dir_all(dir).is_err() {
                out.left.push(rel.clone());
                continue;
            }
        }
        // A rename where both trees share a disk, which is every worktree under
        // the checkout; a copy and a remove where they do not.
        let moved = std::fs::rename(&src, &dst).is_ok()
            || (std::fs::copy(&src, &dst).is_ok() && std::fs::remove_file(&src).is_ok());
        if moved {
            out.moved.push(rel.clone());
        } else {
            out.left.push(rel.clone());
        }
    }
    out
}

/// Bank a tree's uncommitted work as a commit object, then clean the tree.
///
/// `stash create` rather than `stash push`, deliberately: it writes the WIP commit
/// and hands back its sha **without touching `refs/stash`**. That stack is shared
/// by every worktree of the repo and other sessions push and pop it concurrently,
/// so a swap that used it could hand someone else's work to the wrong tree.
///
/// `None` means the tree was clean and nothing was touched — including no reset,
/// which is what keeps a clean swap from ever running a destructive command.
///
/// Tracked changes only, staged and unstaged. `stash create` has no
/// `--include-untracked`, so untracked files stay where they are; the caller says
/// so rather than pretending they moved.
///
/// **A ref goes on the work before the reset**, at [`carry_ref`], and comes off
/// only in [`apply_carry`] after a clean apply. Without it the work existed only
/// as a sha in the daemon's memory between the reset and the re-apply — so a crash
/// or an in-app update landing there, or a failure path that returned before the
/// apply, left the edits in an unreachable object nothing named. `bank_wip` was
/// already built this way for the same reason; this is its twin for a carry.
pub(super) fn capture_wip(cwd: &Path) -> Result<Option<String>> {
    let Some(sha) = create_wip(cwd)? else {
        return Ok(None);
    };
    let at = carry_ref(&sha);
    git(cwd, &["update-ref", &at, &sha])
        .with_context(|| format!("holding this tree's work at {at}"))?;
    git(cwd, &["reset", "--hard", "-q"])?;
    Ok(Some(sha))
}

/// Where carried work waits between its capture and its re-apply.
///
/// **Keyed by the WIP commit, not by a workspace**: the carry is plain git and
/// knows trees by path only, and a name derived from a path would need the
/// mangling `wip_ref` already regrets. The commit says which branch it was taken
/// from (`stash create` writes `WIP on <branch>`), which is what the boot report
/// prints. Its own namespace beside `refs/orchd/wip`, because a bank is something
/// a person pressed and owns a strip in the pane, and this is not.
pub fn carry_ref(sha: &str) -> String {
    format!("refs/orchd/carry/{sha}")
}

/// Re-apply carried work, and let go of its ref only once it is back.
///
/// A failed apply — a conflict leaves both sides in the tree as `UU` — keeps the
/// ref and names it, because it is then the one durable record of the work.
pub(super) fn apply_carry(cwd: &Path, sha: &str, what_happened: &str) -> Result<()> {
    let at = carry_ref(sha);
    apply_wip(cwd, sha, what_happened).with_context(|| format!("the work is held at {at}"))?;
    drop_carry(cwd, sha);
    Ok(())
}

/// Forget a carry ref. Best effort: a ref left over after a clean apply costs a
/// boot-time warning about work that is already home, and failing the move for it
/// would report a loss that did not happen.
fn drop_carry(cwd: &Path, sha: &str) {
    let at = carry_ref(sha);
    if let Err(e) = git(cwd, &["update-ref", "-d", &at]) {
        tracing::warn!("the carried work is back, but {at} could not be dropped: {e:#}");
    }
}

/// Every carry ref still standing, as `(ref, subject of the WIP commit)`.
///
/// A ref here means a move captured work and never put it back: the daemon died
/// between the reset and the apply, or the apply failed and said so. One exec for
/// the repo, like `all_banked`.
pub fn all_carried(main: &Path) -> Vec<(String, String)> {
    let Ok(out) = git(
        main,
        &[
            "for-each-ref",
            "--format=%(refname) %(contents:subject)",
            "refs/orchd/carry",
        ],
    ) else {
        return Vec::new();
    };
    out.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|line| {
            let (name, subject) = line.split_once(' ').unwrap_or((line, ""));
            (name.to_string(), subject.to_string())
        })
        .collect()
}

/// The banking half on its own: write the WIP commit and prove it resolves.
///
/// Split out because [`bank_wip`] has to put a **ref** on that object before the
/// reset, and the verify is the line that must not be skipped either way: a
/// `reset --hard` against a sha that does not resolve is the one way any of this
/// destroys the work it exists to carry.
pub(super) fn create_wip(cwd: &Path) -> Result<Option<String>> {
    let sha = git(cwd, &["stash", "create"])?.trim().to_string();
    if sha.is_empty() {
        return Ok(None);
    }
    if !git_ok(cwd, &["cat-file", "-e", &format!("{sha}^{{commit}}")]) {
        bail!("git stash create returned {sha}, which does not resolve — refusing to reset");
    }
    Ok(Some(sha))
}

/// Copy a tree's uncommitted work into another tree, leaving the source as it was.
///
/// The fork's half of the pair. [`capture_wip`] banks and then **resets**, which is
/// right when a branch is leaving and wrong here: a fork is a second place to work,
/// not a move, and the parent must still have its edits when you look back at it.
/// `stash create` alone does exactly that — it writes the commit object and does not
/// touch the working tree — so this is the same banking without the reset.
///
/// Reaching the object from the other tree needs nothing special: worktrees of one
/// repository share `.git/objects`, so the dangling commit `stash create` returns is
/// visible in both.
///
/// `None` means the parent was clean and there was nothing to carry. Tracked changes
/// only, as ever: `stash create` has no `--include-untracked`, so the caller names
/// what stayed behind rather than pretending it travelled.
pub fn copy_wip(from: &Path, to: &Path) -> Result<Option<String>> {
    let sha = git(from, &["stash", "create"])?.trim().to_string();
    if sha.is_empty() {
        return Ok(None);
    }
    // Never apply a sha that does not resolve. Cheap, and the same guard
    // `capture_wip` needs for a much worse reason.
    if !git_ok(from, &["cat-file", "-e", &format!("{sha}^{{commit}}")]) {
        bail!("git stash create returned {sha}, which does not resolve");
    }
    git(to, &["stash", "apply", "--index", &sha]).with_context(|| {
        format!(
            "the fork was cut but the uncommitted work did not re-apply in {}; it is \
             banked in commit {sha} — `git stash apply {sha}` there to recover it",
            to.display()
        )
    })?;
    Ok(Some(sha))
}

/// Re-apply banked work onto whatever this tree now has checked out.
///
/// `what_happened` opens the failure message, because the recovery advice is the
/// same for every caller and the cause is not: a swap and a fork both leave the work
/// in the commit, and the sentence has to say which one you are looking at.
pub(super) fn apply_wip(cwd: &Path, sha: &str, what_happened: &str) -> Result<()> {
    git(cwd, &["stash", "apply", "--index", sha])
        .with_context(|| {
            format!(
                "{what_happened} but the uncommitted work did not re-apply in {}; \
                 it is still in commit {sha} — `git stash apply {sha}` there to recover it",
                cwd.display()
            )
        })
        .map(|_| ())
}
