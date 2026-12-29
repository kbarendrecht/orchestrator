# Configuring it for your repo

Every setting the daemon reads, what it defaults to, and why. The
[README](../README.md) is what the app does.

The defaults ask nothing of the repo you point at: no review-queue command, no
managed processes, no tracker. You get the session board, PR pane, diff viewer and
worktrees on a bare `{ "main_checkout": "…" }`, and you turn the rest on as your
repo can support it. Everything here is editable in the settings panel and written
back to `config.json`; changes take effect on restart.

| Setting | Default | What it is |
| --- | --- | --- |
| `upstream_ref` / `upstream_remote` | `origin/HEAD`, `origin` | the base every diff and worktree is measured against. On a **fork workflow** — an `upstream` remote beside `origin` — a first run detects it and writes `upstream/<default branch>` instead, so there is nothing to set by hand. |
| `reviews_source` | `default` | where the review pane's rows come from: `default`, `custom` or `command`. `default` is `custom` with no rules applied, so the panel shows the same fields for both and switches to `custom` when one is changed. Absent means what it used to: a command if `reviews_command` is set, the default queue otherwise. |
| `reviews_rules` | *(empty)* | what `custom` lists and how it ranks. See below. |
| `reviews_command` | *(empty — the built-in queue)* | argv printing the review queue as JSON. See below. Used when `reviews_source` is `command`. |
| `review_prompt` | *(empty — `/orchd:review {pr}`)* | what *review* in a review queue row's menu types as the session's first line, to use a review the repo already has. `{pr}` is the PR number; without it, the number goes at the end. |
| `handle_review_prompt` | *(empty — `/orchd:handle-review {pr}`)* | the same, for the review button on your own PR: what it types to handle the PR's review threads, in a new pane, a live session on the branch, or a sleeping one's inbox. |
| `main_processes` | *(empty)* | long-running processes shown in the drawer. See below. |
| `tracker` | `none` | the tracker's MCP server, which every session the daemon spawns is allowed, so `handle-review` can file a story for a point that is fair but out of scope. Its token is **not** a config key — set `ORCHD_TRACKER_TOKEN` in the daemon's environment, or let `env_source` read the checkout's own. It also needs the repo to declare a matching **MCP server** — see below. |
| `env_source` | `mise` | which tool is asked what a session's own directory exports — `mise`, `direnv`, or `none`. Config file only, not in the settings panel. See below. |
| `default_language` | `English` | the language the agent *writes* replies in when the thread does not settle it. Prompts and code stay English regardless. |
| `worktree_retention_days` | `60` | remove the worktree of a conversation not worked in for this many days, hourly, and one that no conversation points at at all. Age is the transcript's last write, not the session's start, so a conversation you kept open for weeks is not old the day after you stop; an orphaned tree is dated by its own directory. **The tree, never the row**: the session stays in the rail and a resume rebuilds the tree, so this reclaims disk rather than losing work, and it removes nothing the teardown preflight would refuse — a dirty tree, an unpushed commit, a live session or a running process all keep it. `0` turns it off. It exists because `claude --worktree` removes its own tree when its session ends and never gets to: the daemon owns the pty and kills it. |
| `sleep_idle_after_minutes` | `60` | quit an agent that has sat idle at its prompt for this many minutes, in an open project too. Its row stays and says sleeping, and Resume in its pane, an unfold or a message from another session picks the conversation up again. Idle counts from its last state change or keystroke. Anything it left running in the background keeps it awake: a shell such as a dev server, a monitor, a background agent, a `/loop` or cron, and a `! command` still running. On Linux, under 1500MB available it does not wait, and nothing keeps an agent awake: one goes every 5 seconds until there is room again, cheapest first (at its prompt, holding a question, with background work, mid-turn) and the longest idle among equals. A wake refused for low memory leaves it asleep. `0` never quits them. Editable in the settings panel. |

The table above is the set most repos touch. The rest are operational, and most
repos leave them at the default:

| Setting | Default | What it is |
| --- | --- | --- |
| `main_checkout` | *(required)* | the privileged checkout the daemon manages. The one key with no default; the folder picker writes it on first run. |
| `worktrees_subdir` | `.claude/worktrees` | where worktrees live, relative to `main_checkout`. Point it at the same place a repo's own `WorktreeCreate` hook puts them, so the daemon recognises its own worktrees. Kept relative and inside main on purpose. |
| `port` | `7777` | the loopback port the daemon serves the SPA and API on. Never bound to anything but `127.0.0.1`. |
| `repo` | *(derived)* | `owner/name` override, when it cannot be read off the upstream remote. |
| `github_token_file` | *(none)* | a `0600` file holding a read-only GitHub token, outside the repo. An alternative to `ORCHD_GITHUB_TOKEN` or `gh auth token`. Reads only: the labels an automation rule changes go through `gh`, with your login. |
| `worktree_processes` | *(empty)* | managed processes for worktree workspaces, the counterpart to `main_processes`. Empty means a shell is opened on demand instead. |
| `poll_seconds` | `300` | how often the PR poll runs. One query per period, negligible against the API budget. |
| `review_timeout_seconds` | `240` | ceiling for a configured `reviews_command` before the poller gives up on it. The built-in queue is one bounded `curl` and does not read it. |
| `protect_base` | `true` | guard a push to the base branch (the one `upstream_ref` names). A Claude Code session is asked first, through Claude Code's own permission prompt; a Codex session and the daemon's own push are refused. Turn it off for a project that commits straight to its main branch, where the base is the branch every push goes to. A force push still needs a lease and a remote branch still cannot be deleted. Read at start; editable in the settings panel. |
| `capture_url` | none | the project's running dev server, `http://localhost:5173`: the page `orch refine capture` saves when it is given no address. No default, because which port and which path is the repo's business; unset, the refine skill asks once. Config file only. |
| `walkthrough_preview` | `false` | start a review as a walkthrough on its own Review tab: the PR in chapters, then the review `review_prompt` names, with each finding in its chapter, and a screenshot over the code where the change is seen on a screen and one can be had. Nothing is posted before you press Post there, and the session closes once it is. A PR you reviewed before opens on its open points, without the overview. An automation can start one too, and keep `walkthrough_count` prepared. Read at start; editable in the settings panel. |
| `walkthrough_language` | *(unset, English)* | the language a walkthrough explains a PR in: chapters, findings, questions and answers on the Review tab. Code keeps its own, and comments for GitHub follow the review's own rules. The next walkthrough takes a change. |
| `walkthrough_count` | `2` | how many reviews an automation on *Reviews wait on me* keeps open, the one you are reading included. A change applies at once: more start, fewer lets the open ones finish. |
| `allow_several_in_main` | `false` | let main hold more than one live session. Off because one checkout is one working tree and one git index: two agents there share both, the changed-file pane merges their edits without saying who wrote what, and one agent's `git add` stages the other's work. Moving main's checkout still refuses while any session is live in it. Editable in the settings panel. |
| `default_agent` | unset | what a plain `+` starts when Claude Code and Codex are both installed: `"claude"`, `"codex"`, or unset for the one picked last. One that is not on PATH falls back to the last pick. Editable in the settings panel. |
| `auto_resume` | `true` | relaunch sessions that were live when the daemon last went down, with `--resume`, so a crash costs the scrollback rather than the conversation. |
| `forge` | `github` | which forge the repo lives on. Only GitHub is implemented, and the key is the seam a second one would be added behind — not a config switch that would turn one on. `crates/orchd-repo/src/forge/mod.rs` lists the four things that sit outside the trait and would have to move first. |

An **unknown key is named and then ignored** — a misspelling does not error, it
just leaves the default in force, and the daemon says which key it did not know
on the `WARN` line at start-up. Ignoring it is deliberate: a config this build
rejects costs you the daemon, and an old file with a stale key must still load.

## The review queue

The daemon builds one itself, so the pane works on a fresh install with nothing
configured: it lists every open PR somebody else wrote, using the same token and
the same `curl` the PR pane already uses. No script, no `node`, no `gh`.

- **The `all` / `asked` word in its header narrows it** to the PRs GitHub has your
  review requested on (`review-requested:@me`, a team you are in included).
  Remembered per browser. `all` is every open PR somebody else wrote: you cannot
  review your own, and the PR pane above holds those. The word is offered only
  where it would narrow something, so a queue configured `requested_only` does not
  show it.
- **Requested first, then age**, oldest first within each. How long somebody has
  waited is true whatever a team's labels mean.
- **Amber means you were named.** A request to a team you belong to stays grey and
  says `team`.
- **Draft, conflicting and failing rows sink** below a "not reviewable" fold. They
  are waiting on their author.

**Narrow and rank it without leaving the daemon.** Set `reviews_source` to
`custom` and `reviews_rules` says the rest, in Settings → Git or in `config.json`:

```json
"reviews_rules": {
  "filter": {
    "labels_any": ["needs-review"],
    "hide_drafts": false,
    "hide_blocked": false,
    "requested_only": false
  },
  "high_labels": ["security"],
  "low_labels": ["chore"],
  "skip_labels": ["no-review"],
  "asked_of_me": "above",
  "asked_of_team": "above"
}
```

- **The two asks are placed separately.** `asked_of_me` is somebody picking you by
  name; `asked_of_team` is somebody picking a group you are in, which anybody in it
  may take. Each is `top`, `above` or `normal`. Both default to `above`, which is
  the one band they shared before this existed, so an unconfigured queue is
  unchanged.
- `high_labels` lifts a PR above the rest, over an ordinary request. `low_labels`
  sinks it to the end, still shown. `skip_labels` drops it — **the only exclusion
  list there is**, so there is never a question of which one the pane obeyed.
- **A lift wins over a sink.** Top-placed ask, then `high_labels`, then an ask at
  `above`, then everything else, then `low_labels`. So a chore label does not bury
  a PR somebody asked you to look at; set that ask to `normal` if you want it to.
- **Where two lists name one label**, `skip_labels` wins over both others and
  `high_labels` wins over `low_labels`. A label in `labels_any` *and* `skip_labels`
  is a queue that can hold nothing, and it holds nothing.
- `hide_drafts` and `hide_blocked` do not overlap: a draft is one of the three
  blockers, so `hide_blocked` would otherwise have hidden drafts and made the
  other flag invisible.
- Every field empty is the built-in queue exactly, so switching to `custom` and
  saving nothing changes nothing.
- **Toggles rather than a search string, because a search string is one forge's
  grammar.** What a checkout configures is the question — who wrote it, what is it
  labelled, is it ready — and each forge answers in its own words. `reviews.rs`
  does the translating for GitHub, into the search where GitHub can express it and
  over the rows it already parses where it cannot.

**Your team's ranking wins if you have one.** Point `reviews_command` at anything
that prints the JSON in [`reviews-json.md`](reviews-json.md) and the
built-in never runs. A non-zero exit shows the pane as *degraded* with its own
stderr, deliberately distinct from "no reviews": silently showing an empty queue
when the source is broken is what would cost a colleague a day.

## Filing stories in a tracker

With `tracker` set, `handle-review` can file a review point that is fair but out of
scope as a story, and answer the thread with its id. The agent reaches the tracker
over MCP, so three things have to line up:

- **`tracker` is one shape:** `{"mcp_server": "shortcut", "token_env":
  "SHORTCUT_API_TOKEN"}`. `token_env` is optional — name it and the daemon pushes
  that variable into the session's environment instead of the server
  authenticating itself. An older file's `host` is still accepted and ignored.
- **`.mcp.json` declares a server named by `tracker.mcp_server`.** The daemon
  approves that one server for the sessions it spawns, never all of them.
- **A tracker skill** (`.claude/skills/*/SKILL.md`) holds the team id, the
  workflow state and the story type. Those are yours, which is why they are not
  settings.

Get the server name wrong and Claude Code drops it **silently**: the tool is
simply absent mid-review. The daemon checks at boot and says so.

## The environment a session gets

A session gets the daemon's environment plus whatever `env_source` says the
session's own directory exports — `mise env --json` or `direnv export json`, per
spawn, in that directory.

That second half is not optional in practice. The daemon's environment is
whatever started it, and a desktop launcher's holds no checkout's variables at
all — so an `.mcp.json` header or a tool a session shells gets the empty string
and fails in its own words.

Every failure is silent by design: no tool, no config, unreadable output, and the
session starts with what it had. An **untrusted** `mise.toml` is the one case that
logs a warning, because the variables exist and the session is not getting them —
a fresh worktree is a new path, so `mise trust` belongs in your repo's
`WorktreeCreate` hook. Set
`env_source` to `none` if the daemon already has everything.

With `mise`, Claude Code has to have a version in that directory, or a session finds
only mise's shim and exits at once. Opening a project with `mise` picked runs
`mise use -g claude-code@latest` when it has none, and the open screen says so first.
For a project that is already open, the daemon warns at start with that command.

## Worktree hooks

The daemon cuts and removes worktrees itself for PR worktrees, resumes and
relocated layouts. It runs your repo's own hooks around that.

**Creating.** Your repo's `WorktreeCreate` hook is asked first and the daemon
adopts the tree it printed, then puts that tree on the branch it needs; every way
that can decline falls through to the daemon cutting its own. The daemon runs no
setup scripts of its own on top. Nothing stands in for `SessionStart` either,
which fires for a daemon-cut tree by itself, so whatever your repo hangs off that
event still runs.

**Removing.** Teardown runs your repo's `WorktreeRemove` hooks, then `git worktree
remove` and `git worktree prune`, which no-op when the hook already did the job.
The hook gets the input Claude Code gives it, the path under `worktree_path`, so
one hook serves both. A
refusal is reported as it stands: never `--force`, never a recursive delete, since
a worktree can hold symlinks back into main and following them destroys the main
checkout.

## Declaring a managed process

A managed process is a long-running command for the main checkout — a build
watcher, a container stack — with the output patterns that decide whether the rail
reads it as healthy or failing:

```json
"main_processes": [{
  "name": "watch",
  "command": ["npx", "ng", "build", "--watch"],
  "failure_patterns": ["Error:", "ERROR in", "error TS"],
  "ok_patterns": ["bundle generation complete"],
  "autostart": false
}]
```

`ok_patterns` is the part worth getting right: it is what *clears* a failure. A
watcher whose success line is missing from the list leaves the rail stuck on
`build failing` after you have already fixed the compile.

**`stop_command`, when the command is a client rather than the process.** Empty
for anything ordinary, where killing the pty kills the process. Set it where that
is not true:

```json
"command": ["docker", "compose", "exec", "-T", "assets", "pnpm", "run", "build-watch"],
"stop_command": ["docker", "compose", "exec", "-T", "assets", "pkill", "-f", "build-watch"]
```

`docker compose exec` runs the watcher **inside the container**, and docker does
not signal it when the exec client goes away — so every start stacks another one
up in there, with nothing reaping them. The stop command runs in the workspace's
directory, bounded, immediately *before* the pty is killed, on every path that
means stop: the drawer's close, a restart, and the daemon shutting down. A failure
is logged and the pty is killed anyway.

