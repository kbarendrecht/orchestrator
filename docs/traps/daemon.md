# The daemon's machinery: hooks, worktrees, main, the stores

Every entry here cost something. `CLAUDE.md` indexes them by their first
line; this file is the rest — what happened, what was measured, and why the
code is the shape it is.

## Hooks are observers, not gatekeepers.
They answer immediately and finish
their work detached, because Claude gives a hook one second and a dropped
future silently loses the state change. Do not make a hook wait on anything.

**Two hooks wait, and only these two: `PreToolUse` on `ListAgents` and on
`SendMessage`.** Claude Code builds its list from running processes and sends to
them, so a session orchd put to sleep is missing from both, and a wake started
detached would land after the call was already answered. So `hooks::list_agents`
wakes this project's sleepers and waits for them, and `hooks::send_message` wakes
the one a message is aimed at, here or through another project's daemon, then
refuses the call once so the sender looks up the woken session's new name. Each
has an entry of its own with a 20-second timeout and a 17-second wait inside it;
every other hook keeps its second. With nothing asleep they answer at once. Do not
copy them: a hook that waits holds up the agent that fired it, and these are only
worth that because the wait is the whole point of the call.

**Three more answer, and none of them waits.** `UserPromptSubmit` hands over a
restack note, `PostToolUse` and `Stop` hand over what another session sent with
`orch tell`. Each takes what it hands over from memory under one short lock and
spawns everything else, so they keep their second. They used to be typed in as a
turn, which put another agent's message in the pane as if you had sent it.
`PostToolUse` answers with `additionalContext`, which reaches the model mid-turn;
`Stop` answers `{"decision":"block","reason":…}`, which keeps the turn going with
the message as hook feedback. Both measured on Claude Code 2.1.336. A `Stop` with
`stop_hook_active` set never blocks, so one message can never hold a turn open.
**Codex is still typed at**: its hooks run only once their hash is trusted, so this
was not measured outside a session the daemon started. An idle session fires no
hook at all, and is typed at too. Only a daemon note (`DAEMON_NOTE`, `orchd: `) goes through
a hook: a slash command a wake brings and drawer output you sent only mean
something as a typed turn, so they stay in the inbox for `deliver_inbox`.

## Every hook finds its session, and the window where one did not is closed.
`insert_and_spawn` puts the record in *before* `PtyHandle::spawn` and takes it out
again if the spawn fails (`a6d4854`, "Record a session before its agent can
speak"). It used to insert *after*, so an agent quick enough to fire
`UserPromptSubmit` lost it, and a `Stop` arriving after the insert left a session
at `your_turn` with `had_a_turn` false, a conversation the rail would not offer to
fork or resume. Real Claude Code took human-scale seconds to a first prompt and
never landed there; anything scripted did, which is why the e2e agent waits to see
itself in `sessions.json` before speaking. That wait is now belt and braces rather
than the thing that makes the flows work.
**What is left is narrower and still silent.** The pty is attached to the record
*after* the spawn returns, and `hooks::session_start` calls `pending_prompt.take()`
unconditionally while only writing it when a pty is present. A `SessionStart`
landing in that gap takes a run's first turn and drops it. The gap is one lock
acquisition against Claude Code's whole boot, so it is documented rather than
guarded.
**A PR run's record follows the same rule now.** A `claude` that exits
at once — a bad `--settings`, the version gate — was reaped before its
`Running` / `ResolveRun` record existed, so the exit watcher found nothing to
settle and the record named a corpse until a restart. The caller mints the id,
writes the record, then spawns, and takes the record back out on failure.
`headroom::check` moved into `insert_and_spawn` for the same reason: it was at
two of the four spawners, so the rail's new-worktree button, the fork path and
the story filer had no check at all.

## The daemon no longer asks Claude Code to cut a worktree, and the isolation pin is why.
`claude --worktree` was the creation path at Claude Code's own layout,
and every session it starts is pinned into worktree isolation. That pin refuses
**writes** as well as git, and both refusals landed on one ordinary thing: the
monorepo shares a `.plan` scratch dir into each tree as a relative symlink, and a
pinned session could write neither the link ("the path is spelled in a form that
cannot be safely resolved … a symlink storing a raw dot segment") nor the shared
checkout behind it ("This session is isolated in the worktree …"). Both doors
shut, and the hooks were fine — a session spent chasing them because `.plan`'s
mtime looks like evidence and is not: `worktree-link` re-links on every start, so
that timestamp is the *last* session start in the tree, never the first.
Measured across 119 worktree transcripts: 49 carry a pin and every one came from
that arm; the 70 the daemon cut carry none. So `spawn_worktree_session` cuts every
tree itself (the repo's `WorktreeCreate` still does the work, adopted), and the
isolation the daemon actually needs — main's branch and occupant, which
`claim_main`, `park_main`, `switch_main_to_pr` and `branch_busy` all read — is
`guard::isolation`, on the agent's Bash, git-only and silent about writes.

## Claude Code pins worktree isolation in the transcript, and the daemon clears it by writing to that same file.
Every turn re-appends a `worktree-state` record
(`worktreePath`, `worktreeName`, `hookBased: true`), and on resume its own hook
refuses any git command aimed outside that original worktree — *including the
tree the daemon just moved it into*. A swap that worked perfectly (branch, files,
record, conversation all correct) left the agent unable to run `git status` on
its own work: "This session is isolated in the worktree …, but this command
redirects git to the shared checkout".

**A resume now clears any pin, not only one that disagrees with the cwd.** The old
rule read an agreeing pin as correct isolation; the entry above is why that is
wrong, and sessions cut by the old arm carry exactly that kind of pin, so this is
the only thing that ever releases them.

It used to say here that the daemon cannot clear that from outside, since
`ExitWorktree` is the agent's own tool, so `api::arrival_notice` asked the agent
to call it. **Both halves of that were wrong, and a conversation paid for it for
two days**: it went on editing a worktree that had since been cut again for a
different branch while its own branch sat in main, taking the bare isolation
refusal sixteen times, and it never called `ExitWorktree` once.

- **The pin is a running value, not a header.** The *last* `worktree-state`
  record wins, and letting go is one line —
  `{"type":"worktree-state","worktreeSession":null,"sessionId":…}`, preceded by
  `{"type":"relocated","relocatedCwd":…}`. Measured across 395 transcripts: 128
  end exactly that way. So `store::clear_worktree_pin` appends what Claude Code
  would have written, and `spawn_session` calls it on resume whenever the pin
  disagrees with the cwd. **Only ever between processes** — the old pty dead, the
  new one not started — because a live agent is appending to that file too.
- **Asking was delivered on the wrong tools.** The notice rides `PreToolUse`,
  which was registered `Edit|Write`, and the isolation bites on *git* — Bash. The
  explanation sat queued behind a write the session never made. `PostToolUse` had
  been widened off that same matcher for the same reason; `PreToolUse` now matches
  every tool.

`arrival_notice` stays, because it says in words what the record only implies, but
it is no longer the mechanism.

## Opening a PR in a worktree can move main's branch out from under you
— by
design, since `park_main` will not carry uncommitted work and a branch stuck in
main makes every PR flow for it impossible. If main holds that PR's own branch,
`ensure_pr_worktree` moves branch *and* work into the tree it was about to cut
and puts main back on base, logging that it did. Only a live session in main is
still refused. It is not a read-only flow with respect to main.

## Main goes back to base when the last session leaves it, and it takes the base back to do so.
`park_main` parks whatever main holds — a PR branch, a
swapped-in one, a hand-checkout — and not only what `open_pr(main)` put there.
It used to need that provenance (an `AppState::main_pr_park` mark, now gone), on
the reasoning that parking a swapped-in branch would undo the swap; but nobody is
working it once the last session has gone, and a branch resting in main blocks
every flow that needs main on base.
**When a session is about the branch, the branch moves out instead of being
parked.** The session that just closed is always one: a stopped record in main,
still about that branch. Parking under it left the conversation to be resumed on
base later with nothing saying so, and the next reconcile erased which branch it
had been about. So `park_main` moves the branch into a tree of its own through
`carry::move_out`, uncommitted work included, and the sessions follow it. Only a
branch nobody is about is parked, and a dirty main with nobody about it is still
left alone: there is no conversation to keep the work beside.
**The other half is that base can be somewhere else entirely.** Git allows one
checkout per branch, so a worktree sitting on `develop` makes main's return
*impossible* rather than refused. A swap used to be how it got there: main resting
on base, a worktree swapped in, base handed out as the exchange. It surfaced days
later as `fatal: 'develop' is already used by worktree at …` from four calls deep
inside `move_branch_out`, and the swap back out of main was refused too, since a
tree on base has nothing to trade for main's branch (#60). **The swap no longer
hands it out**: `git::swap_branches` detaches the worktree at base instead, and a
worktree detached at base gives main the base branch on the way back. A tree can
still hold base by hand or from an older build, so `park_main` reclaims it — `git::holder_of_branch`
finds the tree and `git::release_branch` gives that tree a `worktree-<name>` at
the commit it already has, so every file and commit stays put and only the name
changes. Two things it will not do: a tree with a **live
session** keeps its branch (a name changing under a working agent is a surprise
the log cannot undo) and a directory that is not a workspace of ours is never
touched; both leave main where it is and say why.

## The drawer can hand a pane's output to the session, and the daemon owns *when*.
`api::tell_session` types text into one session's pty, reached from a
right-click on a process tab or on the pane itself (`paneMenu` in `web/app.js`).
It lands as an ordinary **user turn**, which is what it is — you pointed at
something, and the transcript should read as though a human did.
Mid-turn a keystroke is never typed (Claude Code submits whatever is
half-typed), so the text waits in the session's inbox and `Stop` types it in.
It used to be refused, and the review notes send through this route while the
agent is nearly always working, so the refusal made them useless. Two states
still refuse, each a keystroke meaning something other than a prompt: a
permission prompt (consent) and an open question (the highlighted choice). The
refusal is a sentence the pane toasts, because a press that silently did nothing
reads as a broken button.
Two things keep it **agnostic**, which is the whole point of the shape: the text
is read out of *xterm* (`Term.readTerm` — the selection if there is one, else the
last 50 non-blank rows), so no output is parsed anywhere and the payload is
whatever you highlighted; and the only name involved is the one the repo's config
gave the process. `ng-watch` appears nowhere in the code — only in comments and
test fixtures — and this must not be what changes that. 8 KB is the cap, because
a ring buffer holds ~3600 lines and a prompt is a line somebody reads, not a log.

## A config this build cannot read is repaired on disk, not tolerated in memory.
`crates/orchd-repo/src/migrate.rs` runs on start, from both readers of the file
(`Config::existing` for the desktop app, `Config::load_or_init` for a daemon
started from a terminal), and it is idempotent so the second call costs a read.
It exists because tolerating the old spelling in the *reader* was not enough:
a config the parser refuses costs the **whole file**, the app reads that as first
run and offers a folder picker for a project configured months ago, and the
first-run write then merges by key and keeps the very line being refused.
A colleague met that on `"tracker": "none"` — which was the **default** and which
the old settings pane wrote back on every save (`Settings::merge_into` wrote every
field), so it is on most machines that ever pressed save.
Four properties, each deliberate. **Shape-driven, with no schema version**: a
counter is state that has to be maintained and got right, while a rule that
recognises the shape it fixes is idempotent by construction and testable without
a fixture of old files. **It never fails a start**: a missing file is nothing to
do, a file that is not JSON is left for `Config::parse` to report with a line and
a column, and an unwritable dir is a warning — which is exactly why the `Tracker`
reader stays as the fallback for a config we cannot write. **It writes only when
a rule applied**, because the JSON round trip sorts the keys and reformats the
file, so that happens on the one start that migrates and never again. **The
previous file is `config.json.premigrate`**, its own name because
`config.json.bak` belongs to the first-run page and a boot that happened to
migrate would otherwise overwrite it.
Adding one is a `Migration { name, apply }` in the table. A rule must recognise
its own input and leave anything else alone: the name migration does not invent a
host for `"jira"`, because `Tracker`'s refusal already names the object to write
and a guess written to disk is worse than a message.

## The changed-files pane's git verbs are drawn from `git status`, not from its own list.
That list is `git diff <merge-base>` plus untracked files, so most
rows on a PR branch differ from the base because of a **commit** and are clean on
disk — `discard changes` there would offer to throw away nothing on some rows and
a commit's content on others, from a menu that cannot tell them apart.
`DiffFile::staged` / `unstaged` carry `git status`'s two answers, joined on by
path in the same closure that already reads them, and the menu offers exactly
what exists: staged → `unstage`, working-tree → `stage` and `discard changes`,
untracked → `stage`, and a row that is neither gets no git verbs at all.
`api::file_verb` keeps three rules the pane cannot: the path goes through
`edit::resolve_in_workspace` (relative, no `..`, under the root), the verb is
checked against a *fresh* status rather than the snapshot the click came from,
and **everything is refused while a session in that workspace is mid-turn** —
staging under a working agent changes what its next `git commit` picks up, which
is the "changed underneath it" case `pre_edit`'s stale notice exists for, except
this time it would be your doing. Only `discard` is confirmed, and that is the
asymmetry that matters: stage and unstage are each other's undo, while `git
restore` overwrites the working tree and git keeps no copy of content that was
never committed.

## The rebase button banks a dirty tree, and never on `refs/stash`.
`git rebase --autostash` is the obvious implementation and it is wrong here, for
two measured reasons. A failing autostash apply **exits 0** — git says "Applying
autostash resulted in conflicts" and then "Successfully rebased", so
`rebase_onto` reads a lost re-apply as success — and it parks the work on
`refs/stash`, which **every worktree of a repo shares**: a `git stash` in a
worktree is `stash@{0}` in the main checkout, so another tree could pop work it
never took.
So `api::rebase` banks with `git::bank_wip`: `stash create`, a ref of the
daemon's own at `refs/orchd/wip/<workspace>`, then `reset --hard`. Three
properties are deliberate. The **ref goes on before the reset**, so there is no
window in which the work exists only as a sha in memory, and it survives
`git gc --prune=now`, which a bare `stash create` object does not promise. It
**comes off only after a clean re-apply** — `git stash apply` exits 1 on a
conflict and leaves both sides in the tree as `UU`, which is where they can be
resolved, with the bank still standing behind them. And a rebase left **stopped
part-way owns the tree**, so the bank waits for the abort, which puts it back
because an abort is the undo of the press that took it.
`Workspace::banked` is **not** on `Tree`, because nothing measures it in the
sweep: the daemon knows because it did the banking, and a restart re-derives
every bank in the repo with a single `git for-each-ref` on main. Unmerged paths
refuse the whole flow — `stash create` answers "Cannot save the current index
state" — and untracked files never travel, so a base that adds a path you have
untracked is refused by name rather than by git's own header.

## One pty exit, one observer.
`spawn::watch_session_exit` is the only thing
that waits on a session's handle; it dispatches onward (a fix run's verdict goes
to `fix_pr::settle`). A second `pty.wait()` on the same handle would work and
then rot, because "is this over" would have two answers maintained apart.

## Main's claim belongs to the session record, and a relocation reuses the id.
`claim_main` runs before anything is created so a refusal costs no worktree and
no pty — but until the record is installed the map still describes the *outgoing*
session, whose exit watcher is entitled to settle it, and `release_main` keys on
the id. So the claim the incoming session just took gets handed back, and main
holds a live agent with **no occupant recorded** — the value `switch_main_to_pr`
reads before moving the checkout. `spawn::spawn_session` closes the window with
`reclaim_main` after the insert. Reproduced one run in four by the two-way swap
e2e flow, and invisible to every unit test.

## Mutating a durable store carries its own write, and the compiler now says so.
`automation`, `manual`, `stories` and `resolve_runs` are changed through
`Inner::with_automation` and its three siblings, which persist and log with the
caller's own context. Reaching for `store::save_*` at a call site is the shape
where one site gets the fix and the others quietly do not.
It was a paragraph, and it is `state::Durable<T>` now: `Deref` and deliberately
no `DerefMut`, so every reader goes on writing `inner.automation.get(pr)`
unchanged and `inner.automation.insert(…)` outside `state.rs` stops compiling.
**There were no offenders when it went in**, which is the argument for it rather
than against — nothing would have reported the first one, and the failure it
guards is a record changed in memory and never written, which looks right until
a restart drops it.

## You cannot self-review your way to a testable review thread — use the fixture.
`acknowledged()` (`forge/github.rs`) treats a thread whose last
comment is yours as answered, so a PR you comment on yourself has nothing
awaiting an answer, and `query_for` polls `author:@me` so the PR must still be
yours. `mise run fixture` builds a throwaway private repo whose threads are
posted by `github-actions[bot]`, which satisfies both; `docs/fixture-pr.md` has
the why and the two GitHub behaviours that cost an afternoon. It does not cover
`rerequest()` — a bot cannot be a requested reviewer, and nothing calls it since
the batch went. The review session has never made a real round trip either, so do
not read a green suite as more than that.

## The host's own file is `host.json`, and a hosted child must not write the host's files.
It carries the open checkout list — so the app opens what was
open — and `checkout_retention_days`. A child's `ORCHD_CONFIG_DIR` is its *own*
checkout directory, which is the trap: `recent.json` written by a child leaves
one single-entry list per checkout and none of them the list the add screen
reads, so `crate::start` writes it only when `host_origin` is absent and
`Host::open_checkout` is the other writer.
The sweep over `checkouts/` may delete **only what a daemon rebuilds** — the
skills plugin copy, `hooks.json`, `window.json`. `transcripts/` is the only
remaining copy of a conversation once a worktree is gone and a session record
survives because that copy does, so taking the directory would undo what `close`
does on purpose. Its safety cannot be borrowed from `worktree::reap_old`, which
is safe because it routes through `teardown`'s eight checks; a directory of JSON
has no such gate.

## A resume rebuilds a session's environment, so anything the daemon put there has to be re-handed.
The ask token always was, because `Session::new` mints a
fresh one on every spawn and the route compares it against the record. The
*post* token was not: only `triage.rs` set `ORCH_POST_TOKEN`, and a resume goes
through `spawn::spawn_session`, which knows nothing about it. So a resumed
review run came back able to ask you questions and unable to post its
proposals — reported by the agent as `ORCH_POST_TOKEN is absent from this
environment`, after it had read every thread. Two ways in, neither exotic: the
app restarting (`auto_resume` resumes every session that was live, runs
included) and the rail's own resume button (`lifecycle::revive` carries the recorded
`Pass`). The rule lived in `triage::mint_post_token` / `posts_proposals`, called by
every spawn that posted, until the post token went with the overlay review. The
lesson is the seam below, and it still holds for the ask token.
**`spawn::run_env` is the seam, and `clippy::disallowed_methods` now refuses
`launch::session_env` anywhere else.** Three sites built a session's environment
themselves — the worktree spawner, the story filer and `run_env` — and the two
that bypassed it were right only because neither carries a `Pass` today. The
difference between the two spellings is one variable an agent reports missing
hours later, which is what this entry is about.
A token compared only against the record is re-minted on a resume, never
persisted: persisting would be the wrong fix.

## A spare worktree is a workspace with no session, and that is the shape the reaper hunts.
The pool (`crate::spare`) keeps `spare_worktrees` trees cut and based ahead of
demand, because the wait it removes is the whole of the wait: measured on the
monorepo by the daemon itself, release build, `worktree ready` is **4,742ms** for
a cut against **84ms** for a claim, and the whole HTTP create drops from about 5s
to about 260ms. `create_worktree` had already written
down half of that — "the repo's own `WorktreeCreate` is usually the whole of the
wait".
**A spare is deliberately an ordinary workspace**, cut by `create_worktree` and
registered by `register_worktree`, because the
alternative is a second kind of worktree that every reader of `inner.workspaces`
would have to learn. The cost of that choice is that four existing behaviours can
see it, and each had to be answered:
`reap_old` hunts exactly this shape — "a tree with no conversation pointing at it
at all, which is the commonest shape of silt" — so a pooled id is excluded from
its candidates, and `spare::refresh` expires a spare on its own clock instead.
`adopt_pending_worktrees` pairs a lone pending session with a lone orphan
directory, and would have handed a session the spare; it is safe only because a
registered spare is not an orphan, its `known` set being `inner.workspaces.keys()`.
`CreateRun` is **one slot**, not one per workspace, so a background cut that
reported would overwrite the overlay a person is watching, interleave its hook's
output into theirs and flip `running` false mid-fetch. `model::Board` is the
argument that refuses the reporting at the call rather than filtering it later,
and `teardown`'s `WorktreeRemove` hook went quiet with it — that one was harmless
only while nothing removed a tree in the background, which both `reap_old` and
this pool now do.
And the claim itself does **no git**, which removes the thing that used to make a
double-create impossible: `git worktree add` refusing an existing path. So the id
is taken and cleared inside one `inner.write()`, and
`two_claims_cannot_take_the_same_spare` fails without it.
**The claim measures, every time, and never trusts the poller.** `Tree`'s defaults
are indistinguishable from a fresh tree, the poll interval is at least 30 seconds,
and a spare is a real directory anybody can `cd` into. 84ms against 4,742ms
saved is not a trade worth thinking about — and the first claim on a freshly cut
tree cost 524ms, still an order of magnitude the right side of the cut.
**Nothing here resets a tree.** A stale spare is discarded and cut again; one that
has been worked in, or that is no longer on the branch it was cut with, is
*promoted* — dropped from the pool and left standing as an ordinary workspace with
its branch. `git worktree remove` never deletes a branch and the teardown
preflight refuses a dirty tree, so the pool cannot destroy work by being wrong
about what it holds; the branch delete is `git branch -d`, never `-D`, so git
refuses a branch carrying commits rather than this daemon deciding it may.
**The fourth staleness class is not detectable and is not pretended to be.** The
base moving, the tree being touched and a dangling symlink are all measurable. A
dependency that appeared in main after the cut is not: it leaves a tree that is
clean, current, and missing a link the repo's setup hook would have made. The
answer is to re-run that hook on the idle spare each tick — idempotent by
contract, and by construction in this repo, `ln -sfn` behind an `[ -e ] && [ ! -L ]`
guard — and to expire a spare after `MAX_AGE` whatever git says. A repo whose
setup is neither idempotent nor cheap sets `spare_worktrees: 0`.

## Two `git worktree add`s at once fail on the config lock, and the spare pool made that reachable.
`git worktree add -b <branch> <remote-ref>` writes the new branch's upstream into
`.git/config`, takes `.git/config.lock` to do it, and **does not retry**. A second
add landing inside that window does not queue — it fails outright with
`could not lock config file .git/config: File exists`, followed by `unable to
write upstream branch configuration`, and the create fails with it.
Nothing in the daemon made two of them overlap until the pool did. It cuts a tree
in the background at boot, so any create in the first seconds of a daemon's life
races it by construction — which is exactly what `mise run app-check` does, and
the create it drives is *named*, so it never takes the spare and always cuts its
own. `bundle` went red on the tag run of `5ecc500` and green on the push run of
the same commit, which is the signature of a race rather than a break.
`AppState::cutting` is held across `create_worktree` — over the repo's own
`WorktreeCreate` hook as well as the daemon's fallback, because the hook cuts the
tree on that path and is just as able to hold the lock — and across `revive`'s
`worktree_rebuild`, which is a `git worktree add` too. `lock`, not `try_lock`
like `sweeping`: a create still has to happen, so it queues, and the wait it can
inherit is a whole cut.
**A race is not a deterministic test.** Without the mutex
`a_spare_cut_and_a_named_create_do_not_fight_over_the_config_lock` fails often
rather than always, so what it pins is that both paths can be driven at once and
both trees arrive; this entry is the rest of the evidence.

## The search honours `.gitignore`, and two kinds of ignored path are searched anyway.
**The default is right and it hides the one directory an agent writes into.**
Measured on the monorepo this is developed against: 19,043 files with the ignore
rules honoured, **3.2 million** without — and `MAX_PATHS` is 20,000, so an
unfiltered walk would not merely be slow, it would push every real file out of a
list that is capped. That is the whole argument for honouring it. What it costs is
that a repo's own notes directory — `.plan` in the repo this was reported against,
25 files, ignored on purpose — could not be found by either half of the overlay.

**A file is the second kind, and it had no route at all.** `small_ignored_dirs`
weighs a *directory*; an ignored **file** costs one row and is often the file you
edit most. In the monorepo this is developed against that is `.env`,
`mise.local.toml`, `compose.override.yaml` and `config/environments/local.yml`,
and Shift-Shift could not find one of them — which is how `loose_ignored_files`
arrived. Measured before it was written, because the
cost is the argument: **15 files** on the monorepo and **one** in `orchd`'s own
tree. `git ls-files --others --ignored --exclude-standard --directory` is what
makes it 15 rather than 3.2 million — git collapses a wholly ignored directory to
one entry ending in `/`, and lists a file on its own only when its parent is not
wholly ignored, which is exactly the set wanted. Directories are still refused, so
`node_modules` and `target` are untouched by it.

**A file root needs the path filter applied by hand, and a directory root does
not.** The crate never filters a root it is handed. For a directory that is
harmless — what it *yields* is children, and those are matched. A file root is the
whole yield, so without the check in `ignored_walkers` a search narrowed to `src/`
answered with `.env` anyway. That is the half a test drives, and dropping the
guard fails exactly it.

**The cap is 500 and nobody meets it by accident.** 15 is this monorepo's number,
not a contract: a tree that ignores generated sources file by file could name
thousands and push real files out of `MAX_PATHS`, which is the failure honouring
`.gitignore` exists to prevent.

**Size is the signal, and only after the ignore verdict.** `.plan` is 25 files and
`.idea` is 16, while `node_modules` is 143,465, `vendor` 30,749 and `var` 22,656:
there is no middle, which is what makes a cap the right instrument. A cap *on its
own* is not — measured, it abandons `src`, `tests`, `libraries` and `projects`
too, because real source directories are big as well. So the rule is: ask git
which directories are ignored, then keep the ones under `IGNORED_CAP`.

**And there was a middle after all: a notes folder grows.** A colleague's `.plan`
reached 3,209 files in a few weeks of agents writing into it, went past the cap,
and every path into it then read as missing, with nothing said (#44). Listing it
anyway is not the fix, because `MAX_PATHS` would then push tracked files out. So
a folder over the cap is **named** instead: `Paths::left_out` carries it, and
`/api/paths?under=<folder>` lists that one folder with a budget of its own, for
a folder the list named and nothing else. A printed path inside it asks that list
before it says "no such file", a path filter that names it searches it, and the
finder's foot says which folders were left out. No setting, for the reason
above: typing the folder is the intent. Big *linked* folders count too, because
a worktree's `.plan` is a link to main's and the loose list weighs it the same way.

Three things this cost. **No path filter reaches past an ignore rule**, measured
against every spelling (`.plan/**`, `**/.plan/**`, `.plan`), because an override
whitelist does not un-ignore what a `.gitignore` excluded — the only lever is the
walk's *roots*, and a root is walked whatever the ignore files say, which is the
rule ripgrep follows for a path you name on the command line. **The `ignore` crate
applies its matchers before `filter_entry`**, so a directory the walk is about to
refuse never reaches a callback; finding the candidates needs a scan of its own,
two levels deep, which is where ignored directories actually are. And **the
verdict comes from one `git check-ignore --stdin -z`** rather than a matcher built
here: a second implementation of `.gitignore` precedence is a bug farm, exit 1
means "none of them" rather than a failure, and a tree git cannot answer for
leaves the search behaving exactly as it did before.

**Both constants are measured, and both were wrong first.** The scan looks two
levels deep because `check-ignore` costs 0.02s over 30 directories, 0.10s over 268
and **0.71s over 2,343** — and the third level adds only `libraries/*/dist` and
`tests/e2e/blob-report`, which the cap drops anyway. The cap is 200 files because
notes are tens (`.plan` 25, `.idea` 16) and output starts in the hundreds
(`.playwright-mcp` 524); at 2,000 the list came back **truncated at `MAX_PATHS`**,
which does not merely add noise, it loses real files.

**A small directory inside a refused one is reachable, and that took two tries.**
Reducing to outermost roots *before* the cap threw away the case this exists for,
one level deeper: `build/` over the cap holding `build/notes/`, gone in silence.
Applying the cap first fixed that and opened something worse — `node_modules` is
refused whole, then a thousand of its packages each fit on their own, and the
answer came back at `MAX_PATHS` with real files pushed out. Size cannot tell a
notes folder from a package; **count can**. A refused directory with
`IGNORED_SIBLINGS` (4) or fewer fitting children contributes them, more than that
contributes none, and the count is over the candidates rather than over what has
been accepted so far — counting as you go lets the first four of a thousand in.
Measured after: 19,099 files, not truncated, no `node_modules`, `.plan` present.

**The git call goes through `run_bounded_with_input`, and the first version
deadlocked.** Writing the candidate list to a child's stdin and only then reading
its stdout hangs as soon as both pipes fill: measured against a repo whose
`.gitignore` is `*`, 3,000 paths went through and 3,500 never returned, with a
leaked blocking thread and a zombie git per keystroke and no error anywhere. That
runner writes stdin on a thread, drains both pipes while it does, and carries a
deadline — its own doc names this exact failure. `IGNORED_CANDIDATES` bounds the
question on top of that, because nothing in a repo's shape promises the 268
directories this was measured on.

**And the discovery is remembered for 30 seconds**, which is the one piece of
state in a module that has none. It costs ~0.2s and the content search would pay
it per keystroke: 0.25s per query became 0.09-0.15s, against 0.11s before any of
this. The finder pays 0.28s behind a cache of its own in the page.

**It was a per-checkout setting first, for about an hour.** That version worked and
was rejected for the right reason: a person looking for a file should not have to
find a configuration file first, and would have no way of knowing that was the
answer.

**A link to a directory came in through the file route.** git marks an ignored
directory with a slash, but a symlink is a file to git, so a worktree whose setup
links `node_modules` from main handed every linked one to `loose_ignored_files`.
Each got a walk with every ignore rule off, and a walk always follows its root:
730,321 files against `MAX_PATHS`, a truncated list, and a truncated list answers
yes to every path the terminal asks about, so `workflow.processAction` drew a
link to a file that does not exist. `loose_ignored_files` drops anything that
`is_dir` once followed; the worktree's list is 19,817 files again, in 0.6s rather
than 13.



## A session auto-resume has not reached yet is not live, and that is what `was_live` reads.
`auto_resume` spawns one session at a time with a 1200ms stagger, after an
upstream fetch that takes a second or three. For the first ten seconds of a start
most of the resume set therefore has no process — and `SessionRecord::of` sets
`was_live` from `Session::state.is_live()`, which is the flag the *next* start
filters on. A shutdown inside that window wrote `was_live: false` for everything
the loop had not reached, and those sessions never came back (#33).

Quit once in the window and the rail opens with fewer sessions. An **in-app
update** restarts the daemon several times in a row, so it enters the window
three times in thirty seconds — the reporter's last run stopped 26ms after its
start — and the rail opens with none. Nothing else is lost: the records and the
transcripts are intact, and only the one bit that says "bring this back" is gone,
which is why it reads as sessions disappearing with no error anywhere.

`AppState::pending_resume` holds the intent instead. Auto-resume puts every id it
means to resume in before the first spawn and takes each one out when its spawn
succeeds; `records_of` writes `was_live: true` for anything still in it. A failed
spawn stays in, so the next start tries again rather than forgetting the session —
the candidates whose `cwd` is gone or which never had a turn are already filtered
out before the set is built.

**Any spawn or exit of the session takes it out, not only auto-resume's own
success.** It was auto-resume's alone at first, so a resume that failed stayed in
the set for the life of the process — and a session you then resumed by hand and
stopped was still written `was_live: true`, and came back on the next start.
`AppState::resume_settled` is called from `insert_and_spawn` and the exit watcher,
the two places every session passes.

**Both writers go through `records_of`, and that is the half worth keeping.**
Overriding in `shutdown` alone fixes a graceful quit and leaves the same loss
behind a crash or a hard kill: the ordinary `persist` runs on a timer *during* the
window, so the file on disk would already say `false` for everything not yet
reached.

`tools/e2e/flows/34-quit-during-auto-resume.mjs` is the gate — three worktree
sessions, a restart, a quit once some but not all are back, and then every one of
them has to return. **Checked against deliberate breakage**: dropping the override
fails it with "timed out waiting for every session to be live again". It watches
the API rather than the log, because the sandbox runs the daemon at `warn` and
`auto-resumed` is an INFO line that is never written there.

## A move of main is all or nothing, and the undo is the transaction.
Git and a starting `claude` cannot share a lock, so a session that will not start
at the far end is found out after the branches have moved. That used to be a
partial success inside a 200: "the branches swapped, but …", with the branch in one
tree and its conversation stopped in the other. It was worse when main held a new
session with no turn: that one was never picked to go out, main holds one session,
and the arriving session was refused after it had been killed on its way in.
So a swap and a move out of main decide every session move before git runs, and
write down each move as it lands. A session that cannot start walks the list back:
`swap_branches` again (its own inverse, WIP included) or `git::move_branch_back`,
each arrived session home through `spawn::relocate_back`, which restores the state
it had before the first move, and the failed one resumed where it was. The answer
is a 409, "swap failed, nothing moved". A fork that stays up is not a failure: the
conversation arrived, under a new id.
Three things this rests on. **Every live session in main goes out**, empty ones
included, which is why `relocate_session` starts a session with no conversation
fresh instead of resuming it. **A failed spawn puts the record it replaced back**
(`insert_and_spawn`), or the undo would have nothing to move. And **background
`git status` runs with `--no-optional-locks`**: a plain status takes
`index.lock`, and the daemon's own polling failed the undo 4 runs in 6 with
"index.lock: File exists" until it stopped. `tools/e2e/fake-claude.mjs` reads a
`die-on-resume` file (`t.dieOnResume(skip, die)`) so flows 39 and 40 can make a
resume fail on cue; no real agent can be asked to.
Parking and the PR routes move main's branch too, and they live in `carry.rs`
beside the steps every move shares — taking the lock, moving out and carrying the
stopped sessions — which sits below `spawn` so the exit watcher can call it
without a module cycle. They only ever carry stopped sessions, so they need no
undo of their own; the swap and the move out of main relocate live ones, and
those two keep their undo in `relocate.rs`.
## The editor's bound is the checkout, not the worktree, and `.git` is the one hole it must not leave.

`resolve_in_workspace` is the containment check behind reading a file, writing a
file, and handing a path to the machine's opener. It exists for a **crafted
branch**, not for the agent: Claude Code in that worktree writes whatever it likes
with no check at all, while a PR that commits `notes.md -> ~/.ssh/id_rsa` needs
only a reviewer who clicks the file link.

**It used to bound at the worktree, and that made an ordinary layout unopenable**
(#34). A repo whose worktrees link a directory back to main — the monorepo's
`.plan -> ../../../.plan`, and the daemon itself gives a worktree its untracked
files that way — got `<path> resolves outside the workspace` on every file under
it. The escape hatch was `shared_worktree_paths`, a list of directory *names*
allowed out, which is the wrong noun twice over: the reporter found it only by
reading the source, and a branch that commits `.plan -> /` reopens the hole the
leaf check had closed, because the name is trusted and the target is never looked
at.

**The worktree was never the boundary anyway, and `guard.rs` had already said
so.** `guard::check`'s isolation rule holds an agent's *git* commands to its own tree and
deliberately lets its writes through — main's branch is daemon state, main's files
are the repo's own business — and the comment there names this same `.plan`
symlink as what the wider refusal broke. Every worktree lives under
`main_checkout` (`normalize_worktrees_subdir` refuses anything else), so the
checkout is the bound and the setting is gone.

`.git` is the exception, in every workspace including main. `hooks/pre-commit` and
`config` each run a command on the next git invocation, so the one thing `guard`
protects must not be reachable through the editor instead — and main's own `.git`
was already reachable that way before the bound moved, so the refusal closes a
hole rather than paying for one.

**The refusal names the symlink now**, which is the rest of #34. The parent check
has canonicalised the whole directory by the time it fails, so it knew only that
something escaped; `first_symlink` walks the requested components and stats each
prefix to find which one is the link, and reports where it points. **Checked
against deliberate breakage**: bounding at the workspace again, dropping the
`.git` refusal, and returning `None` from the walk each fail their own test.

**A read follows a link out of the checkout, read-only** (#48). Main's `.plan`
can link to a plans folder kept outside the repo, so it survives a fresh clone,
and the bound then refused every plan from main and from every worktree.
`resolve_to_read` lets the file pane and its image route through and marks the
answer `read_only`, so the page hides Edit and the editor refuses to open. The
crafted branch gets a file shown to whoever clicked it and nothing more: every
write, the opener and the preview frame stay on `resolve_in_workspace`, and the
preview is the one that matters, because it runs the page's scripts and a script
can send what it reads anywhere. `.git` is refused out there too.
