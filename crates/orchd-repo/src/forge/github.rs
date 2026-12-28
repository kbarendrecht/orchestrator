use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use super::model::{Checks, EndedPr, FoundPr, Pr, PrOutcome};
use super::Forge;

/// Where the daemon's GitHub token came from.
///
/// §6 wants a fine-grained PAT with **read scopes only** — `pull_requests`,
/// `checks`, `contents`, `metadata`. The daemon never pushes; `fix-pr` pushes
/// through the agent's own git credentials, so any write scope here is
/// unnecessary blast radius.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub enum TokenSource {
    /// `ORCHD_GITHUB_TOKEN`, injected at daemon start.
    Env,
    /// A `0600` file outside the repo, path from config.
    File,
    /// `gh auth token`. Works out of the box but carries gh's own scopes,
    /// which include write. Surfaced as a warning rather than accepted quietly.
    GhCli,
}

pub struct Token {
    pub value: String,
    pub source: TokenSource,
}

pub fn resolve_token(token_file: Option<&Path>) -> Result<Token> {
    if let Ok(v) = std::env::var("ORCHD_GITHUB_TOKEN") {
        let v = v.trim().to_string();
        if !v.is_empty() {
            return Ok(Token {
                value: v,
                source: TokenSource::Env,
            });
        }
    }
    if let Some(p) = token_file {
        if p.exists() {
            let raw =
                std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
            let v = raw.trim().to_string();
            if !v.is_empty() {
                warn_if_world_readable(p);
                return Ok(Token {
                    value: v,
                    source: TokenSource::File,
                });
            }
        }
    }
    /* **Written for whoever reads it in the PR pane**, which is where this lands.
    It used to say "no ORCHD_GITHUB_TOKEN, no token file, and `gh auth token`
    could not be run: No such file or directory (os error 2)" — a walk through
    the daemon's own ladder, ending in an errno. That is the first thing a new
    install sees, and it names three things the reader has never heard of
    instead of the one command that fixes it. The ladder is still worth knowing,
    so it comes second, in the half a pane can show when it has room. */
    // Bounded like every other subprocess that can reach the network: `gh` does
    // not prompt the way git does, but a keyring or a proxy can still hang it, and
    // this runs on the poll and inside review requests.
    let argv = ["gh", "auth", "token"].map(String::from);
    let out = match orchd_base::proc::run_bounded(Path::new("/"), 15, &argv, "gh auth token") {
        Ok(out) => out,
        Err(e) if orchd_base::proc::not_installed(&e) => bail!(
            "no GitHub credential: `gh` is not on the app's PATH. Install it and run \
             `gh auth login`, or point github_token_file at a token"
        ),
        Err(e) => bail!("no GitHub credential: `gh auth token` could not be run: {e:#}"),
    };
    if !out.status.success() {
        // gh is there and says why, usually "not logged in". Its own words, since
        // they are better than a guess about which of its states this is.
        bail!(
            "no GitHub credential, run `gh auth login`: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if v.is_empty() {
        bail!("no GitHub credential: `gh auth token` returned nothing");
    }
    Ok(Token {
        value: v,
        source: TokenSource::GhCli,
    })
}

/// Shared with `config::resolve_token`: both ladders read a token out of a file
/// that is meant to be `0600`.
#[cfg(unix)]
pub fn warn_if_world_readable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(md) = std::fs::metadata(p) {
        let mode = md.permissions().mode() & 0o077;
        if mode != 0 {
            tracing::warn!("{} is readable by others; chmod 600 it", p.display());
        }
    }
}

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

/// POST a GraphQL query.
///
/// Shelling out to `curl` rather than linking an HTTP+TLS stack keeps the
/// daemon's build free of a C toolchain, which this machine does not have. The
/// token is passed on stdin, never on the command line, so it cannot be read
/// out of the process table.
///
/// Through [`orchd_base::proc::run_bounded_with_input`] like every other subprocess
/// that can reach the network. `--max-time` below bounds the *transfer*, which is
/// not the same as bounding the process: a curl wedged before the transfer starts
/// is outside it. So the Rust deadline sits above curl's own, as a backstop —
/// in the ordinary timeout curl exits first and its message is the one reported.
/// `cwd` is `/` because a network call has no working directory to speak of, the
/// same as [`resolve_token`]'s `gh`.
pub fn graphql(token: &str, query: &str) -> Result<Value> {
    let body = serde_json::json!({ "query": query }).to_string();
    let argv: Vec<String> = [
        "curl",
        "-sS",
        "--fail-with-body",
        // A hung request must not pin a poll thread forever. The review query
        // is one server-side search and the PR poll a handful of requests, so
        // a generous ceiling never bites a healthy call but bounds a stuck one
        // — this is where the old external `review_timeout_seconds` went.
        "--max-time",
        "120",
        "-X",
        "POST",
        "-H",
        "@-",
        "-H",
        "Content-Type: application/json",
        // mergeStateStatus is behind this Accept header.
        "-H",
        "Accept: application/vnd.github.merge-info-preview+json",
        "-H",
        "User-Agent: orchd",
        "--data-binary",
        &body,
        "https://api.github.com/graphql",
    ]
    .map(String::from)
    .into();
    let out = orchd_base::proc::run_bounded_with_input(
        Path::new("/"),
        150,
        &argv,
        "the GitHub API request",
        Some(format!("Authorization: bearer {token}\n").into_bytes()),
        &[],
        None,
    )?;
    if !out.status.success() {
        bail!(
            "github request failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let v: Value = serde_json::from_slice(&out.stdout).context("parsing the GraphQL response")?;
    accept(v)
}

/// A GraphQL answer is not all-or-nothing. GitHub returns `errors` *beside*
/// `data` when one node could not be read (a PR from a repo you lost access to,
/// a deleted comment author) and the rest of the page is good. Failing the whole
/// poll on that made one unreadable PR hide every other one. So: errors with no
/// data is a failure; errors beside data is a warning and the data is used.
fn accept(v: Value) -> Result<Value> {
    if let Some(errors) = v.get("errors") {
        let usable = v.get("data").is_some_and(|d| d.is_object());
        if !usable {
            bail!("github returned errors: {errors}");
        }
        tracing::warn!("github answered with errors beside the data, using the data: {errors}");
    }
    Ok(v)
}

/// The latest published release of `owner/name`, as `(tag, html_url)`.
///
/// A `token`, when present, is sent as a bearer credential: the release repo is
/// private, so an unauthenticated call 404s and the nudge silently never fires.
/// The token is optional because a public release repo needs none, and the
/// caller passes what its ladder happens to resolve.
///
/// Anything short of a clean answer — no network, no `curl`, a repo with no
/// releases (404), unparseable JSON — is `None`, never an error; the update
/// nudge is a nicety and must never be able to break startup.
pub fn latest_release(owner: &str, name: &str, token: Option<&str>) -> Option<(String, String)> {
    let url = format!("https://api.github.com/repos/{owner}/{name}/releases/latest");
    let mut argv: Vec<String> = [
        "curl",
        "-sS",
        "--max-time",
        "10",
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        "User-Agent: orchd",
    ]
    .map(String::from)
    .into();
    // The token rides on stdin, never argv: the same ladder can resolve a
    // `gh auth token` with wider scopes than this read expects, so it must not
    // show in the process table for the life of the curl — the stdin dance
    // graphql() does, for the same reason.
    let token = token.map(str::trim).filter(|t| !t.is_empty());
    if token.is_some() {
        argv.extend(["-H".to_string(), "@-".to_string()]);
    }
    argv.push(url);
    // Bounded above curl's own `--max-time`, for the reason [`graphql`] gives.
    let out = orchd_base::proc::run_bounded_with_input(
        Path::new("/"),
        20,
        &argv,
        "the release check",
        token.map(|t| format!("Authorization: Bearer {t}\n").into_bytes()),
        &[],
        None,
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    let tag = v.get("tag_name")?.as_str()?.to_string();
    let url = v
        .get("html_url")
        .and_then(|u| u.as_str())
        .unwrap_or("")
        .to_string();
    Some((tag, url))
}

// ---------------------------------------------------------------------------
// The GitHub forge
// ---------------------------------------------------------------------------

/// One repo on github.com. Reads go through the curl+PAT transport
/// ([`graphql`]); writes shell `gh`, which carries its own credential — so
/// `token` is the read half only, and a repo can have one without the other.
///
/// Cheap to clone (three `String`s) and holds no borrows, so it can be moved
/// into a `spawn_blocking`: every method here blocks on a subprocess and must
/// not run on the async runtime. Constructed per operation, not held, so a
/// rotated token file is picked up on the next poll.
#[derive(Debug, Clone)]
pub struct GitHubForge {
    owner: String,
    name: String,
    /// Read-path PAT. Empty is allowed to construct — the first read then fails
    /// with GitHub's own auth error, which is the same path a bad token takes.
    token: String,
}

impl GitHubForge {
    pub fn new(
        owner: impl Into<String>,
        name: impl Into<String>,
        token: impl Into<String>,
    ) -> Self {
        GitHubForge {
            owner: owner.into(),
            name: name.into(),
            token: token.into(),
        }
    }

    /// `owner/name` from a git remote. Off the trait because it must run before
    /// an instance exists — it is how the caller learns what repo to build one
    /// for. github.com-specific by nature (URL shapes), which is why it belongs
    /// to the GitHub forge rather than to a generic seam.
    pub fn detect(cwd: &Path, remote: &str) -> Option<(String, String)> {
        repo_from_remote(&remote_url(cwd, remote)?)
    }
}

impl Forge for GitHubForge {
    fn poll_prs(&self) -> Result<(String, Vec<Pr>)> {
        poll(&self.token, &self.owner, &self.name)
    }

    fn pr_outcome(&self, pr: u64) -> Result<Option<EndedPr>> {
        outcome(&self.token, &self.owner, &self.name, pr)
    }

    fn prs_ended_on(&self, head: &str) -> Result<Vec<EndedPr>> {
        ended_on(&self.token, &self.owner, &self.name, head)
    }

    fn search_prs(&self, q: &str) -> Result<Vec<FoundPr>> {
        search(&self.token, &self.owner, &self.name, q)
    }

    fn change_labels(&self, pr: u64, remove: Option<&str>, add: Option<&str>) -> Result<()> {
        let repo = format!("repos/{}/{}", self.owner, self.name);
        if let Some(add) = add {
            gh_api(&[&format!("{repo}/labels/{}", escaped(add))])
                .with_context(|| format!("the label {add}"))?;
            let to = format!("{repo}/issues/{pr}/labels");
            gh_api(&["--method", "POST", &to, "-f", &format!("labels[]={add}")])?;
        }
        if let Some(gone) = remove {
            let at = format!("{repo}/issues/{pr}/labels/{}", escaped(gone));
            match gh_api(&["--method", "DELETE", &at]) {
                // Somebody was first.
                Err(e) if e.to_string().contains("Label does not exist") => {}
                done => done?,
            }
        }
        Ok(())
    }

    /// github.com's blob grammar. The host is a constant rather than carried on
    /// the forge because `repo_from_remote` only recognises github.com remotes
    /// in the first place — an Enterprise host never gets this far, so storing
    /// one here would be dead state pretending to be support.
    ///
    /// Path segments are escaped individually: a `/` in a path is structure and
    /// must stay a separator, while a `#` or `?` in a filename would otherwise
    /// truncate the URL at the fragment or query.
    fn blob_url(&self, r#ref: &str, path: &str) -> String {
        let esc = |s: &str| s.split('/').map(escaped).collect::<Vec<_>>().join("/");
        format!(
            "https://github.com/{}/{}/blob/{}/{}",
            self.owner,
            self.name,
            esc(r#ref),
            esc(path)
        )
    }

    /// The caller hands a sha, which needs no escaping; the route checks it is one.
    fn commit_url(&self, sha: &str) -> String {
        format!(
            "https://github.com/{}/{}/commit/{sha}",
            self.owner, self.name
        )
    }

    fn tree_url(&self, branch: &str) -> String {
        format!(
            "https://github.com/{}/{}/tree/{branch}",
            self.owner, self.name
        )
    }

    /// `/issues/`, which GitHub forwards to `/pull/` when the number is a PR.
    fn issue_url(&self, n: u64) -> String {
        format!("https://github.com/{}/{}/issues/{n}", self.owner, self.name)
    }
}

/// One segment of a URL path.
fn escaped(seg: &str) -> String {
    // Byte-wise, not char-wise: a percent escape encodes UTF-8 bytes, so an
    // accented filename needs one `%XX` per byte and `c as u32` would emit
    // one per codepoint and produce a URL nothing resolves.
    seg.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// One call through `gh`, which writes with your own login: the token of the reads may
/// have read scopes only.
fn gh_api(args: &[&str]) -> Result<()> {
    let argv: Vec<String> = (["gh", "api"].iter().chain(args))
        .map(ToString::to_string)
        .collect();
    let out = orchd_base::proc::run_bounded(Path::new("/"), 30, &argv, "gh api")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

const PAGE: u32 = 50;

fn query_for(owner: &str, name: &str) -> String {
    /* Search filters to your open PRs server-side, which is one query rather
    than paging the whole open set and discarding most of it. **Yours is two
    searches**, because a PR assigned to you is yours too (#54) and the search
    has no OR between two qualifiers. Aliased into one request, and the second
    leaves out what the first already has. */
    format!(
        r#"{{
  viewer {{ login }}
  search(query: "repo:{owner}/{name} is:pr is:open author:@me", type: ISSUE, first: {PAGE}) {{
    {PR_NODES}
  }}
  assigned: search(query: "repo:{owner}/{name} is:pr is:open assignee:@me -author:@me", type: ISSUE, first: {PAGE}) {{
    {PR_NODES}
  }}
}}"#
    )
}

/// What [`query_for`] reads off each PR, once for both searches.
const PR_NODES: &str = r#"nodes {
      ... on PullRequest {
        id
        number
        title
        url
        headRefName
        baseRefName
        isDraft
        labels(first: 20) { nodes { name } }
        body
        mergeable
        mergeStateStatus
        headRepository { nameWithOwner viewerPermission }
        commits(last: 1) { nodes { commit { oid committedDate statusCheckRollup { state } } } }
        latestOpinionatedReviews(first: 20) { nodes { state author { login } submittedAt } }
      }
    }"#;

/// The open PRs you authored or are assigned, plus your own login.
///
/// The query has always asked for `viewer { login }` and thrown it away. It is
/// wanted: the vendored prompts take it as `{{LOGIN}}` to spot threads you
/// already answered and to refuse a branch that is not yours, and getting it
/// from the poll costs nothing over a second `gh api user` call.
pub fn poll(token: &str, owner: &str, name: &str) -> Result<(String, Vec<Pr>)> {
    let v = graphql(token, &query_for(owner, name))?;
    let viewer = v
        .pointer("/data/viewer/login")
        .and_then(|s| s.as_str())
        .unwrap_or_default()
        .to_string();
    let mut nodes = search_nodes(&v);
    if let Some(q) = threads_query(&nodes) {
        attach_threads(&mut nodes, &graphql(token, &q)?);
    }

    let mut prs: Vec<Pr> = Vec::with_capacity(nodes.len());
    for n in &nodes {
        let Some(mut pr) = parse_pr(n, &viewer) else {
            continue;
        };
        // The poll asks for one 50-thread page per PR to keep the fan-out cheap;
        // a PR with more than that comes back a floor (`50+`). Page out the rest
        // for just those PRs — the common case never pays for it — and recount so
        // the number, and "waiting on you", are true rather than a floor.
        if pr.unresolved_capped {
            match all_summary_threads(token, owner, name, pr.number, n) {
                Ok((threads, guard_hit)) => {
                    let (unresolved, awaiting_you) = count_open(&threads, &viewer);
                    pr.unresolved = unresolved;
                    pr.awaiting_you = awaiting_you;
                    pr.unresolved_capped = guard_hit;
                    pr.needs_you =
                        needs_you(awaiting_you, pr.changes_requested, unresolved, n, guard_hit);
                }
                // A floor beats nothing: keep the first page's capped values and
                // try again next poll, same as the detailed fetch's runaway guard.
                Err(e) => tracing::warn!(pr = pr.number, "could not page review threads: {e:#}"),
            }
        }
        prs.push(pr);
    }
    link_stacks(&mut prs);
    Ok((viewer, prs))
}

/// The first page of review threads for every PR the search found, by node id.
///
/// **A second round trip, because GitHub prices a query by the page sizes it
/// declares, not by what comes back.** Inside `search(first: 50)` the threads cost
/// 50 × 50 `comments(last: 1)` per search whether you have one open PR or none:
/// 53 points a poll, measured, and nine checkouts polling every five minutes spent
/// 5,724 of the 5,000 points an hour GitHub gives a user (#59). Asked by id, the
/// cost follows the PRs that exist — the search is 2 points and this one is 1 per
/// two PRs. `None` when the search found nothing, which is then the whole poll.
fn threads_query(nodes: &[Value]) -> Option<String> {
    let ids: Vec<String> = nodes
        .iter()
        .filter_map(|n| n.get("id"))
        .filter(|id| id.is_string())
        .map(|id| id.to_string())
        .collect();
    if ids.is_empty() {
        return None;
    }
    let ids = ids.join(", ");
    Some(format!(
        r#"{{
  nodes(ids: [{ids}]) {{
    ... on PullRequest {{
      id
      reviewThreads(first: {PAGE}) {{
        pageInfo {{ hasNextPage endCursor }}
        {SLIM_THREAD_NODES}
      }}
    }}
  }}
}}"#
    ))
}

/// Put each PR's `reviewThreads` back on its search node, where [`parse_pr`] and
/// the paging read it. A PR missing from the answer keeps no threads, which is
/// what a nulled connection inside the old single query read as too.
fn attach_threads(nodes: &mut [Value], answer: &Value) {
    let found = answer
        .pointer("/data/nodes")
        .and_then(|n| n.as_array())
        .into_iter()
        .flatten();
    for t in found {
        let (Some(id), Some(threads)) = (t.get("id"), t.get("reviewThreads")) else {
            continue;
        };
        if let Some(n) = nodes.iter_mut().find(|n| n.get("id") == Some(id)) {
            n["reviewThreads"] = threads.clone();
        }
    }
}

/// Both searches' PRs, authored first. `-author:@me` already keeps the second
/// from repeating the first; the number check holds that if a PR changes hands
/// between the two halves of one request.
fn search_nodes(v: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for at in ["/data/search/nodes", "/data/assigned/nodes"] {
        for n in v
            .pointer(at)
            .and_then(|n| n.as_array())
            .into_iter()
            .flatten()
        {
            let number = n.get("number").and_then(|x| x.as_u64());
            if number.is_none()
                || !out
                    .iter()
                    .any(|o| o.get("number").and_then(|x| x.as_u64()) == number)
            {
                out.push(n.clone());
            }
        }
    }
    out
}

/// How a PR node from the API ended, or `None` while it is open.
fn outcome_of(n: &Value) -> Option<PrOutcome> {
    match n.get("state").and_then(|s| s.as_str())? {
        "MERGED" => Some(PrOutcome::Merged),
        "CLOSED" => Some(PrOutcome::Closed),
        _ => None,
    }
}

/// What became of one PR: merged, closed, or still open.
///
/// **Issued only when a PR the daemon was tracking stops appearing in the poll**,
/// never per tick — the poll asks for open PRs, so "it is gone" is the only signal
/// there is, and this is the one question that signal cannot answer on its own.
/// One PR, four fields; it costs a request per disappearance.
///
/// `Ok(None)` means GitHub still calls it open, which is the answer when a PR left
/// the search for some other reason — the author changed, or the search itself was
/// briefly wrong. Nothing is recorded in that case, so a flapping search cannot
/// mark a live PR as ended.
pub fn outcome(token: &str, owner: &str, name: &str, pr: u64) -> Result<Option<EndedPr>> {
    let q = format!(
        r#"{{
  repository(owner: "{owner}", name: "{name}") {{
    pullRequest(number: {pr}) {{ number title url headRefName state }}
  }}
}}"#
    );
    let v = graphql(token, &q)?;
    let Some(n) = v.pointer("/data/repository/pullRequest") else {
        return Ok(None);
    };
    // `OPEN`, or a state this build does not know: say nothing rather than
    // guess, and ask again when it disappears again.
    let Some(outcome) = outcome_of(n) else {
        return Ok(None);
    };
    Ok(Some(EndedPr {
        number: n.get("number").and_then(|x| x.as_u64()).unwrap_or(pr),
        title: n
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        url: n
            .get("url")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        head_ref: n
            .get("headRefName")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        outcome,
    }))
}

/// Your merged and closed PRs whose head is `head`, oldest first.
///
/// `headRefName` matches the branch name in any repository, so a fork's PR on a
/// same-named branch comes back too; only the viewer's own are kept, which is the
/// rule the poll's `author:@me` already applies.
pub fn ended_on(token: &str, owner: &str, name: &str, head: &str) -> Result<Vec<EndedPr>> {
    // JSON-encoded, so a quote in a branch name cannot break the document.
    let head_lit = serde_json::Value::String(head.to_string()).to_string();
    let q = format!(
        r#"{{
  viewer {{ login }}
  repository(owner: "{owner}", name: "{name}") {{
    pullRequests(headRefName: {head_lit}, states: [MERGED, CLOSED], first: 20,
                 orderBy: {{ field: CREATED_AT, direction: ASC }}) {{
      nodes {{ number title url headRefName state author {{ login }} }}
    }}
  }}
}}"#
    );
    Ok(parse_ended_on(&graphql(token, &q)?))
}

fn parse_ended_on(v: &Value) -> Vec<EndedPr> {
    let viewer = v
        .pointer("/data/viewer/login")
        .and_then(|x| x.as_str())
        .unwrap_or_default();
    let Some(nodes) = v
        .pointer("/data/repository/pullRequests/nodes")
        .and_then(|x| x.as_array())
    else {
        return Vec::new();
    };
    let text = |n: &Value, k: &str| {
        n.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string()
    };
    nodes
        .iter()
        .filter(|n| n.pointer("/author/login").and_then(|x| x.as_str()) == Some(viewer))
        .filter_map(|n| {
            let outcome = outcome_of(n)?;
            Some(EndedPr {
                number: n.get("number").and_then(|x| x.as_u64())?,
                title: text(n, "title"),
                url: text(n, "url"),
                head_ref: text(n, "headRefName"),
                outcome,
            })
        })
        .collect()
}

/// PRs in any state whose title matches `q`, and the one numbered `q`.
///
/// One request: the search, plus a direct lookup when `q` is a number, because
/// GitHub's search does not match a PR by its number.
pub fn search(token: &str, owner: &str, name: &str, q: &str) -> Result<Vec<FoundPr>> {
    let q = q.trim().trim_start_matches('#');
    // JSON-encoded, so a quote in what was typed cannot break the document.
    let terms = serde_json::Value::String(format!(
        "repo:{owner}/{name} is:pr in:title sort:updated-desc {q}"
    ))
    .to_string();
    // GraphQL's `Int` is 32 bits, and a number past it fails the whole document.
    let by_number = match q.parse::<i32>() {
        Ok(n) if n > 0 => format!(
            r#"repository(owner: "{owner}", name: "{name}") {{
    pullRequest(number: {n}) {{ number title headRefName state }}
  }}"#
        ),
        _ => String::new(),
    };
    let doc = format!(
        r#"{{
  search(query: {terms}, type: ISSUE, first: 10) {{
    nodes {{ ... on PullRequest {{ number title headRefName state }} }}
  }}
  {by_number}
}}"#
    );
    Ok(parse_search(&graphql(token, &doc)?))
}

fn parse_search(v: &Value) -> Vec<FoundPr> {
    let exact = v.pointer("/data/repository/pullRequest").into_iter();
    let found = v
        .pointer("/data/search/nodes")
        .and_then(|n| n.as_array())
        .into_iter()
        .flatten();
    let mut out: Vec<FoundPr> = Vec::new();
    for n in exact.chain(found) {
        let Some(number) = n.get("number").and_then(|x| x.as_u64()) else {
            continue;
        };
        if out.iter().any(|p| p.number == number) {
            continue;
        }
        let text = |k: &str| {
            n.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string()
        };
        out.push(FoundPr {
            number,
            title: text("title"),
            head_ref: text("headRefName"),
            outcome: outcome_of(n),
        });
    }
    out
}

/// Threads come back 100 at a time when a PR's first page was capped. The poll
/// query itself stays at [`PAGE`].
const THREAD_PAGE: u32 = 100;

/// A runaway guard, not a real ceiling: 100 pages is 10,000 threads.
const MAX_THREAD_PAGES: usize = 100;

/// One PR's remaining review-thread pages, with the poll's slim per-thread fields
/// rather than comment bodies. Only issued for a PR the first
/// page reported as capped, so the poll's fan-out over every PR stays one query
/// for the first page of all of them.
fn summary_threads_query(owner: &str, name: &str, pr: u64, after: &str) -> String {
    // JSON-encode the cursor rather than pasting it in quotes, so a stray quote in
    // GitHub's opaque string cannot break the document.
    let after = serde_json::Value::String(after.to_string()).to_string();
    format!(
        r#"{{
  repository(owner: "{owner}", name: "{name}") {{
    pullRequest(number: {pr}) {{
      reviewThreads(first: {THREAD_PAGE}, after: {after}) {{
        pageInfo {{ hasNextPage endCursor }}
        {SLIM_THREAD_NODES}
      }}
    }}
  }}
}}"#
    )
}

/// The per-thread fields the poll reads: enough to count and to tell whose turn a
/// thread is, and no comment bodies. One constant, because it appears in the
/// first page (inside [`threads_query`]) and in every following page
/// ([`summary_threads_query`]), and the two had to be kept identical by hand.
const SLIM_THREAD_NODES: &str = "nodes { isResolved isOutdated \
    comments(last: 1) { nodes { author { login } \
    reactionGroups { content viewerHasReacted } } } }";

/// The `reviewThreads` connection of a **single-PR** read, insisting it is really
/// there rather than letting a null one read as an empty one.
///
/// This is the other half of [`accept`], and the two must be read together.
/// `accept` lets `errors` through beside `data` so one unreadable PR cannot sink
/// a whole poll, and that argument is about a *list*: the poll's search returns
/// many PRs and each degrades on its own. It does not hold here. GraphQL nulls
/// the **nearest nullable ancestor** of a failure, and for a timeout inside a
/// large `reviewThreads` that ancestor is the connection, not the `pullRequest`
/// above it. Pointer-walking a null then yields no nodes *and* no cursor, which
/// the paging loop reads as "that was the last page" — so the poll under-counts
/// what is waiting on you on that PR, and says nothing about why.
///
/// A refusal is the honest answer: the caller retries on the next poll or the
/// next open, and a floor it knows about beats a zero it does not.
fn thread_connection(pull_request: &mut Value, pr: u64) -> Result<&mut Value> {
    match pull_request.get_mut("reviewThreads") {
        Some(c) if c.is_object() => Ok(c),
        Some(_) => bail!(
            "pr {pr}: github nulled the reviewThreads connection, so this answer is not \
             the whole set of threads"
        ),
        None => bail!("pr {pr}: no reviewThreads in the response"),
    }
}

/// The raw thread nodes of one page plus the cursor for the next. Split out so
/// paging is testable without a round trip.
///
/// Takes the page by value so the nodes are moved out rather than cloned; the
/// caller has just parsed it out of the response body and wants nothing else
/// from it.
fn parse_summary_thread_page(mut v: Value, pr: u64) -> Result<(Vec<Value>, Option<String>)> {
    let node = v
        .pointer_mut("/data/repository/pullRequest")
        .filter(|n| n.is_object())
        .with_context(|| format!("no pull request {pr} in the response"))?;
    let root = thread_connection(node, pr)?;
    let next = next_cursor(root);
    let nodes = root
        .get_mut("nodes")
        .and_then(|n| n.as_array_mut())
        .map(std::mem::take)
        .unwrap_or_default();
    Ok((nodes, next))
}

/// Every review-thread node for one capped PR: the first page (already in `node`)
/// plus every following page. The bool is whether the [`MAX_THREAD_PAGES`] runaway
/// guard fired, in which case the count is still a floor.
fn all_summary_threads(
    token: &str,
    owner: &str,
    name: &str,
    pr: u64,
    node: &Value,
) -> Result<(Vec<Value>, bool)> {
    let mut all: Vec<Value> = node
        .pointer("/reviewThreads/nodes")
        .and_then(|n| n.as_array())
        .cloned()
        .unwrap_or_default();
    let cursor = node
        .pointer("/reviewThreads/pageInfo/endCursor")
        .and_then(|c| c.as_str())
        .map(|c| c.to_string());

    // The first page is already in hand, so there is only something to fetch when
    // it left a cursor behind.
    let capped = page_threads(
        token,
        pr,
        cursor,
        |after| summary_threads_query(owner, name, pr, after),
        |v| parse_summary_thread_page(v, pr),
        |nodes| all.extend(nodes),
    )?;
    Ok((all, capped))
}

/// Follow `reviewThreads` cursors from `next` until the last page or the runaway
/// guard.
///
/// The caller holds its own first page before it gets here — the poll's came with
/// the PR — so `next` is a plain cursor and `None` simply means there is nothing
/// more to fetch, and [`MAX_THREAD_PAGES`] counts pages *after* the first.
///
/// Each fetched page goes to `on_page`, and the return says whether the guard
/// fired, in which case what was gathered is a floor rather than the whole. Generic
/// over the page because it once served two fetches; the poll's slim pages are the
/// one left.
fn page_threads<T>(
    token: &str,
    pr: u64,
    mut next: Option<String>,
    query: impl Fn(&str) -> String,
    parse: impl Fn(Value) -> Result<(T, Option<String>)>,
    mut on_page: impl FnMut(T),
) -> Result<bool> {
    for _ in 0..MAX_THREAD_PAGES {
        let Some(cursor) = next.take() else {
            return Ok(false);
        };
        let (page, after) = parse(graphql(token, &query(&cursor))?)?;
        on_page(page);
        next = after;
    }
    // Fell off the guard. Returning what we have beats erroring: a partial list
    // is still worth triaging, and the caller cannot fix a 10,000-thread PR.
    tracing::warn!("pr {pr}: stopped paging review threads at {MAX_THREAD_PAGES} pages");
    Ok(true)
}

/// Does this repository permission let you push?
///
/// GitHub's `RepositoryPermission`: `ADMIN`, `MAINTAIN`, `WRITE`, `TRIAGE`,
/// `READ`. Only the first three carry write access — `TRIAGE` manages issues and
/// `READ` is read — and an unrecognised value is *not* push access, because a new
/// tier arriving must not silently authorise a force-push.
fn may_push(permission: &str) -> bool {
    matches!(permission, "ADMIN" | "MAINTAIN" | "WRITE")
}

/// Whether a thread's last word is yours, one way or another.
///
/// The rule itself is [`crate::forge::model::answered`], shared with
/// `Thread::is_answerable`; this is only the part that knows where the two facts
/// live in the poll's own JSON. The summary query asks for one comment, newest
/// first, so `nodes/0` is the last word.
fn acknowledged(thread: &Value, viewer: &str) -> bool {
    let Some(last) = thread.pointer("/comments/nodes/0") else {
        // No comments at all is not a thread anybody is waiting on.
        return true;
    };
    let author = last
        .pointer("/author/login")
        .and_then(|l| l.as_str())
        .unwrap_or("ghost");
    crate::forge::model::answered(author, viewer_thumbed(last), viewer)
}

/// Did you 👍 this comment? Read out of a `reactionGroups` selection.
///
/// Its own function so the poll's reading of a 👍 stays one rule, beside
/// [`crate::forge::model::answered`] which judges it.
fn viewer_thumbed(comment: &Value) -> bool {
    comment
        .get("reactionGroups")
        .and_then(|g| g.as_array())
        .map(|groups| {
            groups.iter().any(|g| {
                g.get("content").and_then(|c| c.as_str()) == Some("THUMBS_UP")
                    && g.get("viewerHasReacted").and_then(|b| b.as_bool()) == Some(true)
            })
        })
        .unwrap_or(false)
}

/// Count open threads and, of those, the ones still waiting on you.
///
/// An outdated thread is about code that no longer exists, so it does not *nag*:
/// it is dropped here and nowhere else. `Thread::is_answerable` keeps it, because
/// the point can still stand and the flow can still answer it — the two are
/// answering different questions, and this is the pair to the note there. What
/// they must never disagree on is the last word, which is why both go through
/// `model::answered`.
///
/// And closing a thread is the reviewer's button, so "unresolved" is
/// not the same question as "waiting on you" — answer every thread and the count
/// does not move. What moves is who spoke last, and whether you acknowledged them:
/// `/resolve` replies where there is something to say and leaves a 👍 where there
/// is not, so both count as handled.
///
/// Shared between the first page (`parse_pr`) and the paged recount of a capped
/// PR (`poll`), so the two can never disagree on what "unresolved" means.
fn count_open(threads: &[Value], viewer: &str) -> (u32, u32) {
    let open: Vec<&Value> = threads
        .iter()
        .filter(|t| {
            t.get("isResolved").and_then(|b| b.as_bool()) == Some(false)
                && t.get("isOutdated").and_then(|b| b.as_bool()) != Some(true)
        })
        .collect();
    let unresolved = open.len() as u32;
    let awaiting_you = open.iter().filter(|t| !acknowledged(t, viewer)).count() as u32;
    (unresolved, awaiting_you)
}

/// Whether you already answered a change request with code.
///
/// "Changes requested" is not the same question as "waiting on you". GitHub keeps
/// the review listed until the reviewer comes back and re-reads, so a PR you have
/// pushed a fix to still reports one — and the rail kept the ball amber for work
/// that was done, with the next move squarely on the reviewer.
///
/// Pushing is the answer available when the objection lives in the review body,
/// where there is no thread to reply to and nothing to 👍. It is also what
/// outdates the threads there *were*, which is how a PR whose comments you all
/// handled arrives here looking like a PR that never had any.
///
/// Timestamps are GitHub's ISO-8601 in UTC, so they order lexicographically and
/// nothing has to parse a date. Either one missing is no opinion, which leaves
/// the answer where it was.
/// Whether the PR waits on you. Decided once, for the first page and for the
/// recount a capped PR pays for, because the recount takes exactly the PRs a fix
/// applied to `parse_pr` alone would miss.
fn needs_you(
    awaiting_you: u32,
    changes_requested: bool,
    unresolved: u32,
    n: &Value,
    capped: bool,
) -> bool {
    awaiting_you > 0 || (changes_requested && unresolved == 0 && !answered_by_pushing(n)) || capped
}

fn answered_by_pushing(n: &Value) -> bool {
    let pushed = n
        .pointer("/commits/nodes/0/commit/committedDate")
        .and_then(|d| d.as_str());
    let asked = change_requests(n)
        .filter_map(|v| v.get("submittedAt").and_then(|d| d.as_str()))
        .max();
    match (pushed, asked) {
        (Some(pushed), Some(asked)) => pushed > asked,
        _ => false,
    }
}

/// The reviews still standing as a change request: each reviewer's latest
/// verdict, and only where that verdict is one.
///
/// It used to be `reviews(states: CHANGES_REQUESTED)`, which is every change
/// request ever left, so a reviewer who asked for changes and then approved kept
/// the PR amber with nothing on it to answer. `latestOpinionatedReviews` is one
/// per reviewer and skips plain comments, which do not lift a request either.
fn change_requests(n: &Value) -> impl Iterator<Item = &Value> {
    n.pointer("/latestOpinionatedReviews/nodes")
        .and_then(|r| r.as_array())
        .into_iter()
        .flatten()
        .filter(|v| v.get("state").and_then(|s| s.as_str()) == Some("CHANGES_REQUESTED"))
}

fn parse_pr(n: &Value, viewer: &str) -> Option<Pr> {
    let number = n.get("number")?.as_u64()?;

    // The rollup hangs off the head commit, not off the PR (§6).
    let checks = checks_from(
        n.pointer("/commits/nodes/0/commit/statusCheckRollup/state")
            .and_then(|s| s.as_str()),
    );

    let threads = n
        .pointer("/reviewThreads/nodes")
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();
    let (unresolved, awaiting_you) = count_open(&threads, viewer);
    let capped = n
        .pointer("/reviewThreads/pageInfo/hasNextPage")
        .and_then(|b| b.as_bool())
        .unwrap_or(false);

    let changes_requested = change_requests(n).next().is_some();

    Some(Pr {
        number,
        title: n.get("title")?.as_str()?.to_string(),
        url: n
            .get("url")
            .and_then(|u| u.as_str())
            .unwrap_or_default()
            .to_string(),
        head_ref: n.get("headRefName")?.as_str()?.to_string(),
        head_repo: n
            .pointer("/headRepository/nameWithOwner")
            .and_then(|s| s.as_str())
            .map(|s| s.to_string()),
        head_pushable: n
            .pointer("/headRepository/viewerPermission")
            .and_then(|s| s.as_str())
            .map(may_push),
        /* **Empty, not `"develop"`.** It defaulted to one repo's base branch, so a
        response that omits `baseRefName` made every PR claim a branch that may not
        exist anywhere — and the review header then printed "conflicts with develop"
        on a repo whose base is `main`, which is the sentence that default was
        supposed to have stopped. Empty is the honest answer and every reader
        already has a fallback for it: the SPA says "its base", and
        `spawn::rebase_target` falls through to the configured `upstream_ref`. */
        base_ref: n
            .get("baseRefName")
            .and_then(|s| s.as_str())
            .unwrap_or_default()
            .to_string(),
        is_draft: n.get("isDraft").and_then(|b| b.as_bool()).unwrap_or(false),
        mergeable: n
            .get("mergeable")
            .and_then(|s| s.as_str())
            .unwrap_or("UNKNOWN")
            .to_string(),
        merge_state: n
            .get("mergeStateStatus")
            .and_then(|s| s.as_str())
            .unwrap_or("UNKNOWN")
            .to_string(),
        checks,
        head_sha: n
            .pointer("/commits/nodes/0/commit/oid")
            .and_then(|s| s.as_str())
            .map(|s| s.to_string()),
        unresolved,
        unresolved_capped: capped,
        awaiting_you,
        changes_requested,
        needs_you: needs_you(awaiting_you, changes_requested, unresolved, n, capped),
        children: Vec::new(),
        labels: label_names(n),
        mentions: mentions(n),
    })
}

/// How many PRs of a description are kept, and how much of the text before each.
const MENTIONS: usize = 30;
const BEFORE: usize = 100;

/// The PRs of this repo a PR node's description names, as `#12` or by URL, with the text
/// before each on its line. The marks of a link are not part of that text.
fn mentions(n: &Value) -> Vec<(String, u64)> {
    let text = |key: &str| n.get(key).and_then(Value::as_str).unwrap_or_default();
    let url = text("url");
    // `https://github.com/acme/monorepo/pull/`, for a PR and not for a commit in it.
    let own = url.rfind('/').and_then(|i| url.get(..=i)).unwrap_or("#");
    let mut out = Vec::new();
    for line in text("body").lines() {
        let mut at: Vec<(usize, usize)> = [own, "#"]
            .iter()
            .flat_map(|mark| line.match_indices(mark).map(|(i, m)| (i, i + m.len())))
            .collect();
        at.sort_unstable();
        at.dedup();
        for (start, end) in at {
            let before = line.get(..start).unwrap_or_default();
            let rest = line.get(end..).unwrap_or_default();
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            // `other/repo#12` is somebody else's, and so is an anchor in a URL.
            if before.ends_with(|c: char| c.is_alphanumeric() || c == '/') {
                continue;
            }
            let Some(number) = rest.get(..digits).and_then(|d| d.parse().ok()) else {
                continue;
            };
            let before =
                before.trim_end_matches(|c: char| c.is_whitespace() || "[(<*_".contains(c));
            let skip = before.chars().count().saturating_sub(BEFORE);
            out.push((before.chars().skip(skip).collect(), number));
        }
    }
    out.truncate(MENTIONS);
    out
}

/// The label names on a PR node, as GitHub spells them.
pub(crate) fn label_names(n: &Value) -> Vec<String> {
    n.pointer("/labels/nodes")
        .and_then(Value::as_array)
        .map(|ls| {
            ls.iter()
                .filter_map(|l| l.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// GitHub's status-check rollup enum → our four states. Shared by the PR poll
/// and the review queue so the two never disagree on what "failing" means.
fn checks_from(state: Option<&str>) -> Checks {
    match state {
        Some("SUCCESS") => Checks::Passing,
        Some("FAILURE") | Some("ERROR") => Checks::Failing,
        Some("PENDING") | Some("EXPECTED") => Checks::Pending,
        _ => Checks::Unknown,
    }
}

/// The next page's cursor, or `None` when this was the last page. A
/// `hasNextPage` with a null cursor would re-request the same page forever, so
/// the cursor is what decides. Shared by both coverage walks.
fn next_cursor(root: &Value) -> Option<String> {
    if root
        .pointer("/pageInfo/hasNextPage")
        .and_then(|b| b.as_bool())
        != Some(true)
    {
        return None;
    }
    root.pointer("/pageInfo/endCursor")
        .and_then(|c| c.as_str())
        .map(String::from)
}

/// PR B is stacked on A when `B.baseRefName == A.headRefName` (§6).
fn link_stacks(prs: &mut [Pr]) {
    let by_head: HashMap<String, u64> =
        prs.iter().map(|p| (p.head_ref.clone(), p.number)).collect();
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    for p in prs.iter() {
        if let Some(parent) = by_head.get(&p.base_ref) {
            children.entry(*parent).or_default().push(p.number);
        }
    }
    for p in prs.iter_mut() {
        if let Some(c) = children.remove(&p.number) {
            p.children = c;
        }
    }
}

/// The repository a checkout's forge answers for, as `owner/name`.
///
/// **One owner for the ladder, because three readers of it disagreed.** The rule is
/// two lines — a configured `repo` wins, otherwise the upstream remote — and it was
/// written out at three call sites (`resolve_repo`, `api::repo_of`, and `Repos` in
/// the snapshot) which each got it slightly differently: one bailed to `None` on a
/// malformed `repo`, one fell through to the remote, one did not validate at all.
/// The SPA then began hiding two panes on the snapshot's answer while the pollers
/// used another, so a `"repo": "monorepo"` drew a PR pane over a repository nothing
/// would ever fetch.
///
/// **A configured `repo` is final**, valid or not: it is a thing somebody typed, and
/// quietly using a different repository than the one they named is worse than
/// answering `None` and saying the pane is off.
pub fn upstream_repo(
    main_checkout: &std::path::Path,
    upstream_remote: &str,
    repo: Option<&str>,
) -> Option<(String, String)> {
    if let Some(r) = repo {
        let (o, n) = r.split_once('/')?;
        /* **Exactly two non-empty segments, and nothing that belongs to a URL.** A
        pasted `https://github.com/acme/mono` splits into two non-empty halves and
        would otherwise pass as the owner `https:` — the test below is what found
        that. `owner/name` is the whole grammar; anything else is a typo, and a typo
        answers `None` rather than quietly becoming the remote's repository. */
        let ok = !o.is_empty()
            && !n.is_empty()
            && !n.contains('/')
            && !r.contains(':')
            && !r.contains(char::is_whitespace);
        return ok.then(|| (o.to_string(), n.to_string()));
    }
    let url = remote_url(main_checkout, upstream_remote)?;
    repo_from_remote(&url)
}

/// Read `owner/name` out of a git remote URL, ssh or https.
pub fn repo_from_remote(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("git@github.com:")
        .or_else(|| url.strip_prefix("https://github.com/"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (owner, name) = rest.split_once('/')?;
    if owner.is_empty() || name.is_empty() {
        return None;
    }
    Some((owner.to_string(), name.to_string()))
}

pub fn remote_url(cwd: &Path, remote: &str) -> Option<String> {
    let out = Command::new("git")
        .args(["remote", "get-url", remote])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The number lookup leads, a search hit repeating it is dropped, and a node
    /// that is not a PR (the search's `... on` leaves an empty object) is skipped.
    #[test]
    fn a_pr_search_puts_the_numbered_one_first_and_says_how_each_ended() {
        let v = serde_json::json!({ "data": {
            "repository": { "pullRequest":
                { "number": 7, "title": "seven", "headRefName": "b7", "state": "MERGED" } },
            "search": { "nodes": [
                { "number": 9, "title": "nine", "headRefName": "b9", "state": "OPEN" },
                {},
                { "number": 7, "title": "seven", "headRefName": "b7", "state": "MERGED" },
                { "number": 3, "title": "three", "headRefName": "b3", "state": "CLOSED" },
            ] },
        } });
        let got: Vec<_> = parse_search(&v)
            .into_iter()
            .map(|p| (p.number, p.outcome))
            .collect();
        assert_eq!(
            got,
            vec![
                (7, Some(PrOutcome::Merged)),
                (9, None),
                (3, Some(PrOutcome::Closed)),
            ]
        );
    }

    /// A configured `repo` is final, and a malformed one is `None` rather than the
    /// remote.
    ///
    /// **Three functions used to answer this and they disagreed.** The arm that
    /// mattered was a `repo` with no slash: one reader bailed to `None`, another
    /// fell through to the git remote — so the pollers fetched nothing while the
    /// snapshot named a repository, and the SPA, which hides two panes on that
    /// field, drew them over a repo nothing would ever fetch.
    #[test]
    fn a_configured_repo_is_final_whether_or_not_it_parses() {
        let nowhere = std::path::Path::new("/nonexistent-orchd-checkout");
        let of = |r: Option<&str>| upstream_repo(nowhere, "upstream", r);

        assert_eq!(
            of(Some("acme/mono")),
            Some(("acme".into(), "mono".into())),
            "a well-formed pin is the answer"
        );
        // Every shape somebody actually types wrong. None of them may fall through:
        // the remote would be a *different* repository than the one they named.
        for bad in [
            "monorepo",
            "",
            "/name",
            "owner/",
            "https://github.com/acme/mono",
            "git@github.com:acme/mono.git",
            "acme/mono/extra",
            "acme / mono",
        ] {
            assert_eq!(of(Some(bad)), None, "`{bad}` must not resolve to anything");
        }
        // With nothing pinned it is the remote's answer, and this path has none.
        assert_eq!(of(None), None);
    }

    /// One unreadable node must not hide the rest of the poll. GitHub answers
    /// with `errors` beside `data` for exactly that, and it used to fail whole.
    #[test]
    fn errors_beside_data_are_a_warning_and_alone_are_a_failure() {
        let partial = serde_json::json!({
            "data": { "search": { "nodes": [ {"number": 1} ] } },
            "errors": [ { "message": "Could not resolve to a node" } ]
        });
        assert!(accept(partial.clone()).unwrap()["data"]["search"].is_object());
        let dead = serde_json::json!({ "data": null, "errors": [ { "message": "bad token" } ] });
        assert!(accept(dead).is_err());
        let absent = serde_json::json!({ "errors": [ { "message": "bad token" } ] });
        assert!(accept(absent).is_err());
        let clean = serde_json::json!({ "data": { "x": 1 } });
        assert_eq!(accept(clean.clone()).unwrap(), clean);
    }

    #[test]
    fn reads_owner_and_name_from_either_remote_form() {
        assert_eq!(
            repo_from_remote("git@github.com:acme/monorepo.git"),
            Some(("acme".into(), "monorepo".into()))
        );
        assert_eq!(
            repo_from_remote("https://github.com/acme/monorepo"),
            Some(("acme".into(), "monorepo".into()))
        );
        assert_eq!(repo_from_remote("git@gitlab.com:x/y.git"), None);
    }

    /// The three tiers that carry write, and nothing else.
    ///
    /// An unrecognised value is deliberately *not* push access: this authorises a
    /// force-pushing run, and a permission tier GitHub adds later must fail the
    /// guard closed rather than be waved through by a catch-all.
    #[test]
    fn only_the_write_permissions_let_a_fix_run_push() {
        for yes in ["ADMIN", "MAINTAIN", "WRITE"] {
            assert!(may_push(yes), "{yes} can push");
        }
        for no in ["TRIAGE", "READ", "NONE", "", "write", "SOMETHING_NEW"] {
            assert!(!may_push(no), "{no} must not authorise a force-push");
        }
    }

    /// The head repo and its permission come off the PR, and both may be absent —
    /// a deleted fork answers `headRepository: null`, which must read as "unknown"
    /// rather than as anything the guard can act on.
    #[test]
    fn a_prs_head_repo_and_push_right_are_read_or_left_unknown() {
        let with = serde_json::json!({
            "number": 7, "title": "t", "url": "u", "headRefName": "feature/x",
            "headRepository": { "nameWithOwner": "acme/monorepo", "viewerPermission": "WRITE" },
            "baseRefName": "develop", "isDraft": false,
            "labels": { "nodes": [{ "name": "bugfix" }] },
            "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "reviewThreads": { "pageInfo": { "hasNextPage": false }, "nodes": [] },
        });
        let pr = parse_pr(&with, "me").expect("parsed");
        assert_eq!(pr.labels, ["bugfix"]);
        assert!(pr.mentions.is_empty());
        assert_eq!(pr.head_repo.as_deref(), Some("acme/monorepo"));
        assert_eq!(pr.head_pushable, Some(true));

        let mut without = with.clone();
        without["headRepository"] = serde_json::Value::Null;
        let pr = parse_pr(&without, "me").expect("parsed");
        assert_eq!(pr.head_repo, None);
        assert_eq!(pr.head_pushable, None, "absent is unknown, not `false`");
    }

    #[test]
    fn a_description_names_the_prs_of_its_own_repo() {
        let named = |body: &str| {
            mentions(&serde_json::json!({
                "url": "https://github.com/acme/monorepo/pull/9", "body": body,
            }))
        };
        let of = |t: &str, n: u64| (t.to_string(), n);
        assert_eq!(
            named(
                "Fixes a thing\n\nSlipstream of https://github.com/acme/monorepo/pull/7, review \
                 [only these](https://github.com/acme/monorepo/pull/9/files/a..b)"
            ),
            [
                of("Slipstream of", 7),
                of(
                    "Slipstream of https://github.com/acme/monorepo/pull/7, review [only these]",
                    9
                )
            ]
        );
        assert_eq!(named("Built on [#12](x)"), [of("Built on", 12)]);
        assert_eq!(
            named("other/repo#12, https://github.com/other/repo/pull/3, #x and see x#4"),
            []
        );
    }

    #[test]
    fn ended_on_keeps_only_your_own_ended_prs() {
        let v: Value = serde_json::from_str(
            r#"{"data":{"viewer":{"login":"me"},"repository":{"pullRequests":{"nodes":[
              {"number":3,"title":"mine","url":"u3","headRefName":"b","state":"MERGED","author":{"login":"me"}},
              {"number":4,"title":"a fork's","url":"u4","headRefName":"b","state":"CLOSED","author":{"login":"other"}},
              {"number":5,"title":"odd","url":"u5","headRefName":"b","state":"OPEN","author":{"login":"me"}}
            ]}}}}"#,
        )
        .unwrap();
        let got = parse_ended_on(&v);
        assert_eq!(
            got.len(),
            1,
            "another author's and an open one are left out"
        );
        assert_eq!(got[0].number, 3);
        assert_eq!(got[0].outcome, PrOutcome::Merged);
    }

    #[test]
    fn commit_url_names_the_repo_and_the_sha() {
        let f = GitHubForge::new("acme", "monorepo", "t");
        assert_eq!(
            f.commit_url("abc123"),
            "https://github.com/acme/monorepo/commit/abc123"
        );
    }

    #[test]
    fn blob_url_keeps_separators_and_escapes_the_rest() {
        let f = GitHubForge::new("acme", "monorepo", "t");
        assert_eq!(
            f.blob_url("abc123", "src/forge/github.rs"),
            "https://github.com/acme/monorepo/blob/abc123/src/forge/github.rs"
        );
        // A slash is structure and stays one; a space and a `#` would otherwise
        // break the URL or truncate it at the fragment.
        assert_eq!(
            f.blob_url("worktree-a", "a dir/b#c.txt"),
            "https://github.com/acme/monorepo/blob/worktree-a/a%20dir/b%23c.txt"
        );
        // Non-ASCII is one escape per UTF-8 byte, not per codepoint.
        assert_eq!(
            f.blob_url("main", "café.rs"),
            "https://github.com/acme/monorepo/blob/main/caf%C3%A9.rs"
        );
    }

    fn node(json: &str) -> Value {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn outdated_threads_do_not_count_as_unresolved() {
        // An outdated thread is about code that no longer exists, so it must
        // not gate /resolve.
        let n = node(
            r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop",
                "reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[
                  {"isResolved":false,"isOutdated":true},
                  {"isResolved":false,"isOutdated":false},
                  {"isResolved":true,"isOutdated":false}]}}"#,
        );
        let pr = parse_pr(&n, "me").unwrap();
        assert_eq!(pr.unresolved, 1);
        assert!(!pr.unresolved_capped);
    }

    #[test]
    fn a_thread_you_answered_is_not_waiting_on_you() {
        // The whole point: closing a thread is the reviewer's button, so a PR
        // whose every thread has your reply or your 👍 is their turn, not yours.
        let n = node(
            r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop",
                "latestOpinionatedReviews":{"nodes":[{"state":"CHANGES_REQUESTED","author":{"login":"them"}}]},
                "reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[
                  {"isResolved":false,"isOutdated":false,"comments":{"nodes":[
                    {"author":{"login":"me"},"reactionGroups":[]}]}},
                  {"isResolved":false,"isOutdated":false,"comments":{"nodes":[
                    {"author":{"login":"them"},
                     "reactionGroups":[{"content":"THUMBS_UP","viewerHasReacted":true}]}]}}]}}"#,
        );
        let pr = parse_pr(&n, "me").unwrap();
        assert_eq!(pr.unresolved, 2, "GitHub still calls both unresolved");
        assert_eq!(pr.awaiting_you, 0, "one you answered, one you thumbed");
        assert!(
            !pr.needs_you,
            "changes-requested must not outvote threads that are all handled"
        );
    }

    #[test]
    fn a_reviewer_who_spoke_last_is_waiting_on_you() {
        let n = node(
            r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop",
                "reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[
                  {"isResolved":false,"isOutdated":false,"comments":{"nodes":[
                    {"author":{"login":"them"},"reactionGroups":[]}]}}]}}"#,
        );
        let pr = parse_pr(&n, "me").unwrap();
        assert_eq!(pr.awaiting_you, 1);
        assert!(pr.needs_you);
    }

    #[test]
    fn changes_requested_with_nothing_to_answer_still_needs_you() {
        // The objection lives in the review body, so there is no thread to
        // answer and no 👍 to leave; it would otherwise vanish from the rail.
        let n = node(
            r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop",
                "latestOpinionatedReviews":{"nodes":[{"state":"CHANGES_REQUESTED","author":{"login":"them"}}]},
                "reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[]}}"#,
        );
        let pr = parse_pr(&n, "me").unwrap();
        assert!(pr.changes_requested);
        assert!(pr.needs_you);
    }

    /// PR 10002: two threads answered with a 👍 and a push, which outdated both.
    /// The change request is still listed, so the rail kept saying "you" for work
    /// that was waiting on the reviewer.
    #[test]
    fn a_change_request_you_pushed_a_fix_for_is_not_waiting_on_you() {
        let n = node(
            r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop",
                "commits":{"nodes":[{"commit":{"oid":"abc","committedDate":"2026-08-21T09:00:00Z"}}]},
                "latestOpinionatedReviews":{"nodes":[{"state":"CHANGES_REQUESTED","author":{"login":"them"},"submittedAt":"2026-08-20T12:00:00Z"}]},
                "reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[
                  {"isResolved":false,"isOutdated":true,"comments":{"nodes":[
                    {"author":{"login":"them"},"reactionGroups":[
                      {"content":"THUMBS_UP","viewerHasReacted":true}]}]}}]}}"#,
        );
        let pr = parse_pr(&n, "me").unwrap();
        assert!(pr.changes_requested, "the review is still on the PR");
        assert!(!pr.needs_you, "but the next move is the reviewer's");
    }

    /// A reviewer who asked for changes and then approved has nothing standing.
    #[test]
    fn a_change_request_the_same_reviewer_approved_is_gone() {
        let n = node(
            r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop",
                "latestOpinionatedReviews":{"nodes":[{"state":"APPROVED","author":{"login":"them"},"submittedAt":"2026-10-05T14:10:59Z"}]},
                "reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[]}}"#,
        );
        let pr = parse_pr(&n, "me").unwrap();
        assert!(!pr.changes_requested);
        assert!(!pr.needs_you);
    }

    /// The other order: they read the push and asked again.
    #[test]
    fn a_change_request_newer_than_your_push_is_still_yours() {
        let n = node(
            r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop",
                "commits":{"nodes":[{"commit":{"oid":"abc","committedDate":"2026-08-20T12:00:00Z"}}]},
                "latestOpinionatedReviews":{"nodes":[{"state":"CHANGES_REQUESTED","author":{"login":"them"},"submittedAt":"2026-08-21T09:00:00Z"}]},
                "reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[]}}"#,
        );
        assert!(parse_pr(&n, "me").unwrap().needs_you);
    }

    #[test]
    fn a_capped_thread_page_is_flagged() {
        let n = node(
            r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop",
                "reviewThreads":{"pageInfo":{"hasNextPage":true},"nodes":[]}}"#,
        );
        assert!(parse_pr(&n, "me").unwrap().unresolved_capped);
    }

    // -- summary paging (poll past 50) -------------------------------------

    /// One page of the slim summary query, shaped like `summary_threads_query`.
    fn summary_page(nodes: &str, next: Option<&str>) -> Value {
        let page_info = match next {
            Some(c) => format!(r#"{{"hasNextPage":true,"endCursor":"{c}"}}"#),
            None => r#"{"hasNextPage":false,"endCursor":null}"#.to_string(),
        };
        node(&format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{
                "reviewThreads":{{"pageInfo":{page_info},"nodes":[{nodes}]}}}}}}}}}}"#
        ))
    }

    #[test]
    fn a_summary_page_yields_its_nodes_and_the_next_cursor() {
        let v = summary_page(
            r#"{"isResolved":false,"isOutdated":false,
                "comments":{"nodes":[{"author":{"login":"them"},"reactionGroups":[]}]}}"#,
            Some("Y3Vy"),
        );
        let (nodes, next) = parse_summary_thread_page(v, 10001).unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(next.as_deref(), Some("Y3Vy"));
        // The nodes carry exactly what `count_open` reads.
        let (unresolved, awaiting) = count_open(&nodes, "me");
        assert_eq!((unresolved, awaiting), (1, 1));
    }

    #[test]
    fn a_summary_next_page_without_a_cursor_stops_rather_than_looping() {
        // hasNextPage with a null endCursor would re-request the same page; the
        // cursor, not the flag, is what continues the loop.
        let v = node(
            r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{
                "pageInfo":{"hasNextPage":true,"endCursor":null},"nodes":[]}}}}}"#,
        );
        assert_eq!(parse_summary_thread_page(v, 10001).unwrap().1, None);
    }

    #[test]
    fn a_missing_pull_request_in_a_summary_page_is_an_error() {
        let v = node(r#"{"data":{"repository":{"pullRequest":null}}}"#);
        assert!(parse_summary_thread_page(v, 10001).is_err());
    }

    #[test]
    fn count_open_matches_parse_pr_over_the_same_threads() {
        // Two unresolved (one answered by you, one still theirs), one outdated,
        // one resolved: unresolved counts 2, only the reviewer's is awaiting you.
        let threads: Vec<Value> = serde_json::from_str(
            r#"[
              {"isResolved":false,"isOutdated":false,"comments":{"nodes":[
                {"author":{"login":"me"},"reactionGroups":[]}]}},
              {"isResolved":false,"isOutdated":false,"comments":{"nodes":[
                {"author":{"login":"them"},"reactionGroups":[]}]}},
              {"isResolved":false,"isOutdated":true,"comments":{"nodes":[
                {"author":{"login":"them"},"reactionGroups":[]}]}},
              {"isResolved":true,"isOutdated":false,"comments":{"nodes":[
                {"author":{"login":"them"},"reactionGroups":[]}]}}
            ]"#,
        )
        .unwrap();
        assert_eq!(count_open(&threads, "me"), (2, 1));
    }

    /// A summary page whose thread connection came back null is an error, not the
    /// last page.
    ///
    /// GraphQL nulls the nearest nullable ancestor of a failure, so a timeout
    /// inside a large `reviewThreads` nulls the connection while leaving the
    /// `pullRequest` above it an object. Walked with pointers that yields no nodes
    /// and no cursor, and the paging loop would read that as the last page: a PR
    /// with more than a page of threads under-counts what is waiting on you,
    /// silently.
    #[test]
    fn a_nulled_thread_connection_is_an_error_not_an_empty_page() {
        let summary = node(
            r#"{"data":{"repository":{"pullRequest":{"reviewThreads":null}}},
                "errors":[{"message":"timeout"}]}"#,
        );
        assert!(parse_summary_thread_page(summary, 10001).is_err());
    }

    /// The other half: the poll's *list* keeps the tolerance, because there the
    /// "one unreadable node must not hide the rest" argument holds — each PR
    /// degrades on its own, and the next poll fixes it.
    #[test]
    fn a_partial_search_page_still_yields_the_prs_it_could_read() {
        let partial = serde_json::json!({
            "data": { "viewer": { "login": "me" }, "search": { "nodes": [
                { "number": 7, "title": "t", "headRefName": "f", "url": "u" }
            ] } },
            "errors": [ { "message": "Could not resolve to a node" } ]
        });
        let v = accept(partial).expect("errors beside data are usable");
        let nodes = v.pointer("/data/search/nodes").unwrap().as_array().unwrap();
        assert_eq!(parse_pr(&nodes[0], "me").unwrap().number, 7);
    }

    /// A PR assigned to you is listed beside the ones you wrote, once (#54).
    #[test]
    fn assigned_prs_join_authored_ones_without_repeating() {
        let v = serde_json::json!({ "data": {
            "search": { "nodes": [ { "number": 1 }, { "number": 2 } ] },
            "assigned": { "nodes": [ { "number": 2 }, { "number": 3 } ] },
        } });
        let got: Vec<u64> = search_nodes(&v)
            .iter()
            .filter_map(|n| n["number"].as_u64())
            .collect();
        assert_eq!(got, vec![1, 2, 3]);
        assert!(query_for("o", "n").contains("assignee:@me -author:@me"));
    }

    /// The search must not ask for threads: inside it they are priced at the page
    /// size times fifty, whatever exists (#59).
    #[test]
    fn threads_are_asked_by_id_and_land_on_their_own_pr() {
        assert!(!query_for("o", "n").contains("reviewThreads"));
        assert_eq!(threads_query(&[]), None);
        let mut nodes = vec![
            serde_json::json!({ "id": "PR_a", "number": 1 }),
            serde_json::json!({
                "id": "PR_b", "number": 2, "title": "t", "url": "u", "headRefName": "x",
                "baseRefName": "develop", "isDraft": false,
                "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            }),
        ];
        let q = threads_query(&nodes).expect("two PRs");
        assert!(q.contains(r#"nodes(ids: ["PR_a", "PR_b"])"#), "{q}");
        let answer = serde_json::json!({ "data": { "nodes": [
            { "id": "PR_b", "reviewThreads": { "pageInfo": { "hasNextPage": true }, "nodes": [] } },
            null,
        ] } });
        attach_threads(&mut nodes, &answer);
        assert!(nodes[0].get("reviewThreads").is_none());
        assert_eq!(nodes[1]["reviewThreads"]["pageInfo"]["hasNextPage"], true);
        assert!(parse_pr(&nodes[1], "me").expect("parses").unresolved_capped);
    }

    /// GitHub's cursor is opaque, so a quote in it must not break the document.
    #[test]
    fn the_cursor_is_json_encoded_into_the_query() {
        let q = summary_threads_query("o", "n", 7, r#"cur"sor"#);
        assert!(q.contains(r#"after: "cur\"sor""#), "{q}");
    }

    #[test]
    fn the_rollup_is_read_off_the_head_commit() {
        let n = node(
            r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop",
                "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE"}}}]}}"#,
        );
        assert_eq!(parse_pr(&n, "me").unwrap().checks, Checks::Failing);
    }

    #[test]
    fn a_missing_rollup_is_unknown_not_passing() {
        let n = node(r#"{"number":1,"title":"t","headRefName":"a","baseRefName":"develop"}"#);
        assert_eq!(parse_pr(&n, "me").unwrap().checks, Checks::Unknown);
    }

    /// Only the two refs matter here: these tests are about how a stack is read
    /// off `base_ref`.
    fn pr(number: u64, head: &str, base: &str) -> Pr {
        Pr {
            title: String::new(),
            head_ref: head.into(),
            base_ref: base.into(),
            checks: Checks::Passing,
            ..crate::testutil::pr(number)
        }
    }

    #[test]
    fn detects_a_stack_by_base_ref() {
        let mut prs = vec![
            pr(1, "feat/a", "develop"),
            pr(2, "feat/b", "feat/a"),
            pr(3, "feat/c", "feat/b"),
        ];
        link_stacks(&mut prs);
        assert_eq!(prs[0].children, vec![2]);
        assert_eq!(prs[1].children, vec![3]);
        assert!(prs[2].children.is_empty());
    }

    #[test]
    fn a_pr_matches_the_workspace_holding_its_head_ref() {
        // The mapping is by branch set, not by workspace name: a worktree keeps
        // a PR after you have moved the main checkout to another branch (§2).
        let branches: std::collections::HashSet<String> =
            ["develop".to_string(), "feature/x".to_string()]
                .into_iter()
                .collect();
        let p = pr(1, "feature/x", "develop");
        assert!(branches.contains(&p.head_ref));
        let other = pr(2, "feature/never-checked-out", "develop");
        assert!(!branches.contains(&other.head_ref));
    }
}
