use anyhow::Result;
use std::path::{Path, PathBuf};

use super::*;

// ---------------------------------------------------------------------------
// Refs
// ---------------------------------------------------------------------------

pub fn current_branch(cwd: &Path) -> Result<String> {
    Ok(git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_string())
}

/// The real `HEAD` file for this workspace, wherever git keeps it.
///
/// Not `<cwd>/.git/HEAD`: in a linked worktree `<cwd>/.git` is a pointer *file*,
/// and the HEAD that a checkout rewrites lives under the common dir at
/// `<main>/.git/worktrees/<id>/HEAD`. `--absolute-git-dir` resolves both — the
/// checkout's `.git` for main, the worktree's admin dir for a worktree — so the
/// HEAD poller watches the file that actually moves.
pub fn head_file(cwd: &Path) -> Result<PathBuf> {
    let dir = git(cwd, &["rev-parse", "--absolute-git-dir"])?;
    Ok(PathBuf::from(dir.trim()).join("HEAD"))
}

pub fn head_sha(cwd: &Path) -> Result<String> {
    Ok(git(cwd, &["rev-parse", "HEAD"])?.trim().to_string())
}

/// Does this branch hold commits its remote does not?
///
/// For when GitHub could not say what the remote head is. `@{upstream}` is whatever
/// the branch tracks; with no tracking branch there is nothing to compare against, so
/// the honest answer is "assume yes" — an unnecessary push is refused by the lease,
/// while a skipped one posts a reply about a commit nobody can see.
pub fn has_unpushed(cwd: &Path, branch: &str) -> bool {
    for range in [
        format!("@{{upstream}}..{branch}"),
        format!("origin/{branch}..{branch}"),
    ] {
        if let Ok(out) = run(cwd, &["rev-list", "--count", &range]) {
            if out.status.success() {
                return String::from_utf8_lossy(&out.stdout).trim() != "0";
            }
        }
    }
    true
}

/// Two-dot against the merge-base *commit*, not the ref, or develop's own
/// commits appear as your deletions (§5).
pub fn merge_base(cwd: &Path, upstream: &str) -> Result<String> {
    Ok(git(cwd, &["merge-base", upstream, "HEAD"])?
        .trim()
        .to_string())
}

/// Repo config from §4.
///
/// **`core.fsmonitor` is cleared, never set.** Linked worktrees share main's config, so
/// one `true` there is a git daemon per worktree, each holding an FSEvents stream, and
/// macOS caps those for the whole machine. What it buys is little: a plain `git status`
/// over 24k files took 36ms with it and 53ms without, both with a warm index.
pub fn configure_repo(main: &Path) -> Result<()> {
    // Both are older than the floor and behave on every git this runs on:
    // `core.untrackedCache` is 2.8, `fetch.writeCommitGraph` is 2.24. Checked on
    // 2.34 rather than assumed — neither spawns anything, neither warns.
    let _ = git(main, &["config", "core.untrackedCache", "true"]);
    let _ = git(main, &["config", "fetch.writeCommitGraph", "true"]);

    // Only the exact value `true`, which older builds wrote here: a path is somebody's
    // own fsmonitor hook and stays. Git exits non-zero when there is nothing to clear.
    let _ = git(
        main,
        &[
            "config",
            "--local",
            "--unset-all",
            "core.fsmonitor",
            "^true$",
        ],
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Whose branch is it
// ---------------------------------------------------------------------------

/// What this checkout knows about where its branches come from: each remote's
/// repository, and which remote each local branch tracks.
///
/// **A branch name is not an identity.** A PR names its head as `owner/repo` plus
/// a ref, and the checkout names its branches by ref alone — so with `origin` as
/// your fork and `upstream` as the base repo, a PR from upstream headed `fix-x`
/// and your fork's own `fix-x` are two branches with one name, and matching on
/// the name alone attached the PR to whichever the checkout happened to have.
/// This is the other half of the identity, read from the config git already keeps:
/// `remote.<r>.url`, and `branch.<b>.remote` with the `branch.<b>.merge` beside it.
#[derive(Debug, Default, Clone)]
pub struct HeadCheck {
    /// `(remote, owner/name)`, lowercased, for each remote whose URL names a
    /// hosted repository. A local path names none and is left out.
    remotes: Vec<(String, String)>,
    /// Local branch → the remote it tracks, and the branch it tracks there.
    tracking: std::collections::HashMap<String, (String, Option<String>)>,
}

impl HeadCheck {
    /// Two config reads for the whole checkout, whatever the number of PRs asked.
    pub fn read(main: &Path) -> HeadCheck {
        let pairs = |pattern: &str| -> Vec<(String, String)> {
            // Exit 1 is "no such key", which is an empty answer and not a failure.
            git(main, &["config", "--get-regexp", pattern])
                .map(|out| {
                    out.lines()
                        .filter_map(|l| l.trim().split_once(' '))
                        .map(|(k, v)| (k.to_string(), v.trim().to_string()))
                        .collect()
                })
                .unwrap_or_default()
        };
        let remotes = pairs(r"^remote\..*\.url$")
            .into_iter()
            .filter_map(|(key, url)| {
                let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
                Some((name.to_string(), repo_of_url(&url)?))
            })
            .collect();
        let merges: std::collections::HashMap<String, String> = pairs(r"^branch\..*\.merge$")
            .into_iter()
            .filter_map(|(key, merge)| {
                let branch = key.strip_prefix("branch.")?.strip_suffix(".merge")?;
                let name = merge.strip_prefix("refs/heads/").unwrap_or(&merge);
                Some((branch.to_string(), name.to_string()))
            })
            .collect();
        let tracking = pairs(r"^branch\..*\.remote$")
            .into_iter()
            .filter_map(|(key, remote)| {
                let branch = key.strip_prefix("branch.")?.strip_suffix(".remote")?;
                Some((branch.to_string(), (remote, merges.get(branch).cloned())))
            })
            .collect();
        HeadCheck { remotes, tracking }
    }

    /// The remotes that carry `head_repo`, `origin` first when it is one of them.
    fn carrying(&self, head_repo: &str) -> Vec<&str> {
        let want = head_repo.to_ascii_lowercase();
        let mut found: Vec<&str> = self
            .remotes
            .iter()
            .filter(|(_, repo)| *repo == want)
            .map(|(name, _)| name.as_str())
            .collect();
        found.sort_by_key(|r| *r != "origin");
        found
    }

    /// Why the local branch `head_ref` is **not** this PR's head, or `None` when it
    /// may stand for it.
    ///
    /// It degrades rather than insists, because a wrong refusal blocks a PR flow
    /// that worked: an unknown head repo, or a checkout none of whose remotes names
    /// a hosted repository (a local-path remote, a host this cannot parse), answers
    /// `None` and the name is matched as it always was. Only two things refuse — a
    /// head repo that none of the remotes carries, and a local branch that tracks
    /// *its own name* on a different remote from the ones that do. A local branch
    /// tracking nothing is taken as the PR's: it is what a branch you made and
    /// pushed without `-u` looks like, and that is the common way to have opened
    /// the PR.
    ///
    /// **Tracking another branch is not a claim about this one.** A branch cut with
    /// `git checkout -b fix-x upstream/develop` tracks `upstream`'s `develop`: it
    /// says where the work started, and the PR from your fork is still its head.
    /// Read as "tracks upstream", that refused the very branch the PR was opened
    /// from (#36486, its head the local tip to the commit).
    pub fn refusal(&self, head_ref: &str, head_repo: Option<&str>) -> Option<String> {
        let head_repo = head_repo?;
        if self.remotes.is_empty() {
            return None;
        }
        let carrying = self.carrying(head_repo);
        if carrying.is_empty() {
            return Some(format!(
                "its head is {head_repo}:{head_ref}, and {head_repo} is none of this \
                 checkout's remotes — the local {head_ref}, if there is one, is a \
                 different branch with the same name. Add {head_repo} as a remote to \
                 work on it here."
            ));
        }
        match self.tracking.get(head_ref) {
            Some((tracks, merge))
                if !carrying.contains(&tracks.as_str())
                    && merge.as_deref().is_none_or(|m| m == head_ref) =>
            {
                Some(format!(
                    "its head is {head_repo}:{head_ref}, and the local {head_ref} tracks \
                     {tracks}, which is a different repository — a branch with the same \
                     name, not this PR's"
                ))
            }
            _ => None,
        }
    }

    /// The remote to fetch `head_repo`'s branch from when the checkout has no local
    /// copy, or `None` to search as before (unknown head, or no hosted remotes).
    pub fn fetch_from(&self, head_repo: Option<&str>) -> Option<String> {
        self.carrying(head_repo?).first().map(|r| r.to_string())
    }
}

/// `owner/name`, lowercased, from a remote URL: `git@host:o/n.git`,
/// `ssh://git@host/o/n`, `https://host/o/n.git`. `None` for a local path, which
/// names a directory and not a hosted repository — and a guess there is the
/// one way this rule could refuse a PR it should not.
pub fn repo_of_url(url: &str) -> Option<String> {
    let url = url.trim();
    let path = if let Some((_, rest)) = url.split_once("://") {
        if url.starts_with("file://") {
            return None;
        }
        rest.split_once('/')?.1
    } else if let Some((host, rest)) = url.split_once(':') {
        // scp-like `[user@]host:path`. A Windows drive (`C:\…`) or a path that
        // merely contains a colon after a slash is not one.
        if host.is_empty() || host.contains('/') || host.len() == 1 {
            return None;
        }
        rest
    } else {
        return None;
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.rsplit('/');
    let name = parts.next().filter(|s| !s.is_empty())?;
    let owner = parts.next().filter(|s| !s.is_empty())?;
    Some(format!("{owner}/{name}").to_ascii_lowercase())
}

/// What a name an agent printed is to git: a commit, or a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    Commit,
    /// A remote-tracking branch, `origin/feature`, split at its remote.
    Remote {
        remote: String,
        branch: String,
    },
    /// A branch of this repo's own.
    Local(String),
}

/// `name` as git knows it in `cwd`, or `None`.
///
/// **A shape check before any git**, because the name is text out of a
/// terminal: a leading `-` would be an option, and only the characters a sha
/// or a plain branch name uses get through. A hex run is a commit only if git
/// has it, so a colour or a hash in prose is not one; anything else is a branch
/// only if it resolves to one, so a tag is not.
pub fn named(cwd: &Path, name: &str) -> Option<Named> {
    let plain = (1..=200).contains(&name.len())
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.contains("..")
        && !name.contains("//")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'));
    if !plain {
        return None;
    }
    if (7..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return git_ok(cwd, &["cat-file", "-e", &format!("{name}^{{commit}}")])
            .then_some(Named::Commit);
    }
    let full = git(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--symbolic-full-name",
            name,
        ],
    )
    .ok()?;
    let full = full.trim();
    if let Some(local) = full.strip_prefix("refs/heads/") {
        return Some(Named::Local(local.to_string()));
    }
    let (remote, branch) = full.strip_prefix("refs/remotes/")?.split_once('/')?;
    Some(Named::Remote {
        remote: remote.to_string(),
        branch: branch.to_string(),
    })
}
