# Working in this repo

`orchd` is a Rust daemon plus a vanilla-JS SPA that hosts several Claude Code, Codex
and Antigravity sessions over one monorepo. **README.md** is what it does;
**docs/architecture.md** has the architecture and the module map; **TODO.md** has
what is open. Read it before proposing work: several obvious
ideas are already in there, with what has been tried and why the shape is what it
is. **[docs/automations.md](docs/automations.md)** is what was decided about automations.

This file is the rules. **`docs/traps/` is what each one cost** — the same entries
in the same order, with the incident, the measurement and the code behind them.
Read the group before working in it.

## Tools, not rules

**A rule nothing runs is a rule somebody will break, and the person who breaks it
will be whoever read this file longest ago.** So the standing move here is to turn
a rule into something that fails a build. Nearly every entry in *Things that will
bite you* was a rule first and cost a session before it became a check: the SPA's
module graph is a DAG because `dependency-cruiser` says so, `snapshot.d.ts` cannot
drift because `check-web` regenerates and diffs it, a fixture identity cannot be
committed because the pre-commit hook reads `git var`, `confirm()` cannot come
back because ESLint refuses the name, and a doc link cannot rot because
`check-docs` denies it — and, since the traps became an index over `docs/traps/`,
that the index and the files still carry the same entries and this file stays
under its word cap.

Two moves do most of the work: **deny rather than warn** (a warning is a rule
again — CI's `-D warnings` is what makes clippy a gate), and **regenerate, then
diff against the committed copy** (`snapshot.d.ts`, `THIRD-PARTY-RUST.md`).

**The bar is on refusing a tool, not on adopting one.** Two refusals do not count,
because both were used here and both were wrong:

- *"Nothing has gone wrong yet."* A gate's whole job is the failure that has not
  happened. An advisory against a crate in the bundle arrives without a commit; a
  `println!` in the library is invisible until somebody launches from a desktop
  entry and has no terminal. If the failure would be expensive and silent, that is
  the argument for the tool, not against it.
- *"Not evaluated."* That is a sentence to delete by running the thing. Every lint
  below took one command to measure. `await_holding_lock` was written off as
  unevaluated and turned out to be zero sites — free, and it stays zero.

A refusal has to name what was **measured**. The ones that qualify —
`clippy::indexing_slicing`, `cargo nextest`, ast-grep, pixel screenshots,
`localStorage` only in `core.js`, and anything only a Mac can check — are in
`docs/traps/gates.md` with their numbers, so nobody re-litigates them from the
doctrine alone.

What is left is cost, and cost is negotiable rather than disqualifying. The hook
runs only what the staged files could break, because a hook that is slow on a docs
commit teaches everybody `--no-verify`. A weekly job lives in `health.yml` rather
than `check.yml`, because "go and read an advisory" and "your commit is broken"
are different messages and mixing them teaches people to ignore the one that
matters.

When a rule truly cannot become a tool, say so where the rule is written, and say
what it costs.

## Build and run

```
cargo check --workspace             # the daemon and orchd-base
cargo test --workspace              # the whole suite, all in-tree
cargo fmt --all                     # the formatter, gated in CI and the hook
cargo clippy --workspace --all-targets   # what CI lints with, and it denies warnings
mise run check-web                  # type-check and lint the SPA + enforce its module graph
mise run check-docs                 # the doc comments' links, denied as warnings
mise run check-deps                 # advisories, licences, unused crates, spelling
mise run check-modules              # the daemon's module graph, held no worse
mise run check-ship                 # every binary the release must pack
mise run app-check                  # drive the real app: a session survives a restart
mise run page-check                 # what the rendered page must never show
mise run paint-check                # which panes rebuild while agents work
mise run hover-check                # does a hovered row survive a rebuild
mise run types                      # regenerate the four generated .d.ts, in the one safe order
mise run notices                    # regenerate THIRD-PARTY-RUST.md
mise run e2e                        # 79 flows against a real daemon
mise run relay-check                # a phone on a real relay, after a change in relay/
mise run phone-check                # the phone's app, `-- --webkit` for iOS's engine
mise run deflake                    # each flow 8x, to name the flaky ones
cargo run -p orchestrator-desktop   # the app, daemon embedded in-process
mise run shot                       # screenshot the running SPA (drives Chrome)
mise run sweep                      # reclaim stale build artifacts, here and in each worktree
mise run release                    # bump, push, wait for CI, tag, wait for the release
mise run release --retry            # re-cut a version whose release never published
```

**mise carries the toolchain and every task, and nothing in CI uses it.** An
inline task gets its arguments appended to its last line, not bound to `$1`, and
runs as POSIX `sh` on whatever machine cuts the release, so no GNU-only flags;
`CONTRIBUTING.md` has the rest.

**`cargo clippy --workspace --all-targets` is a gate.** CI denies its warnings,
and both flags matter. Green tests, `check-web` and e2e are not enough on their own.

**One daemon per checkout.** A second instance for the same checkout refuses to
start, so close the running app before `cargo run`.

## One repo is the test, not the specification

`orchd` is developed against a single monorepo, and almost every fact in this file
was learned there. That repo is the only live test there is, so **keep it working**.
But its arrangement is one arrangement, and a rule derived from it is a guess about
every other repo until something else confirms it.

The distinction to hold: what **Claude Code** guarantees is a contract, what **a
repo** happens to do is a convention. They are easy to confuse because only one repo
is ever in front of you. Plenty of what looks structural here is that repo's choice:
worktrees under `.claude/worktrees`, a base of `upstream/develop`, a `WorktreeCreate`
hook that cuts from a fixed ref and prints the path, worktree *setup* hung off
`SessionStart` because Claude Code has no post-create event, `mise` as the task
runner, `origin` as a fork with `upstream` as the real remote. Another repo may do
none of that, and a daemon that assumes it will be wrong quietly.

The failure this is written for is not a crash. It is a feature that works
everywhere it was tried and means nothing elsewhere: a code path reached only by a
layout nobody else has, or a guard reasoning about a hook the next repo puts on a
different event. Where a behaviour depends on the repo rather than on the daemon,
say so where it is written, and make the daemon degrade rather than insist.
`reviews_command` is that shape, configured per repo with a sensible default and
no opinion at all when it is unset. **The review
queue's default is the daemon's own now, and that is the lesson rather than a
detail**: it was a `node` script the daemon ejected, which could not be a default,
because a launcher-started daemon's PATH is not a shell's and the node it found
there was too old to run it. A default may only depend on what the daemon already
needs — here the GitHub token and `curl` the PR pane runs on.

Two practical rules. Read the repo's own configuration rather than a remembered copy
of this one's, which is why `upstream_ref`, `worktrees_subdir` and `tracker` are
settings. And before writing "the repo's X does Y" into a comment, check whether you
mean *this* repo; if you do, name it.

## Only what waits on you may ask for you

A signal that pulls you off the pane you are reading means one thing: an agent
that cannot move until you act — a question, a permission, a turn that ended on
you. Progress, retries, a run still going and a count of anything belong in the
pane that owns them. What reaches you leaves you only what the agent cannot do:
choose, consent, sign in. **Evidence is not consent**: green checks or a clean
review never post, push or merge on their own. An automation rule you switched on is
that consent, given beforehand.

This was decided by removal twice before it was written down: the attention bar
and a row's `N waiting on you` thread count (`docs/traps/ui.md`) each spent your
attention on a fact with a better home. So a new badge, toast, sound or bar
answers one question before it is built: what can you do here that the agent
cannot? If the answer is nothing, it is not a signal.

No lint can read that question, so it stays a rule, and the cost is that the next
signal is judged in review. The amber dot and the folded ask box are what to judge
it against.

## Things that will bite you

Every one of these cost something. The rule is here; what it cost is in
`docs/traps/`, one file per group, in the same order.

`mise run check-docs` holds this index and `docs/traps/` to the same entries, in
the same order and the same groups.

### The host, its children, and their state

[docs/traps/host.md](docs/traps/host.md)

- A checkout's daemon is a child process, and `crates/orchd-base/src/child.rs` is the protocol.
- A checkout's durable state lives in its own directory, and `ORCHD_CONFIG_DIR` is how it gets there.
- A migration that copies a list of files is a migration that loses the file nobody listed.
- The app is the host, and every checkout is a child `orchd`.
- First run is a screen, not a second application.
- The page is served by `host.rs`, not by the daemon.
- A child that will not start leaves one sentence, and it used to name nothing.
- A deadline checked after a blocking read is not a deadline.
- A buffer another thread is filling is empty when you read it, and a release paid for that.
- The checkout's daemon is a second binary, and building the app alone leaves it stale.
- One daemon per checkout, and the lock is an `flock` the kernel releases.

### The gates, and what each one caught

[docs/traps/gates.md](docs/traps/gates.md)

- The SPA is compiled in.
- There is a pre-commit hook, and it needs enabling once per clone.
- Splitting one working tree into several commits has two traps, and neither fails loudly.
- Only `tools/types.sh` writes the generated types, because any other run writes partial ones.
- Inserting a test can unregister the one next to it.
- `mise run check-web` is the SPA's gate, and it bites.
- ESLint answers what `tsc` structurally cannot: the promise nobody awaited.
- The SPA type-checks under `strict`, and getting there found two bugs.
- `catch (e)` gives you `unknown`, and `core.reason(e)` is the one answer.
- `mise run page-check` asserts what the page must never *show*.
- `mise run check-ship` asserts what a release would *pack*, which no test can see.
- Type-checking found bugs clicking around did not.
- A panic is denied where it can take the daemon down, and `clippy.toml` is why that became affordable.
- `health.yml` runs `cargo deny`, `cargo about`, `cargo machete`, `typos` and `zizmor` — on every push and weekly, in its own workflow.
- The doc comments are checked now, and they were not.
- `ctl(id)` is the one deliberate `any` in the SPA.
- `dpkg-deb -c` lists a package; only a container installs one.
- The update button is one chain, and every link had a test but the chain had none.
- A bar is a pill fixed over the panes, so a click near the top of one is a click on the bar.
- `cargo clippy --workspace --all-targets` is a gate, and both flags matter.
- A tool is refused only on a measurement, and these are the measurements.

### The SPA, the webview, and the two module graphs

[docs/traps/spa.md](docs/traps/spa.md)

- ES modules work in the real webview — measured, not assumed.
- The page holds one snapshot and one socket per checkout, and `snap` is the active one.
- A page served by a host is cross-origin to every child daemon.
- `orchd --host <checkout>…` is how the multi-checkout page gets driven without a screen.
- The SPA is a module graph, not a file.
- The daemon's module graph is a DAG now, and `mise run check-modules` refuses a cycle.
- A run's end is published, not dispatched by name.
- The module graph is a DAG, and it was made one on purpose.
- Each module needs a line in `module()` in `host.rs` and a rebuild.
- A pane's paint signature is the one guard with no check over half of it.
- `snap` is a live binding, and only `receive()` may replace it.
- Never rewrite an identifier across an SPA file with a regex.
- The app is WebKitGTK, not Chrome.
- WebKitGTK can take the whole process down, and the log used to say nothing at all.
- The DOM renderer is a WebKitGTK workaround, and only WebKitGTK's.
- Slow trackpad scroll in an agent pane is xterm's wheel maths, not the renderer.
- A window drag is the one call in this app that can abort the process, and it is guarded in two places.
- A pane with nothing on it says so in the middle, and a reconnecting one does not.
- `window.confirm`, `window.prompt` and `window.alert` do nothing in this app on macOS.
- A socket may freeze which checkout it serves, never where that checkout is.
- HTML5 drag-and-drop and the native drag destination cannot both be live on one webview.
- The splash is replaced, never pushed, and `Backspace` is refused outside a text field.
- The editable buffer is `web/js/editor.js`, and it writes to the workspace it read from.
- A modifier-click is a guess, so it may only jump when there is exactly one answer.
- A closed pty socket says nothing, so the daemon now says why it closed.
- A press that rebuilds its own row delivers no `mousedown` in WebKit.

### Claude Code, and what it guarantees

[docs/traps/claude-code.md](docs/traps/claude-code.md)

- A skill reaches a session through `--plugin-dir`, and that flag is per *invocation*.
- The daemon's session id is Claude's session id.
- Transcript paths slug both `/` and `.`.
- A transcript is keyed by session uuid, so two sessions in one directory do not interleave.
- A tracker is three config fields, and there is one way to write it.
- Session names come from an undocumented field.
- There is no findings log any more.
- Stopping a session is `kill_gracefully`, on every path.
- The open screen merges into `config.json`, never replaces it.
- A session's environment is not the shell's, and the gap is invisible.
- A transcript search that reads what a tool printed answers for every conversation.
- `PermissionRequest` says a prompt at once, and only a question may turn the row amber on it.
- An agent reports its state to the terminal, and orchd is the terminal.
- Antigravity resumes a conversation in the folder it began in, wherever you start it.

### Portability, and the processes the daemon spawns

[docs/traps/portability.md](docs/traps/portability.md)

- No `std::process::Command` and no `std::fs` on a tokio worker.
- Shelling out to coreutils is the other portability trap.
- `WorktreeCreate` is not a setup hook. It *is* the creation, and a daemon-cut worktree therefore never fires one.
- Paths are resolved at one boundary, and comparing across it silently fails.
- A `/proc` read is a portability bug that compiles.
- The daemon cross-checks for macOS; the app cannot.
- A mise install path is version-pinned, so never write one into a file that outlives the process.
- A missing `cwd` is not an error to `portable-pty` — it is `$HOME`.

### The daemon's machinery: hooks, worktrees, main, the stores

[docs/traps/daemon.md](docs/traps/daemon.md)

- Hooks are observers, not gatekeepers.
- Every hook finds its session, and the window where one did not is closed.
- The daemon no longer asks Claude Code to cut a worktree, and the isolation pin is why.
- Claude Code pins worktree isolation in the transcript, and the daemon clears it by writing to that same file.
- Opening a PR in a worktree can move main's branch out from under you
- Main goes back to base when the last session leaves it, and it takes the base back to do so.
- The drawer can hand a pane's output to the session, and the daemon owns *when*.
- A config this build cannot read is repaired on disk, not tolerated in memory.
- The changed-files pane's git verbs are drawn from `git status`, not from its own list.
- The rebase button banks a dirty tree, and never on `refs/stash`.
- One pty exit, one observer.
- Main's claim belongs to the session record, and a relocation reuses the id.
- Mutating a durable store carries its own write, and the compiler now says so.
- You cannot self-review your way to a testable review thread — use the fixture.
- The host's own file is `host.json`, and a hosted child must not write the host's files.
- A resume rebuilds a session's environment, so anything the daemon put there has to be re-handed.
- A spare worktree is a workspace with no session, and that is the shape the reaper hunts.
- Two `git worktree add`s at once fail on the config lock, and the spare pool made that reachable.
- The search honours `.gitignore`, and two kinds of ignored path are searched anyway.
- A session auto-resume has not reached yet is not live, and that is what `was_live` reads.
- A move of main is all or nothing, and the undo is the transaction.
- The editor's bound is the checkout, not the worktree, and `.git` is the one hole it must not leave.

### The e2e flows

[docs/traps/e2e.md](docs/traps/e2e.md)

- An e2e flow must make idleness a condition, not an assumption.
- `mise run e2e` needs no product change, because the agent is a PATH lookup.
- GitHub is two programs, and the write half is `gh`.
- A flow's own git races the daemon's, and the full suite hides it.

### The UI's contracts

[docs/traps/ui.md](docs/traps/ui.md)

- The keyboard map has a contract, and it is the reason the next binding is obvious.
- `page-check --mac` ran the Linux branch for its whole life, because of one letter.
- The ask box folds, and never dismisses, because the agent is still blocked.
- Shift-Shift is the one gesture that costs no chord, and the guard is the whole of it.
- The find viewer draws a band of the file, and the spacers are what make it scroll.
- The mouse's back button undoes a jump, and no gate here can prove the webview delivers it.
- A path an agent printed is clickable, and three modules each own one third of that.
- A dialog borrows the keyboard, and every way out of it has to hand the keyboard back.
- The add row holds three labels, and a narrow rail drops the archive's word rather than clip it.
- A pane header may shorten at its floor width, and may not grow.
- The rail's dot is two facts: the fill is the state, the ring is a PR.
- A row's paint signature has to name what the row *draws*, not what it is built from.

### Performance, measured

[docs/traps/performance.md](docs/traps/performance.md)

- A start is a pile of child processes, and that is why it is slow somewhere else.
- A keystroke is one small frame, so the served sockets set `TCP_NODELAY`.
- `mise env` per spawn is a decision, not an oversight.
- A resume rebuilds the record from `spawn::Carried`, and anything not named there is thrown away.
- Every spawner records the session's branch, and the swap depends on it.
- Nothing may read `Tree` without asking whether it has been measured.
- A launcher-started app has no stdout, so it used to leave no log at all.
- The page's own boot timing is not visible from Rust.
- Measure a release build, or do not quote the number.
- Creating a worktree is 4.7 seconds; claiming a pre-cut one is 84 milliseconds.
- A snapshot is built per hook, so it is timed, logged when slow, and tested at the size of a real checkout.

### macOS, and the tooling around the build

[docs/traps/macos.md](docs/traps/macos.md)

- The app's modifier is ⌘ on macOS and Ctrl elsewhere
- The config dir has a space in it on macOS
- A fresh checkout the daemon points at needs Claude Code's workspace trust accepted once.
- `claude --worktree` leaves a lock the daemon must clear at teardown.
- `POST /api/pr/:n/fix-pr` starts a run immediately.
- Pushes are guarded, by two halves that must agree.
- A macOS runner can open the window, and it still cannot be clicked by name.
- A `rust-toolchain.toml` is a no-op here, and silently.
- A spawned `sysctl` answers for the child, not for this process.
- A shell-script `CFBundleExecutable` has no architecture, so the plist must declare one.
- A bundle the linker signed is not a signed bundle, and macOS refuses it as damaged.
- A process outside a bundle is a window macOS will not manage.
- An installer that exits 0 is not an upgrade, and for the app that was the only question asked.
- A restart the app does to itself is a different path from one a person does.
- A permission prompt names the responsible process, so an agent is started as its own.

### The crates, and what a move breaks

[docs/traps/crates.md](docs/traps/crates.md)

- Four crates, all under `crates/`, and the root is the workspace and nothing else.
- `orchd` is a library only. `crates/orchd-serve` is the daemon
- The words are `host`, `checkout` and `session`, and `repository` is reserved.
- `crates/orchd-repo` is what a checkout is
- This is a workspace, and `crates/orchd-base` is the first crate out.
- `git` is a directory, and the split was the banners.
- `cargo fmt` is the formatter now, gated in CI and the hook.

### git, and driving the API by hand

[docs/traps/git.md](docs/traps/git.md)

- Git exports its own state into hooks and `--exec`, and one of the variables is a *relative* path.
- `git rebase --exec 'cargo test'` did something unexplained.
- A test that asserts on git's own error wording fails on an older git.
- A route an agent calls needs a line in `is_ask_route`, and forgetting it fails as `bad origin`.
- Driving the API by hand has four traps.
- A `#[serde(flatten)]`'d flag in a query string arrives as a string, and the route refuses it.
- A markdown heading in a tag message is a comment to git.

## Releases

`mise run release` cuts one, and [docs/releasing.md](docs/releasing.md) is what
each of its steps cost. Versions are CalVer, `<year>.<month>.<n>`, taken from the
clock. Never push a tag by hand before `check` and `health` are green on the
commit: `check` is the only run of the suite on macOS, and the release workflow
runs it again after the tag exists. A tag is not a release; the task waits for
published assets. `mise run release --retry` re-cuts a version whose release
published nothing, and refuses one that has assets.

## Style

Comments explain **why**, not what. The bar in this codebase is high and worth
matching: nearly every non-obvious line carries the reason it is that way, often
including the failure that produced it. A comment restating the code is worse
than none.

Commits are a subject line, imperative, no ceremony. A body only when the why is
not in the diff, and then one or two lowercase sentences. No marketing words, no
section headers, no bullet lists restating the change.
