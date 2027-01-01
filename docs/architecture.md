# How it works

The shape of the running system: what the host owns, what each daemon owns, and
where a session's state comes from. [README.md](../README.md) is what it does;
[CLAUDE.md](../CLAUDE.md) is what will bite you while changing it.

- **A host, and a daemon per checkout.** `desktop/` is a
  [Tauri](https://v2.tauri.app/) v2 shell that runs `host::serve` on a loopback
  port, spawns one `orchd` child per open checkout, and points the webview at the
  host. The page comes from the host; every `/api/*` call goes to the checkout's
  own child, which mints its own token. No sidecar, no fixed port, nothing left
  running. The window is
  frameless and the web UI draws its own titlebar (real traffic lights on macOS);
  window controls go over the same authenticated HTTP as everything else, never
  Tauri IPC.
- **A phone gets one list over every checkout.** The host follows each child's
  `/ws/events` and folds the snapshots into the session list (`session_list.rs`),
  whose revision moves only when it would draw differently. What a phone may ask is a
  list of methods (`phone.rs`), each of which names its checkout and is answered by
  that checkout's own daemon. `relay/` puts the host on a relay (Happy's server) as one
  machine, and passes on what a paired phone seals for it; `POST /api/host/phone` is the
  same call without one. **The relay is not trusted**: it never sees the secret in the
  pairing code, and it cannot change, redirect or repeat a request.
  When a session stops and nobody is at the desktop, the host notifies the phone itself
  (`relay/push.rs`), because the relay can only push to Happy's own app.
  The app itself is `phone/`, a static site with no build step but a list of its files
  (`tools/phone-site.mjs`). It takes the row's words and colours from `web/js/`, so the
  phone and the rail cannot say different things of one session.
- **Sessions are the daemon's.** It never adopts a shell-started session — that
  exactness is the point. Claude Code is told the daemon's id with `--session-id`,
  so one value correlates the row and the hooks. Codex names its own conversation
  and takes no id, so the daemon learns that name from the first hook and keeps it
  beside its own (`agent.rs`). Antigravity is the same.
- **Hooks drive the state.** The agent's hooks (`SessionStart`, `PostToolUse`,
  `Stop`, `SessionEnd`, …) POST to the daemon, which is how a row knows whether it
  is working or waiting. One set of handlers serves every agent: Codex
  adopted Claude Code's payloads, and Antigravity's are translated (`agy.rs`).
  Claude Code reads a settings file the daemon writes, which *merges* with the
  repo's own, so your project hooks keep firing. Codex takes the same hooks as `-c` overrides per
  invocation, and runs each one only when it is trusted by hash (`codex.rs`).
- **Worktrees.** The daemon makes the tree, at whatever layout your repo uses: it
  asks your repo's `WorktreeCreate` hook first and adopts what that hook made, cuts
  its own with `git worktree add` when the hook declines, then starts a session
  *in* the tree. It used to hand the cut
  to `claude --worktree` at Claude Code's own layout, which pinned that session into
  worktree isolation — and that pin refuses writes as well as git, so a scratch dir
  shared into the tree by symlink could not be written from either side of the link.
  The isolation the daemon needs instead is its own, on the agent's Bash, and it is
  git-only: see the push guard below. Teardown is a seven-check preflight, then your
  repo's `WorktreeRemove` hooks, then `git worktree remove`. Never `rm -rf`, because
  a worktree is full of symlinks into main.
- **The review flow.** The rail's `handle` button starts `/orchd:handle-review`
  in a pane: one agent in the PR's worktree, reading the threads, applying what is
  right, asking you about the rest, and drafting replies it posts through its own
  `gh` only on an explicit go. The daemon writes nothing to GitHub but the labels an
  automation rule changes. Resolving a
  thread stays your button, by design. There was a second flow, an overlay of
  cards over one review session; it was removed.
- **`fix-pr` starts by hand, or by a rule you switched on.** The guards that protect
  the machine and the repo hold for both (authorship, one run per PR, a busy branch,
  the push guard below). The built-in automatic trigger is gone. A rule on the
  automations page is the press given beforehand: its conditions must all be true, it
  gives up on red checks after some tries, and it never types into a session you have
  open.

The web UI is compiled into the binary with `include_str!`, so it can never drift
from the daemon serving it — and a change under `web/` needs a rebuild.

## The review loop

This is what the app is for. A PR row carries the verb that its state calls for,
and pressing it starts an agent in that PR's worktree:

- **`handle`** — threads are waiting. `handle-review` runs in a pane you watch and
  can take over: it judges each thread, applies what is right, asks you about the
  rest with a blocking question, and drafts the replies.
- **`fix`** — the checks are red. `fix-pr` takes the base branch in, fixes the red,
  amends, pushes and watches CI until it settles.
- **Where a session already holds the branch**, the press hands the job to that
  session as a typed turn rather than starting a second one.

While a run is live the row reads `handling` or `fixing`, and pressing that takes
you to the session doing it.

**Nothing goes out without a separate go.** That rule is in each skill rather than
in a setting, so it holds whichever agent runs it:

| Skill | What it does | What it will not do |
| --- | --- | --- |
| `handle-review` | works a PR's threads in a pane, drafts each reply, and files a story for a fair point that is out of scope | post anything without an explicit go; resolve a thread |
| `fix-pr` | takes a red PR green: base in, fix, amend, push, watch CI | comment, re-request a review, open or merge a PR |
| `orch` | reaches the daemon from inside a session: ask a blocking question, start a second session, list what is running before touching a branch | reach GitHub; the daemon's own guard decides the rest |

**Marking a thread resolved stays your button, by design.** The agent answers; the
reviewer decides the answer was enough.

## The module map

Four crates, split so `cargo` enforces the layering rather than a script counting
it. Each depends only on the ones above it; [`crate-split.md`](crate-split.md) has why, what it
cost, and why the runtime core is still one crate.

```
crates/orchd-base/    the primitives. Nothing here may import anything below.
  git/            every git call, one file per seam: exec (the timed runner),
                  status, refs, unpushed, worktree, bank, review
  pty.rs          portable-pty host, and the scrollback ring every pty keeps
  screen.rs       an agent's screen, read for the draft in its prompt box
  typist.rs       types a line into that box and puts the draft back after it
  proc.rs         run a child with a deadline, portably (no coreutils `timeout`)
  child.rs        the protocol for a checkout's daemon: launch, ready line, observer
  atomic.rs       write-and-rename for every durable file, and setting aside one
                  that will not parse
  model.rs        the shared value types: ChangedFile, FileSet, DiffFile, Bank
  guard.rs        the git rules (push blast radius, reach), run by `orch guard push`
  edit.rs         file read/write with containment and conflict detection
  headroom.rs     the pre-spawn resource check every session goes through
  install.rs      which packaging put this binary here: mise, brew, apt, a file
  window.rs       Chrome, and the handle the desktop shell registers
  timing.rs       per-start phase lines: exec counts, share of the time, slow git
  secret.rs       one fresh token, and the leaf that broke a cycle to get here

crates/orchd-repo/    one checkout, described. No session state lives here.
  config.rs       config file, defaults, the tracker and its credential
  launch.rs       the environment and argv a session's process is built with
  agent.rs        which agent a session runs, and its argv
  agy.rs          Antigravity's flags: its folder of hooks, its worktrees' trust
  codex.rs        Codex's hooks as -c overrides, their trust, its rollouts
  forge/          the Forge seam, reads only: trait + dispatch (mod.rs), agnostic
                  model (model.rs), the GitHub impl (github.rs)
  diff.rs         numstat, hunk parsing, word-level LCS
  overlap.rs      files two workspaces both changed, and whether git can merge them, or a tree with upstream
  patch.rs        what git says changed: the numstat parser and the dirty list
  tracker/        the Tracker seam, reads only: trait + dispatch (mod.rs), and
                  shortcut.rs, the one tracker the daemon can read itself
  skills.rs       the vendored skills in skills/: a plugin dir for Claude Code's
                  --plugin-dir, the same set as instructions for Codex
                  and in Antigravity's folder
  reviews.rs      review queue: the built-in GitHub search, or reviews_command
  env_source.rs   where a session's own variables come from: mise or direnv, per spawn
  migrate.rs      repairs a config this build could not otherwise read
  instance.rs     the one-daemon-per-checkout flock
  machine.rs      what the daemon needs from the machine, warned about at boot
  logging.rs      the file log, since a launcher-started app has no stdout

crates/orchd/         the runtime core: the `orchd` library, what the daemon knows.
  api.rs          HTTP surface and the origin/token guards
  model.rs        Workspace / Session / Process, State, ArchiveState
  preview.rs      the file pane's html preview: a sandboxed frame's token and route
  relocate.rs     the swap, the move out of main, and the conversation that travels
  carry.rs        every other move of main's branch — parking, a PR flow freeing
                  main, a switch onto a PR — and the steps all moves share
  locate.rs       where a PR's branch is: someone else's, a worktree, main, nowhere
  push.rs         what an agent is told when it pushes: restack, order, upstream, base
  queue.rs        what the page stages for a session's agent and one Send hands it
                  (Refine); a file per session
  restack.rs      the upper branch of a stack follows the one under it, and leaves it on a merge
  restart.rs      respawn sessions in place on the installed agent, each when idle
  lifecycle.rs    resume and wake a session, and whether a tree is free to start one in
  sleep.rs        quit agents idle at their prompt to give memory back; resume them later
  review_api.rs   the PR routes that start work, and the file pane's reads and
                  writes
  state.rs        the daemon's owned state, reconcile, durable writes; state/ holds
                  its parts: view (the snapshot), stack, main_claim, inbox, draft, keys, session_prs
  store.rs        session record persistence, orphan reaping
  thread.rs       a transcript read as a chat, a page at a time
  sender.rs       which device sent a line, the draft they share, and the replies an
                  agent suggests
  spawn.rs        session / worktree / process spawning
  elsewhere.rs    orch new --project: find another checkout through the host and
                  start the session there, after the person said yes
  worktree.rs     cutting a tree through the repo's own hook; teardown preflight,
                  archive, revive, removal
  spare.rs        the pool of one: a worktree cut before anybody asks for one
  triage.rs       the handle-review spawn, and the gates a worktree must pass
  trigger.rs      automations: the rules, what changed between two polls or passed on
                  the clock, whether the conditions hold, and the last runs
  trigger_date.rs the days a rule on the clock starts on
  trigger_run.rs  carrying one out: the facts the conditions ask for, and the start
  trigger_reviews.rs keeping a few reviews prepared, the next on a finish
  trigger_look.rs asking the tracker, for the rules about stories
  trigger_api.rs  the automations page's routes
  fix_pr.rs       automation state, the fix-pr guard table, a run's verdict
  refine.rs       a session's refinement: rounds of questions the agent writes and the
                  page answers through the queue
  review_tab.rs   a walkthrough's board: chapters, findings, questions, the talk and the
                  draft, and what may be posted
  review_tab_api.rs its routes, the page's and the agent's
  update.rs       both upgrade bars and the launch offer: is the agent behind,
                  and what this install's own upgrade command is, so the app can run it
  health.rs       a managed process's output → health
  names.rs        the worktree names the rail offers

crates/orchd-serve/   the daemon: the server, and everything it starts.
  lib.rs          start, the router, the pollers, startup recovery
  host.rs         the page, the asset routes, the checkout list, the window commands
  launch_update.rs the update offered at launch, before any checkout starts
  link.rs         orchestrator://open?file=… links, and a second launch handing one over
  ping.rs         the daily usage ping: install id, version, platform
  hooks.rs        hook receiver and the generated settings file
  loopback.rs     one HTTP request to the host or a checkout's daemon
  session_list.rs every open checkout's sessions as one list, and its revision
  phone.rs        the methods a phone may call, each to its checkout's daemon
  relay/          the host on a relay: pairing, the connection, a request once
    keys.rs         what is sealed, in the layouts of Happy's clients
    wire.rs         the few Socket.IO packets, as text
    push.rs         a notification on the phone when a session stops and nobody is here
  siblings.rs     the other open projects, read-only: who sleeps there, which port
  voice.rs        the record button's host half: its models, their fetch, the recording
  ws.rs           event stream + pty attach
  firstrun.rs     judging a folder, reading a repo, writing its config, the recents
  main.rs         the `orchd` binary; bin/orch.rs is the `orch` CLI a session gets

web/            the SPA (vanilla, xterm.js vendored) — one module graph under js/,
                booted by app.js; the *.d.ts files are generated from the Rust
                structs, one per crate that exports any
phone/          the phone's app: keys and socket to the relay, host.js for what the host
                says, chat.js and list.js for the two screens, sw.js for offline
desktop/src/    the Tauri shell: main.rs (window, boot, splash), launcher.rs (the
                .desktop entry and the macOS .app bundle), login_path.rs (the
                login shell's PATH, adopted before the runtime exists), voice.rs
                (the record button's capture, macOS only)
```

