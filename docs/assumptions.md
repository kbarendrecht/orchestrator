# What the daemon assumes

Read against the code, not against intent. Every entry names where it is relied on
and what goes wrong when it is false, because that second half is the only reason
to write the list: an assumption nobody can see is one the next repo breaks
quietly.

Three kinds are mixed together on purpose, and the difference matters more than the
list does. What **Claude Code** guarantees is a contract. What **git** guarantees is
a contract. What **a repo** happens to do is a convention, and orchd is developed
against one repo, so a convention is a guess until something else confirms it.
Each entry says which it is.

## Session and worktree

**1. At most one *live* session per workspace.** Enforced, not hoped for:
`lifecycle::refuse_if_occupied` at runtime and `first_per_workspace` on the restore path,
which also defends a `sessions.json` written before the rule existed.
`allow_several_in_main` relaxes it for the main checkout alone, since a worktree
exists precisely so two pieces of work do not share one index.
*Kind:* orchd's own rule. *Breaks:* nothing silently. The refusal is a message.

**2. A worktree belongs to a *branch*, and any number of conversations about that
branch share it.** Decided rather than inherited: git will not check one branch out
in two worktrees (`git::refused_as_already_checked_out`), so this is the only shape
available, and it is already what `swap` assumes when it exchanges what two trees
have checked out. Measured here: 9 of 85 workspaces ever held more than one
conversation, and `pr-34896` held five because five runs shared that PR's head ref.

The consequence is that code reading "the session in this workspace" is wrong
wherever it appears. `transcripts_archived`, `recovery_recorded` and
`worktree::reap_old` all iterate the set; `prForWorkspace` in the SPA returns the
*first* PR it finds. *Kind:* git's constraint, adopted as orchd's model.
*Breaks:* a one-session read attributes the wrong conversation to a tree, and
nothing errors.

**3. A session's worktree is disposable once the conversation is turnless.**
`spawn::watch_session_exit` forgets the record of an interactive session that never
had a turn, and now removes its tree with it. *Kind:* orchd's own rule, new.
*Breaks:* a tree that mattered is removed, which the preflight is what prevents.

**4. A tree no conversation points at is disposable, and is dated by its
directory.** `worktree::reap_old`. Nothing can resume it and `git worktree remove`
never deletes the branch, so the commits stay reachable from main.
*Kind:* orchd's own rule, new. *Breaks:* a tree cut outside the daemon's knowledge
and left deliberately gets removed after the retention period.

**5. The teardown preflight is sufficient authorisation to remove a tree.** Seven
checks, and all three automatic paths lean on them rather than adding rules of
their own: `api::discard_spawned`, the turnless exit, and the retention timer.
*Kind:* orchd's own rule. *Breaks:* everything above it. This is the load-bearing
one, and it is why none of those paths may grow a second gate or a `--force`.

**6. A conversation's age is its transcript's last write, not its start.**
`store::last_used`: Claude Code appends a line per turn and the daemon only reads
that file, so its mtime is the conversation's own last activity. Readable for 87 of
102 records here. It falls back to the archived copy, then to `created_at`, which
can only make a tree look older than it is. *Kind:* orchd's own rule.
*Breaks:* nothing quietly. The reason it is not `created_at` is that a conversation
you worked in for weeks would read as ancient the day after you stopped.

**6b. `created_at` is the only clock persisted on the record.** `state_since` is
not in `SessionRecord`, so anything reasoning about "archived when" is really
reasoning about the last daemon start. That is why age comes off the transcript
rather than off the state machine. *Kind:* orchd's own rule. *Breaks:* every age
the daemon reports is measured from the last start, so a warning that fires on a
stale claim goes quiet for exactly the session that has been sitting longest.

**7. The per-worktree git index mtime says nothing about when a tree was last
used.** Measured, not assumed: the daemon's own reconcile runs `git status` in every
tree and refreshes it. All 32 orphaned trees read 0.0 days while their directories
read 8 to 19. *Kind:* a consequence of orchd polling. *Breaks:* any "last used"
signal built on it reads every tree as fresh.

## Layout and naming

**8. A workspace's id *is* its directory name, and a name may be reused.**
`spawn::worktree_name_of` returns the first path component under the worktrees dir
and that string is the workspace id everywhere, which is what makes it survive a
swap, a branch rename and boot adoption from `git worktree list`.

§2's "names must be unique over time" is **not** enforced, on purpose. Its reason
was that the projects directory is keyed by path, so a reused name would interleave
two conversations' transcripts, and that is false (see 15). `ensure_pr_worktree` had
already outvoted it by reusing `pr-<n>` for every run on a PR. What is still refused
is a name a *live* workspace holds, and a directory already on disk.
*Kind:* orchd's own rule. *Breaks:* a resume can land in a tree cut again for
something else, which `worktree::branch_drift` warns about on the resume rather than
refusing the creation.

**9. Worktrees sit exactly one level under `worktrees_subdir`, which is inside
main.** `Config::worktrees_dir` joins it onto `main_checkout`, `worktree_name_of`
takes one component, and the changed-files exclude is a porcelain-relative prefix.
*Kind:* a repo convention this repo happens to share with Claude Code's default.
*Breaks:* sibling worktrees (`../feat`), the wider convention, are not supported;
the daemon logs "ignoring worktree outside the managed dir" and manages nothing.
Kept on purpose for Claude Code, whose own `--worktree` puts them here. Revisited
when a second agent is hosted, which is an entry in `TODO.md`.

**10. A worktree's branch is `worktree-<name>` when it has to be guessed.**
`worktree::derive_recovery` and the `register_worktree` convention. Only reached
when no recovery record exists. *Kind:* Claude Code's convention, adopted.
*Breaks:* a rebuild looks for a branch that was never called that, and says which
one is missing rather than failing silently.

**11. A PR worktree is named `pr-<n>`.** `spawn.rs`. *Kind:* orchd's own rule.
*Breaks:* two flows disagree about which tree belongs to a PR.

**12. Main is privileged and is never torn down.** `worktree::preflight` bails on
`MAIN` before any check runs. *Kind:* orchd's own rule, and a real constraint: one
checkout is one working tree, one index, and at most one dev stack. *Breaks:* a
teardown reaches the checkout every worktree is cut from, and takes the repository
the daemon is pointed at with it.

## The Claude Code contract

**13. The daemon's session id is Claude's session id.** Every spawn passes
`--session-id`, so `--resume`, transcript lookup and hook correlation need no
mapping. *Kind:* contract. *Breaks:* all three at once.

**14. A transcript lives at `~/.claude/projects/<cwd-slug>/<uuid>.jsonl`, and the
slug replaces both `/` and `.`.** *Kind:* contract, undocumented shape.
*Breaks:* every worktree session looks like it has no transcript.

**15. A transcript is keyed by session uuid, so two conversations in one directory
do not interleave.** Said here because the opposite was written into two comments
and justified a guard that refused reviewing any PR whose worktree you had torn
down. *Kind:* contract, measured. *Breaks:* if a transcript were keyed by the
directory instead, two sessions in one worktree would append to one file, and the
guard that refused a PR whose tree you had removed would have been right.

**16. Session names come from an undocumented `ai-title` record.**
`store::ai_title` tails the transcript. Degrades to the workspace name.
*Kind:* contract, undocumented. *Breaks:* the rail reads the workspace name
everywhere, which is the symptom to look for.

**16a. An agent's background command is named by its `PostToolUse` answer and
ended by a `<task-notification>` in the transcript.** The start is the
`backgroundTaskId` in a `Bash` call's `tool_response` (`model::background_started`);
the end is the `queue-operation` record Claude Code writes the moment the command
ends, matched by its `<task-id>` (`store::ended_tasks`). There is no hook for the
end. *Kind:* contract, undocumented, measured on 2.1.332. *Breaks:* a version that
renames the field shows no arc for the agent's tasks; one that stops writing the
notice leaves the arc up until the session exits, when the exit watcher clears it.

**17. `SessionEnd` is not always an ending.** Its `reason` is one of
`clear`, `resume`, `logout`, `prompt_input_exit`, `other`, read off the agent
binary's own schema, and the first two leave the process running.
`hooks::ends_the_process`. *Kind:* contract. *Breaks:* the daemon marks a live
session `Exited` and hands main's claim back out from under it.

**18. Hooks are observers with about a second to answer, and every hook finds its
session.** `hooks::detach` answers immediately and finishes detached, because Claude
Code gives a hook one second and a dropped future silently loses the state change.
*Kind:* contract. *Breaks:* a hook that waits on anything costs a turn.

The "a hook for an unrecorded session is dropped in silence" race is **closed**, and
CLAUDE.md described it as live until this was written. `insert_and_spawn` puts the
record in *before* `PtyHandle::spawn` and removes it again if the spawn fails, since
`a6d4854`, "Record a session before its agent can speak". What remains is far
narrower: the pty is attached to the record after the spawn returns, and
`session_start` calls `pending_prompt.take()` unconditionally while only writing it
when a pty is there, so a `SessionStart` landing in that gap would take a run's
prompt and drop it without a word. The gap is one lock acquisition against Claude
Code's entire boot, so it is unreachable in practice and documented rather than
guarded.

**19. `WorktreeCreate` *is* the creation, not a setup hook, and a daemon-cut tree
never fires one.** The post-create seam is `SessionStart`, which does fire.
*Kind:* contract. *Breaks:* setup silently skipped for a tree the daemon makes
outside the repo's hook, a resume's rebuild or main's branch moved out, unless the
repo's setup hangs off `SessionStart`.

**20. Claude Code pins worktree isolation in the transcript, and the last
`worktree-state` record wins.** `store::clear_worktree_pin` appends what Claude
Code would have written, and only ever between processes. *Kind:* contract,
measured across 395 transcripts. *Breaks:* a relocated conversation cannot run git
in the tree it was just moved into.

## Git and the repo

**21. `git worktree remove` refuses rather than destroys.** So a refusal is
surfaced, never escalated to `--force`, and never followed by a filesystem delete:
a worktree can hold symlinks back into main, and a recursive delete that follows
them destroys the main checkout. *Kind:* contract. *Breaks:* catastrophically, once.

**22. `git worktree remove` leaves the branch alone.** What makes an orphaned tree
safe to reap: the commits stay reachable from main. *Kind:* contract. *Breaks:*
reaping an orphaned tree would delete its branch with it, and unmerged commits go
with the branch.

**23. The base ref splits as `<remote>/<branch>`.** `git::base_branch` and the
SPA's `mainHoldsWork`. `origin/HEAD` is the case that cannot be split that way, and
both sides answer conservatively instead of guessing. *Kind:* git convention.
*Breaks:* the push guard loses its base-branch rule and enforces only
force-with-lease.

**24. Paths are resolved at one boundary.** `main_checkout` is canonicalized at
parse, so `worktrees_dir` and `worktree_path` are too, and a reported cwd is
resolved where it is recorded. *Kind:* orchd's own rule. *Breaks:* comparisons
across the boundary fail silently. Barely visible on Linux; the normal case on
macOS, where `/tmp`, `/var` and `$TMPDIR` are symlinks into `/private`.

**25. One daemon per checkout, and one main checkout per daemon.**
An `flock` on `<config dir>/checkouts/<leaf>-<hash>/instance.pid` decides — the same
file for a hosted child and a terminal `orchd --main` — and the lock file is deliberately
left behind — it is what the lock is taken *on*. The kernel releases it however the
process ends, so there is no stale path to reason about — but not instantly: a
descendant holds a forked copy of the fd until its `exec`, so the claim retries for
`instance::PATIENCE`. *Kind:* orchd's own rule.
*Breaks:* two daemons fight over `sessions.json` and the hook settings file.

**26. A session's environment is not the shell's.** Started from a launcher it is
the systemd user manager's, holding no checkout's variables, so `env_source` asks
the tool per spawn. *Kind:* platform reality. *Breaks:* anything expanding a
variable gets the empty string and fails in its own words.

## Claude Code and Codex, side by side

**Either agent is enough.** The board offers what it finds on `PATH`, and `+`
starts the one `default_agent` names — or the one you picked last. The rail, the
worktrees, the diff and PR panes, and the resume after a restart are the same for
both. These five things are not:

| | Claude Code | Codex |
| --- | --- | --- |
| The conversation's id | the daemon's, handed over with `--session-id` | Codex's own, learned from its first hook |
| The skills | a plugin dir, called as `/orchd:fix-pr` | named in `developer_instructions`, called as `orchd:fix-pr` |
| The hooks | a settings file that merges with your repo's | `-c` overrides per invocation, each trusted by hash |
| Rewind | offered in the row's menu | not offered: two escapes mean whatever Codex makes of them |
| Workspace trust | accepted once per checkout, or sessions die on spawn | nothing to accept |

## Codex

Measured on 0.162.1, and every one of these is Codex's behaviour rather than a
promise it makes: hooks are a stable feature, the rest is what the binary did.
`tools/e2e/fake-codex.mjs` refuses each one that would fail in silence, so a flow
that passes has at least been held to them.

**27. A Codex hook runs only when it is trusted by hash, and the hash is Codex's.**
`codex::flags` asks `codex app-server` for each hook's `key` and `currentHash`
and hands them back as one inline `hooks.state` table. *Kind:* Codex's contract.
*Breaks:* silently. An untrusted hook is skipped with nothing in the pane, so the
session works and the rail never moves.

**28. Codex fires `SessionStart` inside the first turn, not before it.** So a
Codex session leaves `starting` when its pty goes quiet (`spawn::watch_ready`),
and a first prompt known at spawn goes in the argv. *Kind:* Codex's behaviour.
*Breaks:* a session that reads `starting` until you type, and a line the daemon
types into a pane that is not drawn yet, which is lost.

**29. A resume or a fork in a new directory stops at a picker unless `-C` names
it.** Its default is the directory the conversation last ran in. *Kind:* Codex's
behaviour. *Breaks:* the typed line answers the picker, and a fork works in its
parent's tree.

**30. Codex's id is its own, and a hook is where the daemon learns it.**
`hooks::learn_agent_id`, kept as `Session::agent_session_id` and handed to
`codex resume` and `codex fork`. *Kind:* Codex's contract (there is no flag to
choose one). *Breaks:* a session whose hooks never fired cannot be resumed, and
starts afresh instead.

**31. A Codex session finds the daemon's skills only through
`developer_instructions`.** Repo skills need a trusted project and would sit in
your checkout; `~/.agents/skills` would reach every Codex you run.
*Kind:* orchd's own choice, forced by Codex having no `--plugin-dir`.
*Breaks:* a user who sets `developer_instructions` in their own config has it
replaced for the daemon's sessions.

**32. A mise tool's install folder is not always its name, and `outdated` will
not say so.** `npm:@openai/codex` installs to `npm-openai-codex/`, and
`mise outdated` answers `{}` for a name it does not know exactly as it does for a
current tool. `update::tool_installed_at` reads the name back from `mise ls`.
*Kind:* mise's behaviour. *Breaks:* silently. The agent is never offered an
upgrade.

**33. Shortcut's `/api/v3/member` names the workspace as `workspace2.url_slug`.**
`tracker::shortcut` builds the default story link from it, when the tracker is
Shortcut and Settings has none. Measured against the monorepo's workspace.
*Kind:* Shortcut's API. *Breaks:* quietly. `sc-` refs stay plain text, and the boot
log says why at info.

## Antigravity

What orchd rests on in Antigravity's CLI (`agy`), measured on 1.6.6 on macOS with
`--no-server`, in a real pty.

**34. `--add-dir` brings a folder's hooks, skills and instructions for one launch.**
The hooks are `.agents/hooks.json` in that folder, they see the session's
environment, and a space in the path is fine once the command quotes it. *Kind:*
hooks in a workspace folder are documented, `--add-dir` making one is what the
binary did. *Breaks:* silently. The session works, the rail never moves and no push
is refused.

**35. A resume stays in the folder the conversation started in.** `--conversation`
from another worktree runs its commands in the first one, with `--add-dir` or
`--new-project` as much as without. `Session::may_continue_in` refuses the move,
and `carry_record` leaves a stopped one where it is. *Kind:* Antigravity's behaviour. *Breaks:*
silently. A moved session edits the worktree it left.

**36. Only a hook that exits 0 with `{"decision":"deny"}` stops a tool.** One that
exits 2 is ignored and the command runs, and so does one answered with `ask` in
`auto` mode, which is the default. *Kind:* the first is documented, the second is
what the binary did. *Breaks:* a push guard written for the other two agents lets
every push through. `orch guard push --agent agy` answers in the one form that works.

**37. A wait is said in the terminal title and in no hook.** Since 1.6.7 it is said in
`OSC 7501` too, which `spawn::watch_status` reads and which then replaces the title. `⚑ 1 needs you` starts
the title for a permission prompt and for a question alike, and goes when it is
answered or escaped. Neither an escape nor a no fires a hook, and a no is only in
the transcript, as a last step that ends in `user denied permission`.
`spawn::watch_waits` reads the title and `spawn::settle_a_refusal` the step. *Kind:*
Antigravity's behaviour. *Breaks:* a session waiting on you reads `Working`, or one
you refused goes on doing so.

**38. A subagent's hooks are told apart by `conversationId`, which then differs from
`rootConversationId`.** It sends its own `SessionStart` and `Stop`, and the main
agent sends a `Stop` with `fullyIdle: false` while it waits for one, then goes on
under a new `PreInvocation` 0. A command left running gives the same `false` for as
long as it runs, so orchd counts the subagents itself (`Session::subagents`). A
subagent sends its answer before its own `Stop`, so the main agent's last `Stop` can
come first, with nothing after it (`settle_held_stop`). *Kind:* the fields are
documented, the order is what the binary did. *Breaks:* a subagent finishing reads as
your turn, and its id as the one to resume.

**39. A failed turn does send `Stop`, with `terminationReason: "ERROR"`, but late.**
With the network cut mid-turn it retried for two and a half minutes first. *Kind:*
the reason is documented, the wait is what the binary did. *Breaks:* nothing. It
reads `Working` while it retries, which it is.

**40. `trustedWorkspaces` in `--settings` replaces the saved list for that launch.**
Trust does not reach the folders under a trusted one either, so each worktree asks.
And answering that prompt writes the list the launch was given into the user's own
settings. `agy::trust` passes the whole list plus the worktree, once the main
checkout is on it. *Kind:* Antigravity's behaviour. *Breaks:* a launch that names only its
worktree asks again about a folder the user already trusted.

**41. It replaces its own binary unless `AGY_CLI_DISABLE_AUTO_UPDATE` is `true`.**
`launch::session_env` sets it, and versions before 1.6.6 ignore any other value. *Kind:* Antigravity's behaviour.
*Breaks:* mise goes on naming the version it installed while another one runs.

**42. What was said is in the transcript in shapes nobody documents.** `thread.rs` reads
a prompt, an answer, a tool call and its result out of all three agents' files, and tells
your prompt from one the program made by `origin`, `isMeta` and the tag it opens with.
Measured on Claude Code 2.1.355, Codex 0.166.0 and Antigravity 1.6.7. *Kind:* each
agent's behaviour. *Breaks:* quietly. A record in a new shape is missing from the chat, or
the program's words are shown as yours; the terminal still has everything.

**43. A note goes with a prompt as a step to inject, and in no other form.** The answer to
`PreInvocation` is `{"injectSteps":[{"systemMessage":{"systemMessage":"…"}}]}`. `agy` parses
it strictly, so `additionalContext`, which the other two read, makes it drop the whole
answer. `agy::answer` translates. *Kind:* documented in the CLI's own help, and measured on
1.6.7. *Breaks:* silently. The daemon counts the session as told and the agent never was.

**44. A draft is only on the agent's screen, and all three draw their box alike.**
`screen.rs` finds the cursor, then the row with the mark (`❯`, `›` or `>`), then text two
columns in, and takes dim or grey words for an empty box. `typist.rs` clears it with
`Ctrl+E` and `Ctrl+U`, or with Claude Code's own `Ctrl+S`. *Kind:* the looks of each agent,
recorded in `crates/orchd-base/tests/prompts` from Claude Code 2.1.318, Codex 0.166.0 and
Antigravity 1.6.7. *Breaks:* quietly. A box that looks different reads as none, so no draft
is shown and a line is sent together with it, as it was before.

## What this repo happens to do, and another will not

Named separately because these look structural and are not: worktrees under
`.claude/worktrees`, a base of `upstream/develop`, a `WorktreeCreate` hook that cuts
from a fixed ref, worktree setup hung off `SessionStart`, `mise` as the task runner,
`origin` as a fork with `upstream` as the real remote, a docker compose stack in
main, and a `.plan` directory shared back to main by symlink.

The failure this section is written for is not a crash. It is a feature that works
everywhere it was tried and means nothing elsewhere.
