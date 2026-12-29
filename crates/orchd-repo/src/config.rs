use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

/// Everything the daemon needs to know about the machine it runs on.
///
/// Managed processes are config rather than hardcoded on purpose, so a heavier
/// stack is a set of values rather than a special case baked into the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// The origin of the host that spawned this daemon, if one did.
    ///
    /// **Never from the file** (`#[serde(skip)]`): the page is served by the host,
    /// so every call a child receives is cross-origin, and the one exact string
    /// that widens `api::guard` arrives on the argv of the process that spawned
    /// this one. A widening the config file could spell is a widening anything
    /// that can write that file could spell.
    #[serde(skip)]
    pub host_origin: Option<String>,
    /// The privileged checkout. Worktrees live inside it at [`Config::worktrees_dir`].
    pub main_checkout: PathBuf,
    /// Where worktrees live, relative to `main_checkout`. Defaults to
    /// `.claude/worktrees`, which is both Claude Code's own `--worktree` default
    /// and where a repo's own `worktree-create` hook is most likely to put them,
    /// so a generic checkout needs no setting. A repo that relocates them (a `WorktreeCreate`
    /// hook) points this at the same place, so the daemon still recognises its
    /// own worktrees. Kept relative and in-main on purpose: the container path
    /// mapping, the changed-files exclude, and path attribution all assume
    /// worktrees sit under main.
    #[serde(default = "default_worktrees_subdir")]
    pub worktrees_subdir: PathBuf,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Managed processes declared for the main workspace. Worktrees declare none
    /// by default; a shell is opened on demand instead. Empty by default — see the
    /// README for the shape and a worked example — and edited in the settings panel.
    #[serde(default = "default_main_processes")]
    pub main_processes: Vec<ManagedSpec>,
    #[serde(default)]
    pub worktree_processes: Vec<ManagedSpec>,
    /// Upstream ref the diff and worktree bases resolve against.
    #[serde(default = "default_upstream")]
    pub upstream_ref: String,
    /// Remote the PRs live on. Fork workflow: PRs are opened against upstream
    /// while head refs live on origin (§6).
    #[serde(default = "default_upstream_remote")]
    pub upstream_remote: String,
    /// `owner/name` override; derived from the upstream remote when absent.
    #[serde(default)]
    pub repo: Option<String>,
    /// A `0600` file holding a read-only GitHub token, outside the repo.
    #[serde(default)]
    pub github_token_file: Option<PathBuf>,
    /// Which tracker's MCP server a session is allowed, and where its token comes
    /// from.
    ///
    /// Absent for a repo with no tracker, which is a supported setup rather than a
    /// gap. [`Tracker`] has the shape and why it is explicit rather than detected.
    ///
    /// Its credential is **not** a config key: `ORCHD_TRACKER_TOKEN` in the
    /// daemon's environment, and nowhere else. See `config::resolve_token`.
    #[serde(default, deserialize_with = "tracker_or_warn")]
    pub tracker: Option<Tracker>,
    /// Which tool a spawned session's own environment comes from.
    ///
    /// This is how the tracker's credential reaches the agent at all when the
    /// daemon was not started from a shell in the checkout: the MCP entry expands
    /// `${SHORTCUT_API_TOKEN}` from the session's environment, and only this puts
    /// it there.
    #[serde(default)]
    pub env_source: EnvSourceKind,
    /// The language the agent *writes* in — reviewer replies, and a story it files.
    ///
    /// A **fallback**, which is what the name says: the agent matches a thread's
    /// own language first and only reaches for this when that is unclear. Prompts
    /// and code stay English regardless; this is the outward prose only.
    ///
    /// Named `default_language` rather than `output_language` because it is not
    /// only the tracker's, and not a mandate — replies to a PR thread are the
    /// other, larger half of what it governs.
    #[serde(default = "default_language_value")]
    pub default_language: String,
    /// The PR poll is one query per period, negligible against 5000 points/hour
    /// (§6). The review poll shells out to [`Config::reviews_command`], whose cost
    /// is that command's business, bounded by [`Config::review_timeout_seconds`].
    #[serde(default = "default_poll_seconds")]
    pub poll_seconds: u64,
    /// Which forge the repo lives on. Only GitHub is implemented; the field
    /// exists so a second platform is a config choice rather than a rebuild.
    #[serde(default)]
    pub forge: ForgeKind,
    /// How long the review-queue command may run before the poller gives up on it.
    /// Such a command typically walks every open PR, so it needs a generous ceiling
    /// but must not hang the poller forever.
    #[serde(default = "default_review_timeout")]
    pub review_timeout_seconds: u64,
    /// The command whose JSON output feeds the review-queue pane (the shape in
    /// `docs/reviews-json.md`). An argv, run in the main checkout under
    /// `proc::run_bounded` — not coreutils `timeout`, which is GNU and absent on a
    /// Mac, where it failed at the spawn and blamed the review command.
    ///
    /// Defaults to the queue the daemon ships, ejected to the config dir as
    /// `reviews.js` and never overwritten after that — so it works on a fresh
    /// install and the ranking is still yours to edit. Point it at your own task
    /// instead, or clear it: empty means "no review queue here", and the pane says
    /// so rather than reading as a broken command.
    #[serde(default = "default_reviews_command")]
    pub reviews_command: Vec<String>,
    /// Which of the three the queue comes from. See [`Config::reviews_source`].
    ///
    /// **`None` on purpose, and it is a migration rather than an oversight.** A
    /// config written before this field existed meant "run my command" by having
    /// one, so defaulting it to `Default` would silently stop a configured queue
    /// the first time this build read it. Absent asks `reviews_command`.
    #[serde(default, rename = "reviews_source")]
    pub reviews_source_set: Option<ReviewsSource>,
    /// What the `custom` source lists and how it ranks. Ignored by the other two.
    #[serde(default)]
    pub reviews_rules: QueueRules,
    /// Bring back sessions that were live when the daemon last went down.
    ///
    /// The daemon owns every pty, so a crash — or a reboot — takes every Claude
    /// process with it. This relaunches them with `--resume` so a crash costs
    /// you the scrollback rather than the conversation.
    #[serde(default = "default_auto_resume")]
    pub auto_resume: bool,
    /// Let main hold more than one live session at a time.
    ///
    /// Off, because one checkout is one working tree and one git index: two agents
    /// in main share both. The changed-file pane and `reconcile` are per workspace,
    /// so their edits merge into one list that cannot say who wrote what, and one
    /// agent's `git add` stages the other's work.
    ///
    /// On, because that is sometimes what you want anyway — a second session
    /// reading, running tests, or answering a question beside the one doing the
    /// writing — and the daemon has no business refusing it forever. Nothing else
    /// relaxes: moving main's checkout (a PR worktree, a swap) still refuses while
    /// *any* session is live in it.
    ///
    /// Config file only, like `env_source`: it is a decision about how you work,
    /// not a thing to flick mid-session.
    #[serde(default)]
    pub allow_several_in_main: bool,
    /// Start a review as a walkthrough: the PR in chapters first, then the review this
    /// checkout uses. An automation can start one too ([`crate::skills::WALKTHROUGH`]).
    ///
    /// Off, because it is a preview. Read at start: the skill is written into the plugin directory then.
    #[serde(default)]
    pub walkthrough_preview: bool,
    /// The language a walkthrough explains a PR in, `Dutch`. Unset is English.
    ///
    /// Apart from `default_language`, which is what goes on GitHub: this is read by you
    /// alone, so it can differ from what your team writes in.
    #[serde(default)]
    pub walkthrough_language: Option<String>,
    /// How many reviews an automation on the waiting ones keeps open, the one you are
    /// reading included. One at least.
    #[serde(default = "default_walkthrough_count")]
    pub walkthrough_count: u32,
    /// Where the project's dev server runs, `http://localhost:5173`: the page
    /// `orch refine capture` saves when it is given no address.
    ///
    /// No default, and that is the point. Which port, which path and whether a dev
    /// server exists at all is this repo's business, and a guess would capture
    /// somebody else's page; unset, the refine skill asks the human once.
    /// `preview_url` is what the key was called before.
    #[serde(default, alias = "preview_url")]
    pub capture_url: Option<String>,
    /// Whether the push guard refuses a push to the base branch (the one
    /// `upstream_ref` names), in the agent's Bash hook and in the daemon's own push.
    ///
    /// On, because a repo that merges through PRs wants that mistake caught. Off is
    /// for a project that commits straight to its main branch, where the base is
    /// the branch every push goes to and the guard refused all of them. The other
    /// two rules, a lease on every force push and no branch deletion, stay either
    /// way. Read at start, like `upstream_ref`, because it is baked into the hook.
    #[serde(default = "default_protect_base")]
    pub protect_base: bool,
    /// What a plain `+` starts when more than one agent is installed. Unset is
    /// the one you picked last. An agent that is not on PATH falls back to that
    /// too, so a fixed choice cannot leave the button starting nothing.
    #[serde(default)]
    pub default_agent: Option<crate::agent::Agent>,
    /// What a story ref printed in a terminal or a note links to. See [`StoryLink`].
    #[serde(default)]
    pub story_link: Option<StoryLink>,
    /// What a review of someone else's PR types as its first turn, with `{pr}`
    /// for the number. Unset means the daemon's own `review` skill. See
    /// [`Settings::review_line`].
    #[serde(default)]
    pub review_prompt: Option<String>,
    /// What the review button types to handle a PR's review threads, with `{pr}`
    /// for the number. Unset means the daemon's own `handle-review` skill. See
    /// [`Settings::handle_review_line`].
    #[serde(default)]
    pub handle_review_prompt: Option<String>,
    /// Remove the worktree of a conversation this many days old. `0` never does.
    ///
    /// **The tree, never the conversation.** The row stays in the rail and stays
    /// resumable: `worktree::revive` rebuilds the tree at the same absolute path
    /// from the recovery record, and the teardown preflight will not pass until
    /// that record is written and the transcript is copied. So the worst a wrong
    /// answer here costs is one rebuild on the next resume, which is what makes it
    /// safe to put on a timer at all. Deleting the record is a different decision
    /// and is deliberately not on one.
    ///
    /// Every other guarantee is the preflight's, unchanged and unbypassed: a live
    /// session, a dirty tree, an unpushed commit, a running process or a missing
    /// recovery record each keep the tree exactly where it is.
    ///
    /// Age is **when the conversation was last worked in**, not when it started:
    /// `store::last_used` reads the transcript's own mtime, since Claude Code
    /// appends a line per turn and the daemon only ever reads that file. Dating a
    /// conversation by its beginning is the flaw that shape avoids, and it is not
    /// hypothetical: a session you worked in for weeks would read as ancient the day
    /// after you stopped, and its tree would go while you still remembered it.
    ///
    /// The ladder ends at `created_at` where no transcript survives, which can only
    /// make a tree look older than it is. A tree no conversation points at has no
    /// transcript to read at all and is dated by its own directory instead.
    #[serde(default = "default_retention_days")]
    pub worktree_retention_days: u32,

    /// Keep this many worktrees cut and based in advance. `0` keeps none.
    ///
    /// **What it buys, measured by the daemon on the monorepo** (18,925 files,
    /// release build): the `worktree ready` log line reports 4,742ms to cut a tree
    /// against 84ms to claim a pre-cut one, and the whole create drops from about
    /// five seconds to about a quarter of one. Two `git fetch`es and an 18,925-file
    /// checkout are where that time goes; `worktree::create_worktree`'s own comment
    /// had already named the repo's hook as "usually the whole of the wait".
    ///
    /// **What it costs**: one checkout of the repo per spare, on disk, per
    /// checkout the host runs — 216 MB on the monorepo, where dependencies are
    /// symlinked rather than installed. A repo that copies its dependencies
    /// instead pays far more, which is the case this setting exists to turn off.
    ///
    /// Above 1 is accepted and deliberately not recommended. The second spare only
    /// pays when two sessions are cut within one poll interval of each other, and
    /// it costs another whole checkout.
    #[serde(default = "default_spare_worktrees")]
    pub spare_worktrees: u32,

    /// Quit an agent that has sat idle at its prompt for this many minutes, in an
    /// open project too, and keep its row so a click resumes it. `0` never does.
    ///
    /// An agent holds 300 to 800 MB with its MCP servers, and one left since the
    /// morning is memory nobody uses. Anything it left running in the background
    /// keeps it awake.
    #[serde(default = "default_sleep_idle_after_minutes")]
    pub sleep_idle_after_minutes: u32,
}

/// An hour: rarely noticed on a machine with room to spare. A full machine sets
/// it lower per project.
fn default_sleep_idle_after_minutes() -> u32 {
    60
}

/// One. Enough to make the common case — one new session at a time — cost a
/// measurement instead of a checkout, and it is the smallest pool that can do
/// that. See [`Config::spare_worktrees`] for both halves of the trade.
fn default_spare_worktrees() -> u32 {
    1
}

/// Two months. Chosen to be clearly longer than anyone's memory of a branch: a
/// tree you might still open is untouched, and what goes is what you had forgotten
/// about. The silt it is aimed at had been accumulating for far longer than this on
/// the machine the setting was written for (61 trees, 14 GB).
///
/// It is a default that deletes something, which is only acceptable because of what
/// it deletes: a rebuildable directory, never a conversation, and never one holding
/// work. Turn it off with `0`.
/// Two: the one you read and the next, so finishing one never means waiting. Each more
/// is a whole review paid for before you know you get to it.
fn default_walkthrough_count() -> u32 {
    2
}

fn default_retention_days() -> u32 {
    60
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedSpec {
    pub name: String,
    pub command: Vec<String>,
    /// Substring that marks a line as an error when parsing health from output.
    #[serde(default)]
    pub failure_patterns: Vec<String>,
    /// Substring that marks the process as healthy again.
    #[serde(default)]
    pub ok_patterns: Vec<String>,
    #[serde(default)]
    pub restart: RestartPolicy,
    /// Off by default: `docker compose up` is not something to launch behind
    /// your back when the daemon starts.
    #[serde(default)]
    pub autostart: bool,
    /// How to stop the thing [`Self::command`] is a *client* of, when killing the
    /// pty is not enough.
    ///
    /// Empty for an ordinary process, where the pty child is the process and
    /// killing it is the whole story. It exists for the case where it is not:
    /// `docker compose exec -T <svc> pnpm run build-watch` runs the watcher
    /// **inside the container**, and docker does not signal it when the exec
    /// client goes away. Measured on the monorepo box: five `ng build --watch`
    /// stacked up in one container, ages 2h to 20h, about 8 GiB with their esbuild
    /// children, against a single live exec client.
    ///
    /// Run in the workspace's directory, bounded, immediately *before* the pty is
    /// killed — the other order leaves the remote process with no client at all,
    /// which is the leak. A failure is logged and the pty is killed anyway: a stop
    /// command that does not work must not leave a process the daemon will no
    /// longer show you.
    ///
    /// The daemon knows nothing about docker here. This is a command the repo
    /// writes, e.g. `["docker","compose","exec","-T","assets","pkill","-f","build-watch"]`.
    #[serde(default)]
    pub stop_command: Vec<String>,
}

impl Config {
    /// Where this checkout's review queue comes from.
    ///
    /// Reads the field when it is set and falls back to what the old shape meant:
    /// a command if one is configured, the built-in otherwise. So a config from
    /// before the field keeps the queue it had, and one save from the settings
    /// panel writes the answer down.
    pub fn reviews_source(&self) -> ReviewsSource {
        self.reviews_source_set
            .unwrap_or(if self.reviews_command.is_empty() {
                ReviewsSource::Default
            } else {
                ReviewsSource::Command
            })
    }

    /// The processes this workspace declares.
    ///
    /// Main and a worktree declare different sets, and "which processes exist
    /// here" must have one answer: a name the drawer refuses and the CLI accepts
    /// would be two products. `api` asks through here, and so does the stop path.
    pub fn processes_for(&self, workspace: &str) -> &[ManagedSpec] {
        if workspace == orchd_base::model::MAIN {
            &self.main_processes
        } else {
            &self.worktree_processes
        }
    }

    /// The named process this workspace declares, if it declares one.
    pub fn managed_spec(&self, workspace: &str, name: &str) -> Option<ManagedSpec> {
        self.processes_for(workspace)
            .iter()
            .find(|s| s.name == name)
            .cloned()
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RestartPolicy {
    #[default]
    Never,
    OnFailure,
}

fn default_port() -> u16 {
    7777
}

fn default_worktrees_subdir() -> PathBuf {
    PathBuf::from(".claude/worktrees")
}

/// A clean relative in-main worktrees subdir, or `None` when the configured
/// value is unusable and the default should stand in.
///
/// The whole model breaks if worktrees are not under main — the container
/// mapping, the changed-files exclude and path attribution all assume it — so an
/// absolute path, one climbing out with `..`, or one that normalises to nothing
/// (`""`, `"."`, `"./"`) is refused. `.` components are dropped, so `./worktrees`
/// and `worktrees` mean the same thing; without that the exclude prefix would be
/// `./worktrees/` while git porcelain emits `worktrees/…`, and the §2 sibling
/// leak the exclude prevents would silently reopen.
fn normalize_worktrees_subdir(sub: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in sub.components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            // Absolute (RootDir/Prefix) or climbing (ParentDir): not in-main.
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Replace only `main_checkout` in a config file's raw JSON, leaving every other
/// key — and a slim `{ main_checkout }` shape — untouched.
/// A checkout with no remote, from before it had a base of its own.
///
/// `default_for` and the first-run write pick a local base now, but a config
/// written earlier still says `origin/HEAD` (or nothing, which parses to it), and
/// on a repo with no remote at all that cannot resolve — every worktree cut failed
/// and every fetch logged a failure, upgrade or not. Repaired on disk like
/// `main_checkout`, one key.
///
/// **Only the default, because only the default is nobody's choice.** A base the
/// review or a person wrote — `origin/trunk` on a repo whose remote is not added
/// yet — is an answer somebody gave, and rewriting it on start replaced that
/// answer with a guess; `host_open_screen` caught exactly that.
fn adopt_local_base(path: &Path, cfg: &mut Config) {
    if cfg.upstream_ref != default_upstream() {
        return;
    }
    let Some(base) = orchd_base::git::local_base(&cfg.main_checkout) else {
        return;
    };
    tracing::info!(was = %cfg.upstream_ref, %base, "no remote, so a local base");
    if let Err(e) = rewrite_key(path, "upstream_ref", &base) {
        tracing::warn!("could not record the base in {}: {e:#}", path.display());
    }
    cfg.upstream_ref = base;
}

fn rewrite_key(path: &Path, key: &str, value: &str) -> Result<()> {
    // Read again rather than handed the caller's copy: two repairs can run on one
    // load, and the second must not write back a file without the first.
    let raw = std::fs::read_to_string(path)?;
    let mut v: serde_json::Value = serde_json::from_str(&raw)?;
    let obj = v
        .as_object_mut()
        .context("config.json is not a JSON object")?;
    obj.insert(key.into(), serde_json::Value::String(value.into()));
    orchd_base::atomic::write(path, (serde_json::to_string_pretty(&v)? + "\n").as_bytes())
}

/// The subset of [`Config`] the settings panel reads and writes.
///
/// A distinct struct so the editable surface is explicit: a POST from the panel
/// can set these fields and nothing else — not the port, the token paths, or the
/// forge. Field names match the `config.json` keys they persist to.
///
/// **`tracker` is not here, and its absence is the point.** It is three fields
/// (`Tracker`), the panel's control was a dropdown of two names, and a write of the
/// whole struct is how the panel would have replaced a hand-written tracker with
/// whichever name the dropdown happened to show. The pane displays it read-only
/// and `config.json` is where it is set — which is also what "one shape" buys.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub default_language: String,
    pub upstream_ref: String,
    pub upstream_remote: String,
    pub reviews_command: Vec<String>,
    /// Which of the three sources the queue uses. Written as a value rather than
    /// inferred, so the panel can say `custom` — which no `reviews_command` can
    /// express.
    pub reviews_source: ReviewsSource,
    /// What `custom` lists and how it ranks. Saved whichever source is selected,
    /// so switching away and back does not lose what you typed.
    pub reviews_rules: QueueRules,
    pub main_processes: Vec<ManagedSpec>,
    pub worktree_retention_days: u32,
    /// Defaulted, so a save from a page that predates it still parses.
    #[serde(default = "default_sleep_idle_after_minutes")]
    pub sleep_idle_after_minutes: u32,
    pub allow_several_in_main: bool,
    /// Defaulted on, so a save from a page that predates it keeps the guard.
    #[serde(default = "default_protect_base")]
    pub protect_base: bool,
    pub default_agent: Option<crate::agent::Agent>,
    /// Defaulted, so a save from a page that predates it still parses.
    #[serde(default)]
    pub story_link: Option<StoryLink>,
    /// Defaulted, so a save from a page that predates it still parses.
    #[serde(default)]
    pub review_prompt: Option<String>,
    /// Defaulted, so a save from a page that predates it still parses.
    #[serde(default)]
    pub handle_review_prompt: Option<String>,
    /// Defaulted, so a save from a page that predates it still parses.
    #[serde(default)]
    pub walkthrough_preview: bool,
    /// Defaulted, so a save from a page that predates it still parses.
    #[serde(default)]
    pub walkthrough_language: Option<String>,
    /// Defaulted, so a save from a page that predates it still parses.
    #[serde(default = "default_walkthrough_count")]
    pub walkthrough_count: u32,
}

/// A story ref the terminals and the markdown viewer turn into a link:
/// `sc-54841`, with `prefix: "sc-"` and
/// `url: "https://app.shortcut.com/acme/story/{id}"`.
///
/// **A template rather than a tracker name**, because what a ref looks like and
/// where it lives are both the repo's convention, not the daemon's: Shortcut
/// spells `sc-123` and needs a workspace slug no API call here knows, Linear
/// spells `ENG-123`, Jira `PROJ-123`. Unset, a ref is plain text. The tracker's
/// own `host` is not reused for this; it is a different question (see
/// [`Tracker`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub struct StoryLink {
    pub prefix: String,
    pub url: String,
}

impl StoryLink {
    /// Whether this can make a link at all: a prefix to match, and a web URL with
    /// a place for the number. Anything else is a half-filled form, and reads as
    /// unset rather than as a link to nowhere.
    pub fn usable(&self) -> bool {
        !self.prefix.trim().is_empty()
            && self.url.contains("{id}")
            && (self.url.starts_with("https://") || self.url.starts_with("http://"))
    }
}

impl Settings {
    pub fn of(cfg: &Config) -> Self {
        Settings {
            default_language: cfg.default_language.clone(),
            upstream_ref: cfg.upstream_ref.clone(),
            upstream_remote: cfg.upstream_remote.clone(),
            reviews_command: cfg.reviews_command.clone(),
            reviews_source: cfg.reviews_source(),
            reviews_rules: cfg.reviews_rules.clone(),
            main_processes: cfg.main_processes.clone(),
            worktree_retention_days: cfg.worktree_retention_days,
            sleep_idle_after_minutes: cfg.sleep_idle_after_minutes,
            allow_several_in_main: cfg.allow_several_in_main,
            protect_base: cfg.protect_base,
            default_agent: cfg.default_agent,
            story_link: cfg.story_link.clone(),
            review_prompt: cfg.review_prompt.clone(),
            handle_review_prompt: cfg.handle_review_prompt.clone(),
            walkthrough_preview: cfg.walkthrough_preview,
            walkthrough_language: cfg.walkthrough_language.clone(),
            walkthrough_count: cfg.walkthrough_count,
        }
    }

    /// The first turn of a review of `pr`, when the repo brings its own review.
    ///
    /// **A line rather than a skill path**, because a repo that has a review it
    /// trusts already ships it where its agent finds it (`.claude/skills`, a
    /// command, an `AGENTS.md` section), and the only thing the daemon has to know
    /// is how to ask for it. `{pr}` is the number; a line without one gets the
    /// number appended, which is how every slash command takes it anyway. `None`
    /// for unset or blank, and the daemon types its own skill.
    pub fn review_line(&self, pr: u64) -> Option<String> {
        line_for(self.review_prompt.as_deref(), pr)
    }

    /// The first turn of handling `pr`'s review threads, when the repo brings its
    /// own skill for it. The same shape as [`Self::review_line`]; `None` types the
    /// daemon's `handle-review`.
    pub fn handle_review_line(&self, pr: u64) -> Option<String> {
        line_for(self.handle_review_prompt.as_deref(), pr)
    }

    /// Whether moving from `self` to `next` gives a different review queue.
    ///
    /// **Three fields now, and it used to be one.** The `set_config` route pulses
    /// the review poller when this says yes, because the alternative is waiting
    /// out `poll_seconds` — five minutes by default — with the pane showing the
    /// old rows. That reads as the setting not working, which is exactly what the
    /// pulse was added for when a new `reviews_command` was the only way to change
    /// the queue. A filter or a source left out here is that same bug, reachable
    /// again, so they are compared together rather than one at a time.
    ///
    /// Compared through JSON for the same reason [`Settings::needs_restart`] is:
    /// the rules are a struct of structs and this needs no `PartialEq` chain of
    /// its own.
    pub fn queue_differs(&self, next: &Settings) -> bool {
        self.reviews_command != next.reviews_command
            // Not the rows, but what is prepared from them, and only a poll starts that.
            || self.walkthrough_count != next.walkthrough_count
            || self.reviews_source != next.reviews_source
            || serde_json::to_value(&self.reviews_rules).ok()
                != serde_json::to_value(&next.reviews_rules).ok()
    }

    /// Whether moving from `self` to `next` needs the daemon restarted.
    ///
    /// **Five fields, because only five are fixed at start.** `upstream_ref` and
    /// `protect_base` are baked into the push guard's hook, `upstream_remote` decides which repository
    /// every poller talks to, `walkthrough_preview` decides which skills are written, and
    /// `main_processes` describes processes already running. Everything else is read when it is used, from
    /// `AppState::settings`, so a save applies it at once. Compared through JSON so
    /// a process spec needs no `PartialEq` of its own.
    pub fn needs_restart(&self, next: &Settings) -> bool {
        self.upstream_ref != next.upstream_ref
            || self.protect_base != next.protect_base
            || self.upstream_remote != next.upstream_remote
            || self.walkthrough_preview != next.walkthrough_preview
            || serde_json::to_value(&self.main_processes).ok()
                != serde_json::to_value(&next.main_processes).ok()
    }

    /// Persist these into `config.json`, touching only their own keys — the same
    /// reparse-the-raw-file reason as [`rewrite_key`], so a slim
    /// `{ main_checkout }` config stays slim. This writes the file only; the
    /// running daemon takes the new values in `api::set_config`.
    pub fn write(&self) -> Result<()> {
        let path = Config::path()?;
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".to_string());
        orchd_base::atomic::write(&path, self.merge_into(&raw)?.as_bytes())
    }

    /// Set these keys on a raw `config.json` string, returning the new file
    /// text. Split from [`Settings::write`] so it is testable without the real
    /// config path.
    fn merge_into(&self, raw: &str) -> Result<String> {
        let mut v: serde_json::Value =
            serde_json::from_str(raw).context("config.json is not JSON")?;
        let obj = v
            .as_object_mut()
            .context("config.json is not a JSON object")?;
        // The struct's field names are the keys, so a new setting cannot be
        // forgotten here and a misspelt key cannot persist to nothing.
        let serde_json::Value::Object(mine) = serde_json::to_value(self)? else {
            anyhow::bail!("settings did not serialize as an object")
        };
        obj.extend(mine);
        Ok(serde_json::to_string_pretty(&v)? + "\n")
    }
}

/// A configured first turn for `pr`: `{pr}` filled in, or the number appended,
/// which is how every slash command takes it anyway. `None` for unset or blank.
fn line_for(prompt: Option<&str>, pr: u64) -> Option<String> {
    let line = prompt.map(str::trim).filter(|l| !l.is_empty())?;
    Some(if line.contains("{pr}") {
        line.replace("{pr}", &pr.to_string())
    } else {
        format!("{line} {pr}")
    })
}

/// The remote's own default branch, no fork assumed.
///
/// `origin/HEAD` rather than a branch name because nothing universal is called
/// `develop` or `main`, and the symref answers for the repo. A fork layout is
/// *detected* on first run rather than assumed — see `git::detect_base` — so a
/// fork user never has to learn there are two keys to set.
fn default_upstream() -> String {
    "origin/HEAD".to_string()
}

fn default_protect_base() -> bool {
    true
}

fn default_auto_resume() -> bool {
    true
}

fn default_upstream_remote() -> String {
    "origin".to_string()
}

/// Empty, and that now means **the built-in queue** rather than no queue at all.
///
/// This has been three things. Empty, when a fresh checkout got no queue and the
/// pane read `off`. Then a path to an ejected `reviews.js`, which was the answer
/// until it met a daemon started from a launcher: `#!/usr/bin/env node` resolves
/// against the daemon's PATH, that PATH is the launcher's rather than a shell's,
/// and the node it found there could not load `node:child_process`. A default that
/// depends on what happens to be installed is not a default.
///
/// So empty again, and [`crate::reviews::fetch`] reads it as "ask GitHub yourself"
/// — one search over the token the PR pane already resolves, no external process.
/// Setting it still wins, which is how a team keeps its own ranking.
fn default_reviews_command() -> Vec<String> {
    Vec::new()
}

/// Empty: a managed process is whatever *this* repo runs long-term, and no two
/// repos agree.
///
/// The drawer is the place they show up, and it stays empty until you declare
/// one. `ManagedSpec` is the shape — a name, an argv, and the output patterns
/// that decide whether it reads as healthy or failing.
fn default_main_processes() -> Vec<ManagedSpec> {
    Vec::new()
}

fn default_poll_seconds() -> u64 {
    300
}

fn default_review_timeout() -> u64 {
    240
}

/// What a tracker is to the daemon: an MCP server's name, and optionally the
/// variable holding its token.
///
/// ```jsonc
/// "tracker": {
///   "mcp_server": "shortcut",          // the name in the repo's own .mcp.json
///   "token_env": "SHORTCUT_API_TOKEN"  // optional; see below
/// }
/// ```
///
/// `host` and `stub` are still read, so a file that has them parses, and neither
/// is required or used: both were the overlay review's story filer's.
///
/// **One shape to write, and two names still readable.** This was an enum arm per
/// tracker holding those as compile-time constants, so adding Jira or Linear meant
/// a release. The object is the only form the daemon offers, documents or writes,
/// because two spellings of one *setting* is worse than either: the config file
/// stops being readable on its own, the SPA can offer one form and not the other,
/// and every reader needs an arm per shape.
///
/// But `"shortcut"` and `"stub"` shipped, so files on disk say them, and the
/// `Deserialize` impl reads those two as what they meant. Any other string is
/// refused with the object to write. See that impl for why this is not a
/// migration.
///
/// **Explicit, never detected.** The daemon could read the repo's `.mcp.json` and
/// guess, and deliberately does not: `machine::check` *verifies* that the server
/// named here is declared there, and warns when it is not. Guessing would supply
/// only the server name, and not whether you want the agent to reach a tracker at
/// all — and a server that vanished from `.mcp.json` would then silently take the
/// tool away mid-review, with nothing to say whether you or the daemon did it.
///
/// **`token_env` is optional, which is the fact the research turned up.** The
/// official Linear (`https://mcp.linear.app/mcp`) and Atlassian
/// (`https://mcp.atlassian.com/v2/mcp`) servers are remote and OAuth-first; both
/// offer a bearer path, and Claude Code has an open issue where a configured
/// `Authorization` header is ignored when the server also advertises OAuth. So a
/// tracker may authenticate itself out of a login the user did earlier, with
/// nothing for the daemon to push. Naming a variable is a *preference* — fewer
/// logins than an OAuth dance, which is why Shortcut is set up that way here even
/// though it offers OAuth too — and never a requirement.
///
/// What is deliberately *not* here: tool names. Linear does not document theirs,
/// Atlassian's are versioned, and the repo's own tracker skill is where that
/// knowledge belongs (README says so). Nothing in the daemon may name one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tracker {
    /// The MCP server's name in the repo's `.mcp.json`.
    ///
    /// `enabledMcpjsonServers` in the hook settings approves it — a project server
    /// stays *pending* and is dropped silently otherwise. Transport-independent: a
    /// remote server is a name in that file like any other.
    pub mcp_server: String,
    /// **Read by nothing now, and not required.** It checked that a story URL the
    /// daemon's own filer reported was this tracker's, and that filer went with
    /// the overlay review. Still accepted so a file that has it parses; empty when
    /// it is absent, and then not written back.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    /// The variable the MCP entry expands for its credential, e.g. a
    /// `Bearer ${SHORTCUT_API_TOKEN}` header. The daemon resolves the value itself
    /// and pushes it into the agent's environment, so the token never reaches a
    /// prompt or a transcript.
    ///
    /// Absent means the server authenticates itself, and that is not a broken
    /// config: the boot line says so rather than warning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_env: Option<String>,
    /// Point the run at the local stub rather than the real server, for the
    /// fixture. **Read by nothing now**, for the reason `host` gives; kept so a
    /// file that says `"stub"` still parses.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stub: bool,
}

/// A tracker this build cannot read costs you the tracker, not the config.
///
/// **The asymmetry is the whole argument.** A tracker is one optional flow: with
/// it, a review agent can file an out-of-scope point as a story. Refusing the *file*
/// over it costs the checkout, the port, the managed processes and every hand-tuned
/// key — and `Config::existing` then reads that as first run, so the app offers a
/// folder picker for a project configured months ago. Measured: a daemon started
/// from a terminal on `tracker: "jira"` exited 1 and served nothing.
///
/// So the value's own refusal becomes a **warning that names the fix**, and the
/// rest of the config loads. `Tracker`'s `Deserialize` is unchanged and still
/// refuses — that is what produces the sentence — this only decides who pays for
/// it. What it does *not* do is guess: a name nobody shipped stays unconfigured
/// rather than being pointed at somebody's host.
///
/// `migrate::config_file` is the other half and runs first: the three names that
/// ever shipped are rewritten on disk, so this is the fallback for a value no
/// migration knows and for a config dir we cannot write.
fn tracker_or_warn<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Tracker>, D::Error> {
    let raw = Option::<serde_json::Value>::deserialize(d)?;
    // `null` arrives here as `None`, not as `Some(Value::Null)`: serde_json visits
    // none for it before `Value` is ever built. So the key being absent and the key
    // being null are one case, and there is no second one to test for.
    let Some(raw) = raw else { return Ok(None) };
    match serde_json::from_value::<Tracker>(raw) {
        Ok(t) => Ok(Some(t)),
        Err(e) => {
            // Loudly, and with the same sentence the refusal would have carried:
            // the setting is gone until it is fixed.
            tracing::warn!("ignoring `tracker`: {e}");
            Ok(None)
        }
    }
}

/// The two names the daemon shipped, as the objects they meant.
///
/// Constants in the code again, which the enum-per-tracker shape was removed to be
/// rid of — but as **how a file is read**, never as what the daemon believes: no
/// caller reaches this, `Config::default_for` writes no tracker, and nothing here
/// is consulted for a config that spells the object out. `store::OnDiskKind` holds
/// exactly this position for `sessions.json`.
fn shipped_name(stub: bool) -> Tracker {
    Tracker {
        mcp_server: "shortcut".to_string(),
        host: "app.shortcut.com".to_string(),
        token_env: Some("SHORTCUT_API_TOKEN".to_string()),
        stub,
    }
}

impl<'de> Deserialize<'de> for Tracker {
    /// Hand-written for two reasons: it reads the two names that shipped, and
    /// serde's own answer to any other one is `invalid type: string "jira",
    /// expected struct Tracker`, which names the problem and not the fix.
    ///
    /// **The names are read, not refused, and that is not negotiable.** They were a
    /// valid setting in a released build, so refusing them makes an upgrade a
    /// hand-edit — and there is no hand-edit to ask for, because the whole file is
    /// dropped when one key does not parse (`Config::existing`) and the app then
    /// shows a *folder picker* for a project you configured months ago. One key
    /// nobody touched cost every setting in the file.
    ///
    /// **Not a migration, and nothing here expires.** This is how the file is read,
    /// permanently, like `store::OnDiskKind`. The alternative was rewriting the
    /// user's config on start, which is code with a deletion date; nothing is
    /// written back, so a downgrade keeps working and a file that says `"shortcut"`
    /// goes on saying it.
    ///
    /// A name that never shipped is still refused with the object, because that
    /// message is as right for somebody writing a config today and guessing as it
    /// is for anything historical.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Spelled {
            mcp_server: String,
            #[serde(default)]
            host: String,
            #[serde(default)]
            token_env: Option<String>,
            #[serde(default)]
            stub: bool,
        }
        /* **Dispatched on the value, not with `untagged`.** That attribute reports
        `data did not match any variant` and throws the *field* error away, so an
        object missing `mcp_server` — or with a typo'd key — got a message worse than
        serde's own, on a config whose whole file is then dropped
        (`Config::existing`). The shape is known from one look: a string is a
        name, anything else is the object and gets to fail on its own terms. */
        let v = serde_json::Value::deserialize(d).map_err(serde::de::Error::custom)?;
        let shape = match v {
            serde_json::Value::String(name) => Shape::Name(name),
            other => Shape::Spelled(
                serde_json::from_value::<Spelled>(other).map_err(serde::de::Error::custom)?,
            ),
        };
        enum Shape {
            Spelled(Spelled),
            Name(String),
        }
        match shape {
            Shape::Spelled(s) => Ok(Tracker {
                mcp_server: s.mcp_server,
                host: s.host,
                token_env: s.token_env,
                stub: s.stub,
            }),
            // The two that shipped, read as what they meant. `"stub"` differed from
            // `"shortcut"` in one field, which is why one constructor serves both.
            Shape::Name(name) if name == "shortcut" => Ok(shipped_name(false)),
            Shape::Name(name) if name == "stub" => Ok(shipped_name(true)),
            Shape::Name(name) => Err(serde::de::Error::custom(match name.as_str() {
                "none" => {
                    "`tracker` is not a name: drop the key entirely for no tracker".to_string()
                }
                _ => format!(
                    "`tracker: \"{name}\"` is not a name — it takes `mcp_server` \
                     and an optional `token_env`. For Shortcut that is: \
                     {{\"mcp_server\": \"shortcut\", \"token_env\": \"SHORTCUT_API_TOKEN\"}}"
                ),
            })),
        }
    }
}

/// Which tool tells the daemon what a checkout's environment is.
///
/// Explicit rather than probed for, the same call as [`Tracker`]: probing
/// would make "the session has no token" and "the daemon picked the other tool"
/// indistinguishable. `mise` by default because a session that inherits nothing
/// is the broken case, not a neutral one — a `.mcp.json` credential read from the
/// environment simply goes out empty.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvSourceKind {
    /// Ask `mise env --json` in the session's own directory.
    #[default]
    Mise,
    /// Ask `direnv export json` instead.
    Direnv,
    /// Ask nothing. A session gets the daemon's environment and no more, which is
    /// right when the daemon is already started with everything a checkout needs.
    None,
}

/// The top-level keys in `raw` that this build's [`Config`] does not have.
///
/// **A typo in a config key is silent, and that is the whole of the problem.**
/// serde drops an unknown field without a word, which is what lets a file with a
/// stale key keep loading — and it is also what makes `upstream_rfe` for
/// `upstream_ref` read as "the daemon ignored my setting", with nothing to tell
/// a typo from a feature that does not work. The caller warns. It must not refuse:
/// the promise on [`Config::parse`] is that an old file still loads, and a config
/// the daemon rejects costs you the daemon.
///
/// **The known names come from serialising the parsed value, never from a list
/// written here.** A list would be a second copy of `Config`'s fields and would
/// drift the first time somebody added one. That also means a `#[serde(skip)]`
/// field is reported, which is right — serde would ignore it in the file too.
///
/// Top level only. That is where a typed key lands, and `tracker` has
/// `tracker_or_warn` for its own half.
fn unknown_keys(raw: &str, cfg: &Config) -> Vec<String> {
    let (Ok(serde_json::Value::Object(given)), Ok(serde_json::Value::Object(known))) = (
        serde_json::from_str::<serde_json::Value>(raw),
        serde_json::to_value(cfg),
    ) else {
        return Vec::new();
    };
    let mut unknown: Vec<String> = given
        .keys()
        .filter(|k| !known.contains_key(*k))
        .cloned()
        .collect();
    unknown.sort_unstable();
    unknown
}

fn default_language_value() -> String {
    "English".to_string()
}

/// Where the review queue's rows come from.
///
/// **An explicit choice, because the old one was inferred and could not say
/// "mine".** It used to be read off `reviews_command`: non-empty meant a command,
/// empty meant the built-in. That has no spelling for "the built-in, filtered",
/// which is what issue #41 asks for, and it made clearing a command look like
/// turning the queue off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewsSource {
    /// Every open PR somebody else wrote, ranked by who is waiting. What a fresh
    /// install shows, and exactly what `Custom` does with nothing set — which is
    /// why the panel shows the same fields for both and promotes this to `Custom`
    /// the moment one of them is touched.
    #[default]
    Default,
    /// The same queue, narrowed and ranked by [`Config::reviews_rules`].
    Custom,
    /// [`Config::reviews_command`] prints the queue itself.
    Command,
}

impl ReviewsSource {
    /// Whether every row is one to review, also one that nobody asked you for.
    ///
    /// With `Custom` and `Command` somebody chose what the queue holds. `Default` is
    /// every open PR of the repository, so there a request is what makes it yours.
    pub fn every_row_waits(self) -> bool {
        self != ReviewsSource::Default
    }
}

/// What a checkout wants in its review queue, in terms every forge has.
///
/// **Toggles rather than a query string, and that is the whole design.** A
/// GitHub search string in `config.json` would put one platform's grammar in the
/// schema — the thing `forge/mod.rs` already names as the seam the review search
/// leaks through. Every field here is a question any forge can be asked: who
/// wrote it, what is it labelled, is it ready. Translating them is the forge's
/// job, and `reviews.rs` does it for GitHub today.
///
/// Default is the built-in queue exactly as it behaves with nothing set, so
/// switching to `custom` and saving nothing changes nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueFilter {
    /// A row must carry one of these. Empty asks for nothing.
    #[serde(default)]
    pub labels_any: Vec<String>,
    /// Drop drafts rather than sinking them below the fold.
    #[serde(default)]
    pub hide_drafts: bool,
    /// Drop rows with conflicts or failing checks, the other half of the fold.
    #[serde(default)]
    pub hide_blocked: bool,
    /// Only rows where your review was asked for, by name or through a team.
    ///
    /// The header's `asked` word as a setting. With this on, that word narrows
    /// nothing further and the pane stops offering it.
    #[serde(default)]
    pub requested_only: bool,
}

/// Where a kind of row sits in the queue.
///
/// **The two request kinds were one hardcoded rule, and that is what this
/// replaces.** The queue put "asked of you by name" and "asked of a team you are
/// in" in the same band, tied, with age breaking them — which is right for a team
/// that treats the two the same and wrong for one that does not. `Above` is that
/// rule, so a checkout that configures nothing keeps it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueuePlace {
    /// Above everything, a `high_labels` row included.
    Top,
    /// Above the PRs nobody asked you about, ordered among themselves by age.
    /// Today's behaviour for both kinds, and the default.
    #[default]
    Above,
    /// No lift: ordered by age with everything else.
    Normal,
}

/// The custom queue: what to list, and which labels move a row.
///
/// **The ranks these labels fill were reserved and left empty on purpose.**
/// `Review::prio` has had `0 stopper` and `1 prio` since the queue was a script,
/// and the built-in emits neither — because a label is a convention one team
/// agreed to, and ranking on `prio` in a repo that never heard of it ranks
/// wrongly. Configured, the convention is the checkout's own, so the ranks mean
/// something again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueRules {
    #[serde(default)]
    pub filter: QueueFilter,
    /// Carrying one of these lifts a row above everything, a requested review
    /// included.
    #[serde(default)]
    pub high_labels: Vec<String>,
    /// Carrying one of these sinks a row to the end of the actionable list. Still
    /// above the fold: it is yours to look at, just not first.
    #[serde(default)]
    pub low_labels: Vec<String>,
    /// Carrying one of these drops the row. **The one exclusion list**, rather
    /// than a general "labels to exclude" beside it: a queue is a list of things
    /// to review, so the only reason to hide a PR from it is that it does not
    /// need reviewing. Two lists that both excluded would be two spellings of one
    /// answer, and nobody would know which the pane obeyed.
    #[serde(default)]
    pub skip_labels: Vec<String>,
    /// Where a PR that asked for you **by name** sits.
    #[serde(default)]
    pub asked_of_me: QueuePlace,
    /// Where a PR that asked a **team you are in** sits. Separate from
    /// [`QueueRules::asked_of_me`] because the two are different asks: one person
    /// chose you, the other chose a group and anybody in it may take it.
    #[serde(default)]
    pub asked_of_team: QueuePlace,
}

/// Which code-hosting platform the repo lives on. The read/write seam is
/// `crate::forge`; adding a platform is a new arm here plus a new `Forge` impl,
/// not a change to any caller.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub enum ForgeKind {
    /// Spelled out rather than left to `rename_all`, which would make this
    /// `git_hub`: nobody writes that, and the obvious `"github"` would then be
    /// an unknown variant — a hard parse error that reads as "no config at all"
    /// (the desktop app re-shows the folder picker). The alias keeps a config
    /// already written with the generated spelling loading.
    #[default]
    #[serde(rename = "github", alias = "git_hub")]
    GitHub,
}

/// Whether this build is a test, by the rule [`Config::config_dir`] uses to stay
/// off the real config dir.
///
/// **Public, because `cfg!` does not cross a crate line.** A crate whose
/// integration tests link it sees its own `cfg(test)` as false, and its own
/// `test-util` may be off for them — but every crate's dev-dependencies turn this
/// crate's feature on. The usage ping found that out: it asked the question with
/// its own `cfg!` and integration tests built with `--release` pinged.
pub const TEST_BUILD: bool = cfg!(any(test, feature = "test-util"));

/// Whether `dir` sits under the temp dir, spelled either way: a Mac's temp dir is
/// under `/var`, a symlink to `/private/var`, and some scratch helpers
/// canonicalize while others do not.
fn is_under_temp_dir(dir: &Path) -> bool {
    let temp = std::env::temp_dir();
    let canonical = temp.canonicalize().unwrap_or_else(|_| temp.clone());
    dir.starts_with(&temp) || dir.starts_with(&canonical)
}

/// Where state lives under a given home, with the platform split in one place.
///
/// Split out from [`Config::config_dir`] with `home` injected so it is testable:
/// the alternative is a test that mutates `HOME`, which is process-global and
/// races every other test in a parallel suite.
fn default_config_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/orchd")
    } else {
        home.join(".config/orchd")
    }
}

impl Config {
    /// Everything durable hangs off here: the config, the session store, the
    /// automation records, the hook settings, the instance lock.
    ///
    /// `ORCHD_CONFIG_DIR` moves the lot, which is what makes the review fixture
    /// (`tools/fixture-pr.mjs`) safe to point a daemon at. Without it a fixture
    /// run writes throwaway sessions into the real `sessions.json` and rewrites
    /// `main_checkout` to a scratch clone. (The findings log no longer needs a
    /// mention here: it only writes when the managed repo *is* this source tree,
    /// so a fixture pointed elsewhere never touches it.) Overriding `HOME` would
    /// relocate all of it for free and is
    /// the wrong lever: `claude` reads its credentials from there, so every
    /// session the fixture daemon spawned would come up unauthenticated.
    ///
    /// An empty value is ignored rather than honoured, because `PathBuf::from("")`
    /// is a relative path and the state would land wherever the daemon was started.
    ///
    /// The default is per-platform: `~/.config/orchd` is a Linux convention, and a
    /// Mac keeps application state under `~/Library/Application Support`, where a
    /// Mac user would actually look for it. Nothing is migrated between the two
    /// because there is nothing to migrate — the app has never run on macOS, so no
    /// `~/.config/orchd` exists there to find. Anyone who prefers one spelling on
    /// either platform sets `ORCHD_CONFIG_DIR`.
    ///
    /// **That macOS path contains a space**, which is not merely cosmetic: any
    /// place a path from here reaches a shell has to quote it. See `sh_quote` in
    /// `hooks.rs` — the push guard's hook is a shell string, and an unquoted path
    /// there means the guard silently stops existing.
    pub fn config_dir() -> Result<PathBuf> {
        /* A test build takes it only when it points into the temp dir. Every
        session inherits `ORCHD_CONFIG_DIR` naming its live checkout dir, so a
        `cargo test` run by an agent wrote the real `hooks.json` with the test's
        port 7777, and every session spawned after that sent its hooks to
        whichever daemon held 7777 and sat at `starting` for good. A test that
        sets its own dir sets a scratch one, which is always under the temp dir. */
        if let Some(dir) = std::env::var_os("ORCHD_CONFIG_DIR").filter(|d| !d.is_empty()) {
            let dir = PathBuf::from(dir);
            if !TEST_BUILD || is_under_temp_dir(&dir) {
                return Ok(dir);
            }
        }
        /* Never the real one from a test binary. `AppState::persist` writes the
        whole session set on every state change, so any test that built an
        `AppState` and touched a session **overwrote the developer's own
        `sessions.json`** with the one record it had invented — silently, and on
        every `cargo test`. Found by watching five real records become one.

        A temp dir keyed to the process rather than a no-op, so `save`/`load`
        still round-trip honestly; and after the `ORCHD_CONFIG_DIR` check, so a
        test that wants a specific dir can still say so.

        **`test-util` and not `cfg(test)` alone, because the crate split
        disarmed this.** A `#[cfg(test)]` item does not cross a crate line, and
        `config` moved down here — so every *other* crate's tests compiled this
        function with the guard off and wrote the developer's real config dir.
        `orchd-serve`'s `open_route` test drove `/api/open`, which calls
        `write_config` and `record_recent`: it pointed a live `main_checkout` at
        a `/tmp` fixture and filled `recent.json` with twelve of them, on every
        `cargo test --workspace`. Each crate's dev-dependencies turn the feature
        on, so the guard is armed wherever a test can reach this.

        **`cfg!` rather than two `#[cfg]` blocks**, so both arms are compiled in
        every configuration and only one is taken. Written as a pair of blocks, the
        real arm disappears under `test-util` and takes the only call to
        [`default_config_dir`] with it — which `cargo clippy --all-targets` then
        reports as dead code, and CI denies warnings. */
        if TEST_BUILD {
            let dir = std::env::temp_dir().join(format!("orchd-test-cfg-{}", std::process::id()));
            std::fs::create_dir_all(&dir)?;
            return Ok(dir);
        }
        let home = PathBuf::from(std::env::var("HOME").context("HOME is not set")?);
        Ok(default_config_dir(&home))
    }

    pub fn path() -> Result<PathBuf> {
        Ok(Self::config_dir()?.join("config.json"))
    }

    /// The config, if there is a usable one already.
    ///
    /// Usable means more than present: a config naming a checkout that has been
    /// moved or deleted is worse than none, because the failure surfaces later
    /// and further from the cause. The desktop app asks this before starting
    /// and shows a folder picker when the answer is `None`.
    pub fn existing() -> Option<Self> {
        Self::existing_at(&Self::path().ok()?)
    }

    /// The checkout's own name: the last component of its path.
    ///
    /// For a log line and a window label, not for a key — two checkouts can share
    /// a leaf (a fork beside its parent, `web/app` beside `mobile/app`), which is
    /// why anything durable hashes the whole path instead. Falls back to the whole
    /// path rather than to an empty string, because a line that names nothing is
    /// worse than a long one.
    pub fn checkout_name(&self) -> String {
        self.main_checkout
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.main_checkout.to_string_lossy().into_owned())
    }

    /// The real work, with the path injected — the same split as
    /// `instance::acquire_at` and for the same reason: the caller above
    /// reads `ORCHD_CONFIG_DIR`, which is process-global, and a test that set it
    /// would be setting it for every other test in the binary. What is worth
    /// pinning here is the *decision* (first run, or a checkout that moved), not
    /// the lookup.
    pub fn existing_at(path: &Path) -> Option<Self> {
        // Before the read, because the whole point is to fix a file this build
        // would otherwise refuse — and a refusal here is read as *first run*, so
        // the cost of skipping it is a folder picker for a configured project.
        // Idempotent, so the second caller below pays only a read.
        crate::migrate::config_file(path);
        let raw = std::fs::read_to_string(path).ok()?;
        let cfg = Config::parse(&raw)
            .map_err(|e| tracing::warn!("ignoring unparseable {}: {e:#}", path.display()))
            .ok()?;
        if !cfg.main_checkout.join(".git").exists() {
            tracing::warn!(
                "{} names {}, which is not a git checkout",
                path.display(),
                cfg.main_checkout.display()
            );
            return None;
        }
        Some(cfg)
    }

    /// Load config, writing a default one on first run so there is something to edit.
    pub fn load_or_init(main_checkout: Option<PathBuf>) -> Result<Self> {
        let path = Self::path()?;
        // Both readers of this file run the migrations, because either can be the
        // first to touch it: the desktop app asks `existing` before it opens a
        // window, and a daemon started from a terminal comes straight here.
        crate::migrate::config_file(&path);
        if path.exists() {
            let raw = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let mut cfg =
                Config::parse(&raw).with_context(|| format!("parsing {}", path.display()))?;
            if let Some(main) = main_checkout {
                // Remember it. The desktop app reaches here when the recorded
                // checkout has moved and you have just pointed at the new one
                // in a dialog; being asked again on every launch would be the
                // app forgetting an answer you already gave.
                if cfg.main_checkout != main {
                    cfg.main_checkout = main.clone();
                    // Rewrite only `main_checkout` in the *raw* JSON, not the
                    // parsed Config — re-serializing the whole thing would expand
                    // a slim `{ main_checkout }` file back to every field.
                    if let Err(e) = rewrite_key(&path, "main_checkout", &main.to_string_lossy()) {
                        tracing::warn!(
                            "could not record the new checkout in {}: {e:#}",
                            path.display()
                        );
                    }
                }
            }
            adopt_local_base(&path, &mut cfg);
            return Ok(cfg);
        }

        let main = main_checkout
            .context("no config yet — pass --main <path to the main checkout> on first run")?;
        let cfg = Config::default_for(main);
        orchd_base::atomic::write(&path, serde_json::to_string_pretty(&cfg)?.as_bytes())?;
        tracing::info!("wrote default config to {}", path.display());
        Ok(cfg)
    }

    /// Parse a `config.json` string into a [`Config`].
    ///
    /// Everything unset falls back to the `#[serde(default = …)]` attributes,
    /// which are deliberately generic. An old file with a stale `"profile"` key
    /// still loads — serde ignores the unknown field.
    pub fn parse(raw: &str) -> Result<Config> {
        // "could not be read", not "is not JSON": serde refuses a *value* it cannot
        // make sense of as readily as malformed syntax, and `tracker` does exactly
        // that with a message naming the fix. Claiming the file is not JSON sent the
        // reader looking for a missing brace.
        let mut cfg: Config = serde_json::from_str(raw).context("config.json could not be read")?;

        // **A key this build does not know does nothing, and said nothing.** See
        // [`unknown_keys`] for why this warns rather than refuses.
        let unknown = unknown_keys(raw, &cfg);
        if !unknown.is_empty() {
            tracing::warn!(
                "config.json: {} — not a key this build knows, so it does nothing",
                unknown.join(", ")
            );
        }

        // Sanitise once, here, so every accessor can trust the field and the
        // warning fires at load rather than on every hook event.
        cfg.worktrees_subdir = match normalize_worktrees_subdir(&cfg.worktrees_subdir) {
            Some(clean) => clean,
            None => {
                tracing::warn!(
                    "worktrees_subdir {} is not a relative in-main path; using {}",
                    cfg.worktrees_subdir.display(),
                    default_worktrees_subdir().display()
                );
                default_worktrees_subdir()
            }
        };
        // The base fetch (`git::Base::fetch`) takes its remote out of
        // `upstream_ref`, while repo detection reads `upstream_remote`. If they
        // name different remotes the merge-base and the resolved repo drift apart,
        // and the symptom is PRs polled from the wrong repository — not an error,
        // just the wrong answer.
        //
        // The ref wins, rather than warning and carrying on. It names its remote
        // explicitly, whereas `upstream_remote` defaults to `origin` — so a config
        // that pins only `upstream_ref: upstream/develop` is stating a fork layout
        // and merely omitting the half it should not have to repeat. Warning there
        // would nag about a config that is not wrong, and honouring `origin` would
        // silently poll the fork.
        if let Some(ref_remote) = cfg.base().remote() {
            if ref_remote != cfg.upstream_remote {
                tracing::info!(
                    "upstream_ref {:?} names remote {:?}; using that rather than \
                     upstream_remote {:?}, so the base fetch and repo detection agree",
                    cfg.upstream_ref,
                    ref_remote,
                    cfg.upstream_remote
                );
                cfg.upstream_remote = ref_remote.to_string();
            }
        }
        /* Resolved once, here, so every path derived from it is resolved too —
        `worktrees_dir`, `worktree_path`, and so the workspace paths that
        `workspace_for_path` matches hook paths against.

        That match is the reason. A `PostToolUse` path goes through
        `canonicalize` before it is attributed (`hooks.rs`, so a shared
        symlink lands in the right pane), and comparing a resolved path against
        an unresolved workspace root simply fails: the edit is attributed to no
        workspace and quietly never reaches the changed-files pane. Only the
        `--main` argument was resolved before this, so a checkout named in
        `config.json` was not.

        Latent on Linux, where `$HOME` rarely contains a symlink, and much less
        so on macOS: `/tmp`, `/var` and therefore `$TMPDIR` are all symlinks
        into `/private`.

        Falling back to the value as written is deliberate — a path that does
        not resolve yet is `validate`'s complaint to make, with the checkout it
        actually names, not something this silently rewrites. */
        cfg.main_checkout = std::fs::canonicalize(&cfg.main_checkout).unwrap_or(cfg.main_checkout);
        Ok(cfg)
    }

    /// The config a first run writes: only the checkout, everything else its serde
    /// default. Built *through* `parse` rather than by hand so a first run and the
    /// same file parsed from disk can never diverge — the field defaults live in
    /// one place (the `#[serde(default = …)]` attributes), not two.
    ///
    /// Those defaults ask nothing of the repo being pointed at: no review-queue
    /// command, no managed processes, no tracker. A checkout that has those turns
    /// them on in the settings panel.
    ///
    /// The base ref is the one exception, because it is the one setting a checkout
    /// can answer for itself: an `upstream` remote beside `origin` is a fork
    /// layout, unmistakably, and guessing wrong there means every diff is measured
    /// against nothing.
    #[expect(
        clippy::expect_used,
        reason = "every key written here is known-valid, so a parse failure is this function being wrong"
    )]
    fn default_for(main_checkout: PathBuf) -> Self {
        let mut obj = serde_json::Map::new();
        #[expect(
            clippy::expect_used,
            reason = "a PathBuf serialises unless it is not UTF-8, and a checkout path that is not is a first run that cannot proceed"
        )]
        obj.insert(
            "main_checkout".into(),
            serde_json::to_value(&main_checkout).expect("a path is JSON"),
        );
        // Written into the file rather than left to the default, so what the
        // daemon measures against is visible in `config.json` and editable there.
        // A detected value living only in code would be a base ref nobody could
        // see, which is worse than one they had to type.
        if let Some((base, remote)) = orchd_base::git::detect_base(&main_checkout) {
            tracing::info!(%base, %remote, "first run: detected a fork layout");
            obj.insert("upstream_ref".into(), base.into());
            obj.insert("upstream_remote".into(), remote.into());
        } else if let Some(base) = orchd_base::git::local_base(&main_checkout) {
            tracing::info!(%base, "first run: no remote, so a local base");
            obj.insert("upstream_ref".into(), base.into());
        }
        let raw = serde_json::Value::Object(obj).to_string();
        // Cannot fail: every key written here is known-valid.
        Self::parse(&raw).expect("the default config is valid")
    }

    /// The configured base, parsed. The one reading of `upstream_ref`: see
    /// [`orchd_base::git::Base`] for why it is not split anywhere else.
    pub fn base(&self) -> orchd_base::git::Base {
        orchd_base::git::Base::parse(&self.upstream_ref)
    }

    pub fn worktrees_dir(&self) -> PathBuf {
        // The field is sanitised in `parse`, so it is a clean
        // relative in-main path here.
        self.main_checkout.join(&self.worktrees_subdir)
    }

    pub fn worktree_path(&self, name: &str) -> PathBuf {
        self.worktrees_dir().join(name)
    }

    /// The subdir as a git-porcelain-relative prefix (forward slashes), for the
    /// changed-files exclude in `git::status`. Ends with `/` so it matches a
    /// directory prefix rather than a sibling whose name merely starts the same.
    pub fn worktrees_subdir_str(&self) -> String {
        let s = self
            .worktrees_subdir
            .components()
            .filter_map(|c| c.as_os_str().to_str())
            .collect::<Vec<_>>()
            .join("/");
        format!("{s}/")
    }

    /// Whether worktrees live where `claude --worktree` puts them.
    ///
    /// That command has no flag for the location — it always writes to
    /// `<repo>/.claude/worktrees/<name>` — so it can only be trusted to create a
    /// worktree the daemon will then find when the two agree. Anywhere else, the
    /// daemon cuts the worktree itself (`spawn::spawn_worktree_session`).
    pub fn worktrees_subdir_is_claude_default(&self) -> bool {
        self.worktrees_subdir == default_worktrees_subdir()
    }

    /// Path of the daemon-owned settings file handed to every spawned session.
    ///
    /// Deliberately not `~/.claude/settings.json` (§3): global config would make
    /// every Claude session on the machine POST to the daemon, unrelated repos
    /// included, and each would pay the hook timeout while the daemon is down.
    /// Verified at spike time that `--settings` *merges* with project and user
    /// settings rather than replacing them, so the repo's own
    /// `worktree-edit-boundary` and `pre-bash` hooks keep firing.
    pub fn hooks_settings_path() -> Result<PathBuf> {
        Ok(Self::config_dir()?.join("hooks.json"))
    }
}

// ---------------------------------------------------------------------------
// The tracker's credential
// ---------------------------------------------------------------------------
//
// Here because `Tracker` and its `token_env` are fields of this file, and the pair
// below is read by `launch::session_env` for *every* session. It once lived in the
// daemon's story filer, which made that module and this one import each other.

/// The tracker's variable and its value, for a session that may or may not need one.
///
/// `None` means "nothing to hand over" — no tracker configured, or no token in the
/// daemon's environment — and says so in silence, because boot already logs the
/// missing token once (`lib.rs`) and a warning per spawn would only bury it.
///
/// `checkout` is the environment built so far, which is where the token comes from
/// when the daemon's own has none.
pub fn token_env_pair(
    tracker: &Option<Tracker>,
    checkout: &[(String, String)],
) -> Option<(String, String)> {
    // `None` is two different things and both mean "push nothing": no tracker at
    // all, and a tracker that authenticates itself. Neither is a failure.
    let var = tracker.as_ref()?.token_env.as_deref()?;
    Some((var.to_string(), resolve_token(checkout, var).ok()?))
}

/// The tracker's API token, for its MCP server's `Authorization` header.
///
/// **Environment only.** The forge keeps a file ladder because its token is read
/// on every poll from the daemon's own process; this one is only ever handed to a
/// child, so a file bought nothing but a second place for a credential to sit at
/// the wrong mode. One source, and it is the one already in your shell.
///
/// Deliberately **not** a reader for the repo's `.env`, where a team's copy
/// actually lives. That file is shell-ish, and the line as it stands is
/// `SHORTCUT_API_TOKEN='' # can be generated in …`; a naive split yields
/// `'' # can be` and injects a garbage Bearer, which surfaces later as "the
/// tracker is down" rather than "the token is not set".
///
/// `checkout` is that same team copy read *correctly* — by the tool that owns the
/// file ([`crate::env_source`]), under the name the tracker's MCP entry expands.
/// It is a fallback, not the first answer: `ORCHD_TRACKER_TOKEN` is what an
/// operator set for this daemon, and a checkout must not be able to redirect
/// filing by exporting a token of its own.
pub fn resolve_token(checkout: &[(String, String)], var: &str) -> Result<String> {
    if let Ok(v) = std::env::var("ORCHD_TRACKER_TOKEN") {
        let v = v.trim().to_string();
        if !v.is_empty() {
            return Ok(v);
        }
    }
    // Last wins, the same rule the pty applies to these pairs.
    if let Some((_, v)) = checkout.iter().rev().find(|(k, _)| k == var) {
        let v = v.trim().to_string();
        if !v.is_empty() {
            return Ok(v);
        }
    }
    bail!("no tracker token: set ORCHD_TRACKER_TOKEN in the daemon's environment, or {var} in the checkout")
}

/// Claude Code keys its transcript directory by working directory, slugging the
/// absolute path by replacing every `/` **and every `.`** with `-`.
///
/// The dots matter here more than anywhere else: worktrees live under
/// `.claude/worktrees/`, so slugging only the slashes produced
/// `…-repo-.claude-worktrees-x` against a real `…-repo--claude-worktrees-x`
/// — a directory that never exists. Every worktree session therefore looked like
/// it had no transcript, which is what auto-resume and the teardown transcript
/// check both read to decide there was nothing to resume or copy.
pub fn transcript_dir_for(cwd: &Path) -> Result<PathBuf> {
    let home = std::env::var("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home)
        .join(".claude/projects")
        .join(transcript_slug(cwd)))
}

/// The slug half of [`transcript_dir_for`], so the rule can be tested without a
/// test reaching into `HOME` and changing it under every other test.
///
/// Public because Claude Code names a session's scratchpad folder with the same
/// slug, and one rule for both is what keeps them from drifting apart.
pub fn transcript_slug(cwd: &Path) -> String {
    cwd.to_string_lossy().replace(['/', '.'], "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_build_ignores_a_config_dir_outside_the_temp_dir() {
        // What a `cargo test` inside a session sees: the live checkout dir.
        let live = Path::new("/Users/x/Library/Application Support/orchd/checkouts/app-1a2b");
        assert!(!is_under_temp_dir(live));
        let scratch = std::env::temp_dir().join("orchd-cfg-guard");
        assert!(is_under_temp_dir(&scratch));
        let canonical = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join("orchd-cfg-guard");
        assert!(is_under_temp_dir(&canonical));
    }

    #[test]
    fn a_worktree_slug_collapses_the_dot_as_well_as_the_slashes() {
        // The real directory name for a worktree at `<main>/.claude/worktrees/x`.
        // Slugging only the slashes gave `-.claude-`, which exists nowhere, so
        // every worktree session read as having no transcript.
        assert_eq!(
            transcript_slug(Path::new("/home/x/dev/monorepo/.claude/worktrees/dfafdf")),
            "-home-x-dev-monorepo--claude-worktrees-dfafdf"
        );
    }

    #[test]
    fn a_bare_config_asks_nothing_of_the_repo_it_points_at() {
        // The defaults used to be one monorepo's: a review-queue task only it had,
        // its build watcher and docker stack, its tracker, its language. A repo
        // without those read as broken rather than as not having them.
        let cfg = Config::parse(r#"{"main_checkout":"/tmp/x"}"#).expect("parse");
        assert!(cfg.main_processes.is_empty(), "no process every repo runs");
        // And nothing for the review queue either — which is now how you *get* one:
        // empty means the daemon asks GitHub itself, so a bare config asks nothing
        // of the repo and still fills the pane.
        assert!(
            cfg.reviews_command.is_empty(),
            "no command every repo has, and none is needed: {:?}",
            cfg.reviews_command
        );
        assert!(cfg.tracker.is_none());
        assert_eq!(cfg.default_language, "English");
        // `default_for` (the first-run write) goes through the same path, so a
        // fresh install writes the same nothing.
        assert!(Config::default_for(PathBuf::from("/tmp/x"))
            .main_processes
            .is_empty());
    }

    /// One shape to write, the two names that shipped still read, and a refusal
    /// that says what to write for anything else.
    ///
    /// The names are the load-bearing half: they were a valid setting in a released
    /// build, and refusing one costs the *whole file* (`Config::existing` drops a
    /// config it cannot parse), which lands the user in a folder picker for a
    /// project they configured months ago. An upgrade may not need a hand-edit.
    #[test]
    fn a_tracker_is_three_fields_and_the_names_that_shipped_still_read() {
        let linear = Config::parse(
            r#"{"main_checkout":"/tmp/x","tracker":{"mcp_server":"linear","host":"linear.app"}}"#,
        )
        .expect("the one shape");
        let t = linear.tracker.expect("configured");
        assert_eq!(t.mcp_server, "linear");
        assert_eq!(t.host, "linear.app");
        assert_eq!(t.token_env, None, "no variable is not a missing one");
        assert!(!t.stub);

        let jira = Config::parse(
            r#"{"main_checkout":"/tmp/x","tracker":{"mcp_server":"jira",
                 "host":"acme.atlassian.net","token_env":"JIRA_API_TOKEN"}}"#,
        )
        .expect("a bearer-header tracker");
        assert_eq!(
            jira.tracker.unwrap().token_env.as_deref(),
            Some("JIRA_API_TOKEN")
        );

        // Absent, which is a supported setup rather than a gap.
        assert!(Config::parse(r#"{"main_checkout":"/tmp/x"}"#)
            .unwrap()
            .tracker
            .is_none());

        // The spelling every released config has, read as what it meant — and the
        // rest of the file with it, which is the part that was lost.
        let shipped =
            Config::parse(r#"{"main_checkout":"/tmp/x","tracker":"shortcut","port":9001}"#)
                .expect("a name that shipped must load, not cost the whole file");
        let t = shipped.tracker.expect("read as the object it meant");
        assert_eq!(t.mcp_server, "shortcut");
        assert_eq!(t.host, "app.shortcut.com");
        assert_eq!(t.token_env.as_deref(), Some("SHORTCUT_API_TOKEN"));
        assert!(!t.stub);
        assert_eq!(
            shipped.port, 9001,
            "the rest of the file has to survive with it"
        );

        // `"stub"` differed in exactly one field, and the fixture's config says it.
        let stub = Config::parse(r#"{"main_checkout":"/tmp/x","tracker":"stub"}"#)
            .expect("the other name that shipped");
        assert!(stub.tracker.expect("configured").stub);

        // Nothing is written back, so the file goes on saying what it says and a
        // downgrade keeps working.
        assert_eq!(
            Config::parse(r#"{"main_checkout":"/tmp/x","tracker":"shortcut"}"#)
                .unwrap()
                .tracker,
            Config::parse(
                r#"{"main_checkout":"/tmp/x","tracker":{"mcp_server":"shortcut",
                     "host":"app.shortcut.com","token_env":"SHORTCUT_API_TOKEN"}}"#
            )
            .unwrap()
            .tracker,
            "a name and the object it means have to read as the same tracker",
        );

        /* **The value is refused; the file is not.** `Tracker` itself still
        produces the sentence — asserted directly, since that is where it lives —
        while the field's own `tracker_or_warn` decides who pays for it: a
        tracker is one optional flow, and refusing the whole config over it costs
        the checkout, the port and every hand-tuned key, then reads as first run.
        Measured before this: a daemon on `tracker: "jira"` exited 1. */
        let refused = |raw: &str| {
            format!(
                "{:#}",
                serde_json::from_str::<Tracker>(raw).expect_err("this value is not a tracker")
            )
        };
        let guessed = refused(r#""jira""#);
        assert!(
            guessed.contains("mcp_server"),
            "the refusal must name the fix: {guessed}"
        );
        assert!(guessed.contains("SHORTCUT_API_TOKEN"), "{guessed}");

        /* And an *object* fails on its own terms, which `#[serde(untagged)]` cost:
        it answered `data did not match any variant` for a missing field. The key
        that is wrong is the only useful thing to say. */
        let missing = refused(r#"{"host":"linear.app"}"#);
        assert!(
            missing.contains("mcp_server"),
            "the field is what to name: {missing}"
        );
        assert!(!missing.contains("did not match any variant"), "{missing}");

        // `host` is not required: nothing reads it, and demanding it dropped the
        // whole tracker, and with it the MCP server's approval.
        let bare = Config::parse(r#"{"main_checkout":"/tmp/x","tracker":{"mcp_server":"linear"}}"#)
            .expect("parses");
        assert_eq!(bare.tracker.expect("kept").mcp_server, "linear");

        // Both of those, in a config: the tracker is dropped and everything else
        // survives, which is the difference between a lost feature and a lost app.
        for bad in [
            r#"{"main_checkout":"/tmp/x","port":9001,"tracker":"jira"}"#,
            r#"{"main_checkout":"/tmp/x","port":9001,"tracker":{"host":"linear.app"}}"#,
            r#"{"main_checkout":"/tmp/x","port":9001,"tracker":42}"#,
        ] {
            let cfg = Config::parse(bad).expect("a bad tracker must not cost the file");
            assert!(
                cfg.tracker.is_none(),
                "and it must not be guessed at either"
            );
            assert_eq!(cfg.port, 9001, "the rest of the file has to survive: {bad}");
        }

        // `"none"` is the one name a *migration* handles, so it never reaches the
        // reader — but if it does, it costs nothing either.
        let cfg = Config::parse(r#"{"main_checkout":"/tmp/x","tracker":"none"}"#)
            .expect("the old default must not cost the file");
        assert!(cfg.tracker.is_none());
        // Its own sentence is still the one that names the fix.
        let none = refused(r#""none""#);
        assert!(none.contains("drop the key"), "{none}");
    }

    /// The example in the README has to keep working, because it is what anyone
    /// declaring a build watcher will copy. The recovery line is the part that
    /// cost a debugging session: esbuild's success marker matches none of the
    /// older ones, so without it the rail's `build failing` never cleared after a
    /// fixed compile.
    #[test]
    fn a_declared_watcher_clears_on_the_esbuild_recovery_line() {
        let cfg = Config::parse(
            r#"{"main_checkout":"/tmp/x","main_processes":[{
                 "name":"ng-watch","command":["npx","ng","build","--watch"],
                 "failure_patterns":["Error:","ERROR in"],
                 "ok_patterns":["bundle generation complete"],
                 "autostart":false}]}"#,
        )
        .expect("parse");
        let ng = &cfg.main_processes[0];
        assert!(ng
            .ok_patterns
            .iter()
            .any(|p| p == "bundle generation complete"));
        assert!(!ng.autostart);
    }

    #[test]
    fn a_written_key_overrides_the_default() {
        let cfg = Config::parse(
            r#"{"main_checkout":"/tmp/x","port":9000,"default_language":"English",
                "reviews_command":["mise","run","reviews:mine"]}"#,
        )
        .expect("parse");
        assert_eq!(cfg.port, 9000);
        assert_eq!(cfg.default_language, "English");
        assert!(cfg.tracker.is_none());
        assert_eq!(cfg.reviews_command, vec!["mise", "run", "reviews:mine"]);
        // ...but an unmentioned key still comes from the defaults.
        assert_eq!(cfg.upstream_ref, "origin/HEAD");
    }

    /// The hazard the generic default introduced: `upstream_remote` now defaults
    /// to `origin`, so a config pinning only `upstream_ref: upstream/develop` — a
    /// fork layout stated once — would have polled PRs from the fork.
    #[test]
    fn a_ref_naming_its_own_remote_wins_over_the_defaulted_one() {
        let cfg = Config::parse(r#"{"main_checkout":"/tmp/x","upstream_ref":"upstream/develop"}"#)
            .expect("parse");
        assert_eq!(
            cfg.upstream_remote, "upstream",
            "taken from the ref, not the default"
        );

        // A bare branch name says nothing about a remote, so the default stands.
        let bare =
            Config::parse(r#"{"main_checkout":"/tmp/x","upstream_ref":"main"}"#).expect("parse");
        assert_eq!(bare.upstream_remote, "origin");

        // And an explicit pair that agrees is left exactly alone.
        let both = Config::parse(
            r#"{"main_checkout":"/tmp/x","upstream_ref":"fork/trunk","upstream_remote":"fork"}"#,
        )
        .expect("parse");
        assert_eq!(both.upstream_remote, "fork");
    }

    /// The detection has to reach the file a first run writes, not merely exist.
    /// `git::detect_base` is unit-tested; this is the wiring.
    #[test]
    fn a_first_run_adopts_a_fork_layout_and_leaves_a_plain_one_generic() {
        let dir = std::env::temp_dir().join(format!(
            "orchd-firstrun-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git runs")
        };
        run(&["init", "-q", "."]);
        run(&["remote", "add", "origin", "git@github.com:you/monorepo.git"]);

        // `origin` alone is not a fork, so the generic pair stands.
        let plain = Config::default_for(dir.clone());
        assert_eq!(plain.upstream_ref, "origin/HEAD");
        assert_eq!(plain.upstream_remote, "origin");

        run(&[
            "remote",
            "add",
            "upstream",
            "git@github.com:acme/monorepo.git",
        ]);
        let fork = Config::default_for(dir.clone());
        assert_eq!(fork.upstream_ref, "upstream/HEAD");
        assert_eq!(fork.upstream_remote, "upstream");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A config from before local bases, on a repo with no remote, is repaired on
    /// disk; one with a remote, or a base already local, is not touched.
    #[test]
    fn an_old_config_with_no_remote_gets_a_local_base() {
        let dir = std::env::temp_dir().join(format!(
            "orchd-adopt-local-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git runs")
        };
        git(&["init", "-q", "-b", "trunk", "."]);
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
        let file = dir.join("config.json");
        let slim = format!(
            r#"{{"main_checkout":{:?},"port":8080}}"#,
            repo.to_string_lossy()
        );
        std::fs::write(&file, &slim).unwrap();

        let mut cfg = Config::parse(&slim).unwrap();
        assert_eq!(
            cfg.upstream_ref, "origin/HEAD",
            "the premise: the old default"
        );
        adopt_local_base(&file, &mut cfg);
        assert_eq!(cfg.upstream_ref, "trunk");
        let on_disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(on_disk["upstream_ref"], "trunk");
        assert_eq!(on_disk["port"], 8080, "the rest of a slim file is kept");

        // A base somebody wrote is theirs, even one that cannot resolve yet.
        let chosen = format!(
            r#"{{"main_checkout":{:?},"upstream_ref":"origin/trunk"}}"#,
            repo.to_string_lossy()
        );
        std::fs::write(&file, &chosen).unwrap();
        let mut cfg = Config::parse(&chosen).unwrap();
        adopt_local_base(&file, &mut cfg);
        assert_eq!(cfg.upstream_ref, "origin/trunk");

        // With a remote the base is the remote's, broken or not: not ours to pick.
        git(&["remote", "add", "origin", "git@github.com:you/thing.git"]);
        std::fs::write(&file, &slim).unwrap();
        let mut cfg = Config::parse(&slim).unwrap();
        adopt_local_base(&file, &mut cfg);
        assert_eq!(cfg.upstream_ref, "origin/HEAD");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_first_run_with_no_remote_is_based_on_the_checked_out_branch() {
        let dir = std::env::temp_dir().join(format!(
            "orchd-firstrun-local-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git runs")
        };
        run(&["init", "-q", "-b", "trunk", "."]);
        run(&[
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

        // `origin/HEAD` cannot resolve without an origin, and every worktree cut
        // failed on it.
        let local = Config::default_for(dir.clone());
        assert_eq!(local.upstream_ref, "trunk");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_forge_is_spelled_the_way_a_person_would_write_it() {
        // `rename_all = "snake_case"` would make this `git_hub`, so `"github"`
        // was an unknown variant — and a deserialize error here reads as "no
        // config", sending the desktop app back to the folder picker.
        let cfg = Config::parse(r#"{"main_checkout":"/tmp/x","forge":"github"}"#)
            .expect("`github` must parse");
        assert_eq!(cfg.forge, ForgeKind::GitHub);
        // What `default_for` writes into a first-run config.json.
        let written = serde_json::to_value(ForgeKind::GitHub).unwrap();
        assert_eq!(written, serde_json::json!("github"));
        // A config written with the old generated spelling still loads.
        assert!(Config::parse(r#"{"main_checkout":"/tmp/x","forge":"git_hub"}"#).is_ok());
    }

    #[test]
    fn a_review_line_fills_the_number_in_or_appends_it() {
        let with = |line: Option<&str>| Settings {
            review_prompt: line.map(str::to_string),
            ..Settings::of(&Config::parse(r#"{"main_checkout":"/tmp/x"}"#).expect("parse"))
        };
        assert_eq!(
            with(None).review_line(7),
            None,
            "unset is the daemon's own skill"
        );
        assert_eq!(with(Some("  ")).review_line(7), None, "blank is unset");
        assert_eq!(
            with(Some("/review {pr} deep")).review_line(7).as_deref(),
            Some("/review 7 deep")
        );
        assert_eq!(
            with(Some("/review")).review_line(7).as_deref(),
            Some("/review 7")
        );
    }

    #[test]
    fn a_handle_review_line_is_its_own_setting() {
        let s = Settings {
            handle_review_prompt: Some("/resolve {pr}".to_string()),
            ..Settings::of(&Config::parse(r#"{"main_checkout":"/tmp/x"}"#).expect("parse"))
        };
        assert_eq!(s.handle_review_line(7).as_deref(), Some("/resolve 7"));
        assert_eq!(s.review_line(7), None, "the review keeps the daemon's own");
    }

    #[test]
    fn writing_settings_touches_only_its_keys_and_round_trips() {
        // A slim config must stay slim: merging settings sets the editable keys
        // and leaves everything else (here, just main_checkout) alone.
        let s = Settings {
            default_language: "English".into(),
            upstream_ref: "origin/main".into(),
            upstream_remote: "origin".into(),
            reviews_command: vec!["gh".into(), "pr".into()],
            reviews_source: ReviewsSource::Command,
            reviews_rules: QueueRules::default(),
            main_processes: vec![],
            worktree_retention_days: 60,
            sleep_idle_after_minutes: 60,
            allow_several_in_main: false,
            protect_base: true,
            default_agent: None,
            story_link: None,
            review_prompt: None,
            handle_review_prompt: None,
            walkthrough_preview: false,
            walkthrough_language: None,
            walkthrough_count: 2,
        };
        let out = s
            .merge_into(r#"{"main_checkout":"/tmp/x","port":8080}"#)
            .expect("merge");
        let cfg = Config::parse(&out).expect("re-parse");
        assert_eq!(
            cfg.main_checkout,
            PathBuf::from("/tmp/x"),
            "untouched key kept"
        );
        assert_eq!(cfg.port, 8080, "untouched key kept");
        assert_eq!(cfg.default_language, "English");
        assert!(cfg.tracker.is_none());
        assert_eq!(cfg.upstream_ref, "origin/main");
        assert_eq!(cfg.reviews_command, vec!["gh", "pr"]);
        assert!(cfg.main_processes.is_empty());
    }

    /// **A moved checkout is recorded by rewriting one key, not the file.**
    ///
    /// The other three writers of `config.json` each have a test saying they keep
    /// the keys they do not know; this one had none, and it is the writer with the
    /// sharpest failure. Re-serializing a parsed `Config` would expand a slim
    /// `{ main_checkout }` file into every field at its default — which is how a
    /// colleague's config came to hold `"tracker": "none"`, a key nobody typed,
    /// that a later build then refused to parse at all.
    #[test]
    fn recording_a_moved_checkout_rewrites_one_key_and_adds_none() {
        let dir = crate::testutil::scratch("config-rewrite");
        let file = dir.join("config.json");
        std::fs::write(
            &file,
            "{\n  \"main_checkout\": \"/old/place\",\n  \"port\": 8080\n}\n",
        )
        .expect("wrote the slim config");

        rewrite_key(&file, "main_checkout", "/new/place").expect("rewrote");

        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).expect("read back"))
                .expect("json");
        let obj = after.as_object().expect("an object");
        assert_eq!(obj["main_checkout"], "/new/place");
        assert_eq!(obj["port"], 8080, "an untouched key was lost");
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["main_checkout", "port"],
            "the file grew keys nobody typed"
        );
    }

    /// The base-branch guard is on unless a project turns it off, and turning it
    /// off waits for a restart, because the guard's hook is written at start.
    #[test]
    fn the_base_guard_is_on_by_default_and_a_change_to_it_needs_a_restart() {
        let saved: Settings = serde_json::from_str(
            r#"{"default_language":"English","upstream_ref":"origin/main","upstream_remote":"origin",
                "reviews_command":[],"reviews_source":"default","reviews_rules":{},"main_processes":[],
                "worktree_retention_days":60,
                "allow_several_in_main":false,"default_agent":null}"#,
        )
        .expect("a save from a page that predates the setting still parses");
        assert!(saved.protect_base, "a missing key keeps the guard on");
        let mut off = saved.clone();
        off.protect_base = false;
        assert!(saved.needs_restart(&off), "the hook only reads it at start");
    }

    #[test]
    fn every_field_that_changes_the_queue_asks_for_a_refresh() {
        let base = Settings {
            default_language: "English".into(),
            upstream_ref: "origin/main".into(),
            upstream_remote: "origin".into(),
            reviews_command: vec![],
            reviews_source: ReviewsSource::Default,
            reviews_rules: QueueRules::default(),
            main_processes: vec![],
            worktree_retention_days: 60,
            sleep_idle_after_minutes: 60,
            allow_several_in_main: false,
            protect_base: true,
            default_agent: None,
            story_link: None,
            review_prompt: None,
            handle_review_prompt: None,
            walkthrough_preview: false,
            walkthrough_language: None,
            walkthrough_count: 2,
        };
        assert!(
            !base.queue_differs(&base),
            "nothing changed, nothing to fetch"
        );

        let mut source = base.clone();
        source.reviews_source = ReviewsSource::Custom;
        assert!(base.queue_differs(&source), "a new source is a new queue");

        let mut rules = base.clone();
        rules.reviews_rules.skip_labels = vec!["no-review".into()];
        assert!(base.queue_differs(&rules), "so is one changed rule");

        let mut nested = base.clone();
        nested.reviews_rules.filter.hide_drafts = true;
        assert!(
            base.queue_differs(&nested),
            "including one inside the filter"
        );

        let mut command = base.clone();
        command.reviews_command = vec!["true".into()];
        assert!(
            base.queue_differs(&command),
            "and the command, as it always did"
        );

        // And something that is none of the three does not spend a fetch.
        let mut other = base.clone();
        other.worktree_retention_days = 21;
        assert!(
            !base.queue_differs(&other),
            "an unrelated setting asks for nothing"
        );
    }

    #[test]
    fn a_config_sets_its_reviews_command() {
        let cfg: Config = serde_json::from_str(
            r#"{"main_checkout":"/tmp","reviews_command":["mise","run","reviews","--json"],
                "review_timeout_seconds":120}"#,
        )
        .expect("parse");
        assert_eq!(
            cfg.reviews_command,
            vec!["mise", "run", "reviews", "--json"]
        );
        assert_eq!(cfg.review_timeout_seconds, 120);
    }

    #[test]
    fn the_default_worktrees_dir_is_claude_worktrees_under_main() {
        let cfg = Config::default_for(PathBuf::from("/repo"));
        assert_eq!(
            cfg.worktrees_dir(),
            PathBuf::from("/repo/.claude/worktrees")
        );
        assert_eq!(
            cfg.worktree_path("inv"),
            PathBuf::from("/repo/.claude/worktrees/inv")
        );
        assert_eq!(cfg.worktrees_subdir_str(), ".claude/worktrees/");
    }

    #[test]
    fn a_custom_subdir_moves_the_dir_and_the_exclude_prefix() {
        let cfg =
            Config::parse(r#"{"main_checkout":"/repo","worktrees_subdir":".worktrees"}"#).unwrap();
        assert_eq!(cfg.worktrees_dir(), PathBuf::from("/repo/.worktrees"));
        assert_eq!(cfg.worktrees_subdir_str(), ".worktrees/");
    }

    #[test]
    fn a_subdir_that_normalises_to_nothing_or_has_a_dot_is_cleaned_at_parse() {
        let dir = |json: &str| Config::parse(json).unwrap().worktrees_dir();
        let prefix = |json: &str| Config::parse(json).unwrap().worktrees_subdir_str();
        // `""`, `"."` and `"./"` all normalise to nothing → the default, so the
        // worktrees dir never collapses onto main and the exclude prefix is never
        // `/` (which matches no porcelain path — the §2 sibling leak).
        for empty in [
            r#"{"main_checkout":"/repo","worktrees_subdir":""}"#,
            r#"{"main_checkout":"/repo","worktrees_subdir":"."}"#,
            r#"{"main_checkout":"/repo","worktrees_subdir":"./"}"#,
        ] {
            assert_eq!(
                dir(empty),
                PathBuf::from("/repo/.claude/worktrees"),
                "{empty}"
            );
            assert_eq!(prefix(empty), ".claude/worktrees/", "{empty}");
        }
        // A leading `./` is dropped, so `./wt` and `wt` mean the same thing and
        // the exclude prefix matches the paths git actually reports.
        let c = r#"{"main_checkout":"/repo","worktrees_subdir":"./wt"}"#;
        assert_eq!(dir(c), PathBuf::from("/repo/wt"));
        assert_eq!(prefix(c), "wt/");
    }

    #[test]
    fn only_the_claude_default_subdir_delegates_worktree_creation() {
        // `claude --worktree` always writes to `.claude/worktrees/`, so it can
        // only create a worktree the daemon will find when the two agree.
        let default = |sub: &str| {
            Config::parse(&format!(
                r#"{{"main_checkout":"/repo","worktrees_subdir":"{sub}"}}"#
            ))
            .unwrap()
            .worktrees_subdir_is_claude_default()
        };
        assert!(default(".claude/worktrees"));
        assert!(!default(".worktrees"));
        // A refused subdir falls back to the default, so it delegates again.
        assert!(default("/tmp/elsewhere"));
    }

    #[test]
    fn a_subdir_outside_main_falls_back_to_the_default() {
        // The container mapping, the exclude and path attribution all assume
        // worktrees sit under main, so an absolute or climbing path is refused.
        let dir = |sub: &str| {
            Config::parse(&format!(
                r#"{{"main_checkout":"/repo","worktrees_subdir":"{sub}"}}"#
            ))
            .unwrap()
            .worktrees_dir()
        };
        assert_eq!(
            dir("/tmp/elsewhere"),
            PathBuf::from("/repo/.claude/worktrees")
        );
        assert_eq!(dir("../escape"), PathBuf::from("/repo/.claude/worktrees"));
        assert_eq!(
            dir("wt/../../escape"),
            PathBuf::from("/repo/.claude/worktrees")
        );
    }

    /// The three cases that decide whether the warning is worth having: a typo is
    /// named, a real key is not, and the list is not hand-written.
    #[test]
    fn a_config_key_this_build_does_not_know_is_named() {
        let keys = |raw: &str| {
            let cfg = Config::parse(raw).expect("a stale key still loads");
            unknown_keys(raw, &cfg)
        };
        // The shape this exists for: one letter out, and serde says nothing.
        assert_eq!(
            keys(r#"{"main_checkout":"/repo","upstream_rfe":"origin/main"}"#),
            vec!["upstream_rfe".to_string()]
        );
        // The real spelling, and every other key the file may carry, stays quiet.
        assert!(keys(r#"{"main_checkout":"/repo","upstream_ref":"origin/main"}"#).is_empty());
        assert!(keys(r#"{"main_checkout":"/repo","env_source":"none","port":7777}"#).is_empty());
        // `host_origin` is `#[serde(skip)]`, so the file cannot set it — being told
        // so is right, and it is the half a hand-written list would have got wrong.
        assert_eq!(
            keys(r#"{"main_checkout":"/repo","host_origin":"http://x"}"#),
            vec!["host_origin".to_string()]
        );
        // Sorted, so the sentence reads the same twice.
        assert_eq!(
            keys(r#"{"main_checkout":"/repo","zzz":1,"aaa":2}"#),
            vec!["aaa".to_string(), "zzz".to_string()]
        );
    }

    #[test]
    fn an_old_config_without_a_worktrees_subdir_gets_the_default() {
        let cfg: Config = serde_json::from_str(r#"{"main_checkout":"/repo"}"#).expect("parse");
        assert_eq!(cfg.worktrees_subdir, PathBuf::from(".claude/worktrees"));
    }

    #[test]
    fn a_fresh_config_talks_to_github_and_asks_for_no_review_command() {
        // GitHub is where the PRs are for most repos and the only impl there is.
        // The empty queue command is the more interesting half: it used to name an
        // ejected `reviews.js`, and a path in the file is exactly what made that
        // default undefaultable — it pointed at a node script, and the node a
        // launcher-started daemon finds is not the one a shell finds. Empty now
        // means the daemon answers for itself.
        let cfg = Config::default_for(PathBuf::from("/tmp/x"));
        assert_eq!(cfg.forge, ForgeKind::GitHub);
        assert!(
            cfg.reviews_command.is_empty(),
            "a fresh config must not name a command: {:?}",
            cfg.reviews_command
        );
    }

    /// A checkout reached through a symlink has to resolve to the real path, or
    /// hook attribution silently stops working: `PostToolUse` resolves the edited
    /// path, and comparing that against an unresolved workspace root matches
    /// nothing, so the edit never reaches the changed-files pane. Only `--main`
    /// was resolved before; a `config.json` checkout was not.
    ///
    /// macOS makes this ordinary rather than exotic — `/tmp`, `/var` and `$TMPDIR`
    /// are symlinks into `/private`.
    #[test]
    fn a_checkout_reached_through_a_symlink_resolves_to_the_real_path() {
        let base = std::env::temp_dir().join(format!(
            "orchd-symlink-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let real = base.join("real-checkout");
        std::fs::create_dir_all(&real).expect("mkdir");
        let link = base.join("via-link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        let cfg = Config::parse(&format!(
            r#"{{"main_checkout":"{}"}}"#,
            link.to_string_lossy()
        ))
        .expect("parse");

        let expected = std::fs::canonicalize(&real).expect("canonicalize");
        assert_eq!(
            cfg.main_checkout, expected,
            "the symlink must be resolved, or hook paths match no workspace"
        );
        // And the derived paths inherit it, which is the point — those are what
        // `workspace_for_path` compares against.
        assert!(cfg.worktrees_dir().starts_with(&expected));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_checkout_that_does_not_exist_is_left_as_written() {
        // `validate` is what complains about a missing checkout, and it should
        // name the path the user wrote rather than something rewritten here.
        let cfg = Config::parse(r#"{"main_checkout":"/nope/not/here"}"#).expect("parse");
        assert_eq!(cfg.main_checkout, Path::new("/nope/not/here"));
    }

    #[test]
    fn state_lands_where_the_platform_keeps_it() {
        let dir = default_config_dir(Path::new("/home/someone"));
        if cfg!(target_os = "macos") {
            assert_eq!(
                dir,
                Path::new("/home/someone/Library/Application Support/orchd"),
                "a Mac keeps application state in Library, not ~/.config"
            );
            // The space is one path component, not two. Anything that hands this
            // to a shell must quote it (`hooks::sh_quote`).
            assert_eq!(dir.file_name().unwrap(), "orchd");
            assert!(dir.to_string_lossy().contains("Application Support"));
        } else {
            assert_eq!(dir, Path::new("/home/someone/.config/orchd"));
        }
    }

    /// First run, a configured project, and a project that moved.
    ///
    /// Three answers from one function, and the app reads them very differently:
    /// `Some` starts the daemon, `None` shows the **folder picker**. So a config
    /// that is merely inconvenient must never come back `None` — that is the
    /// failure this repo has already paid for twice, once on a tracker name and
    /// once on a config the parser refused, and both times it looked like a
    /// project nobody had ever opened.
    ///
    /// The moved-checkout arm is the one that has to keep returning `None`: the
    /// path in the file is gone, so there is nothing to serve and the picker is
    /// the right answer.
    #[test]
    fn a_config_answers_first_run_a_project_or_a_project_that_moved() {
        let dir = crate::testutil::scratch("existing");
        let file = dir.join("config.json");

        assert!(
            Config::existing_at(&file).is_none(),
            "no file at all is first run"
        );

        let repo = crate::testutil::scratch_repo("existing-repo");
        std::fs::write(
            &file,
            format!(r#"{{"main_checkout":{:?}}}"#, repo.to_string_lossy()),
        )
        .unwrap();
        let cfg = Config::existing_at(&file).expect("a real checkout is a configured project");
        assert_eq!(cfg.main_checkout, repo.canonicalize().unwrap());

        // The checkout moves. The file still parses, and the answer is still the
        // picker rather than a daemon serving a directory that is not there.
        std::fs::remove_dir_all(&repo).unwrap();
        assert!(
            Config::existing_at(&file).is_none(),
            "a config naming a checkout that moved must not start a daemon"
        );

        // And a file this build cannot parse is *not* silently dropped as first
        // run before `migrate` has had its go: the migration runs first, which is
        // what stops one unreadable key costing every hand-tuned setting.
        std::fs::write(&file, "{ not json").unwrap();
        assert!(
            Config::existing_at(&file).is_none(),
            "unparseable is first run, with a warning"
        );
    }
}
