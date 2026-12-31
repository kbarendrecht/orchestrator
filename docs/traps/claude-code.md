# Claude Code, and what it guarantees

Every entry here cost something. `CLAUDE.md` indexes them by their first
line; this file is the rest — what happened, what was measured, and why the
code is the shape it is.

## A skill reaches a session through `--plugin-dir`, and that flag is per *invocation*.
Measured against Claude Code 2.1.260: a session spawned with it
runs the skill both ways, typed as `/orchd:orch` and picked up by the model from
its description — and resuming that same session id *without* the flag answers
`Unknown command` for the skill it had a moment ago. So it is a property of the
process, not of the conversation, and every site that builds a `claude` argv has
to push it. `config::session_flags` is the one spelling, and it carries
`--settings` too — the pair beside `session_env`, for the reason that docblock
gives: these sites have drifted before.
Two things that make it safe to push unconditionally. A directory that is not
there is not an error — Claude Code starts and says nothing — so a failed write
degrades to a session without the skill rather than a session that will not
start. And the layout is Claude Code's, not ours: the manifest at
`.claude-plugin/plugin.json` names the namespace, the skill lives at
`skills/<name>/SKILL.md`, and either one in the wrong place fails silently.
**Adding a skill is a Rust change**, `include_str!` again, like the SPA's
modules.
**Every vendored prompt is a skill now**, and `commands/` and `prompt.rs` are
gone with them. The conversion has one rule worth knowing: a prompt was
substituted per run and written to a file, a skill is static and typed as one
line, so every value a template interpolated has to arrive another way. Two ways
were in use, and which one was not a style choice. A run that already had a token
asked `/api/pr/:n/triage-context` (the overlay's `review`, since removed). A run
that deliberately has none reads its values out of the environment (`fix-pr`,
`handle-review`), because a route would have meant handing an unattended
force-pushing run a credential to read what the daemon can just put there. `skills::VAR_*`
names those variables once, since the spawner sets them and the skill reads them
and a rename on one side alone is silent.
**`--allowedTools` does not gate a typed skill, and the opposite was written in
three places.** `story.rs` and `skills.rs` both claimed its allowlist
(`mcp__<tracker> Read Write`) meant that run could not invoke a skill at all, and
this file repeated it. Measured against 2.1.263: `claude -p "/orchd:orch"` under
`--allowedTools "Read Write"` runs the skill and answers out of its contents. The
allowlist gates **tool calls**, and Claude Code expands a typed command before the
model acts — which is also why `-p` is the shape that proves it, since that is
exactly how the story run is spawned. Model-*chosen* skill use is the open half:
that goes through a `Skill` tool, which an allowlist would gate.

## The daemon's session id is Claude's session id.
Every spawn passes
`--session-id`, which is what makes `--resume`, transcript lookup and hook
correlation need no mapping. A fork passes `--session-id <new> --resume <old>
--fork-session`, which is honoured. Keep that invariant.
**Except after `/clear`, and the hooks are why that is safe.** `/clear` and an
in-pane `/resume` keep the process and put another conversation in the pane, under
an id Claude Code chooses, announced by a `SessionStart` with that `session_id`. The
record is not replaced: hooks find their session by the `X-Orch-Session` header,
interpolated from `$ORCH_SESSION_ID`, which is still the daemon's id, and the body's
`session_id` is only the fallback. So `hooks::session_start` records the new id as
`agent_session_id` — the same field Codex's id lives in — and a resume hands that to
`--resume`. Before it, a resume reopened the conversation you had cleared away.

## Transcript paths slug both `/` and `.`.
`.claude/worktrees/x` becomes
`--claude-worktrees-x`, not `-.claude-...`. Getting this wrong makes every
worktree session look like it has no transcript.

## A transcript is keyed by session uuid, so two sessions in one directory do not interleave.
Said here because the opposite was written into two code comments
and a domain finding, and it justified a guard that refused reviewing any PR
whose worktree you had torn down. `transcript_file`, `find_transcript` and
`archive`'s copy all key on the uuid; sharing a directory slug gets you two
files. The real hazard of reusing a worktree name is elsewhere — a resume landing
in a tree cut again for something else — and `worktree::branch_drift` says so
rather than refusing.

## A tracker is three config fields, and there is one way to write it.
`mcp_server`, `host` and an optional `token_env` (`config::Tracker`), so pointing
the daemon at Linear or Jira is a config edit rather than a release. It was an
enum arm per tracker, then briefly both — the object *and* `"shortcut"`/`"stub"`
as shorthands — and two spellings of one setting is worse than either: the file
stops being readable on its own, the SPA can offer one form and not the other,
and every reader needs an arm per shape. A name that never shipped is **refused
with the object to write**, which is one of the two reasons `Tracker` has a
hand-written `Deserialize`; serde's own answer names the problem and not the fix.
**But the refusal costs you the tracker, not the config.** `config::tracker_or_warn`
turns it into a warning and loads the rest of the file, because the asymmetry is
not close: a tracker is one optional flow, while refusing the file costs the
checkout, the port and every hand-tuned key — and `Config::existing` then reads
that as first run and offers a folder picker. Measured before it: a daemon on
`tracker: "jira"` exited 1 and served nothing. `Tracker`'s own `Deserialize` is
unchanged and still produces the sentence; this only decides who pays. It does
not guess either — an unreadable value leaves the tracker unconfigured rather
than pointed at somebody's host.
**The file is migrated on start, and the reader is the fallback.**
`migrate::config_file` rewrites `"tracker": "<name>"` into the object it meant
before either reader parses the file — see the entry below. `"shortcut"` and
`"stub"` are *also* still read, permanently, because they shipped —
and a refusal there does not cost you a key, it costs you **the whole file**:
`Config::existing` drops a config it cannot parse, and the app then reads that as
first run and shows a *folder picker* for a project you configured months ago.
With no way back, since `firstrun::write_config` merges by JSON key and so keeps
the very line that is being refused. One key nobody touched, every setting gone.
So the two names read as the objects they meant, nothing is written back (a
downgrade keeps working), and this is how the file is read rather than a
migration — `store::OnDiskKind` holds the same position for `sessions.json`.
The constants are back in the code and that is the trade: they are *file
reading*, never what the daemon believes, and no caller can reach them.
It is also gone from `config::Settings` and from the settings pane's controls.
The pane shows `snap.tracker_server` read-only, because a write of that whole
struct is how a hand-edited tracker would have been replaced by whichever name a
dropdown happened to show — and no control can spell a per-site host anyway.
**The first-run page drew a dropdown for it anyway, and it did nothing.** It
offered `None` and `Shortcut` and posted the value; `firstrun::Overrides` has no
such field and serde drops an unknown key in silence, so the control never wrote
anything from the day it was drawn. It is gone now, for the reason the settings
pane's went: a tracker is three fields and no dropdown can spell a per-site host.
This entry used to say the page never collected one — which was true of the
config it wrote and false of what it showed you.
Three things the research settled, none of them guessable from the Shortcut setup
this was built against:
- **Both official remote trackers are OAuth-first.** Linear is
  `https://mcp.linear.app/mcp`, Atlassian `https://mcp.atlassian.com/v2/mcp`, and
  each offers a bearer path *and* there is an open Claude Code issue where a
  configured `Authorization` header is ignored when the server advertises OAuth.
  So `token_env` is optional and its absence is not a broken config: the run
  authenticates out of a login the user did earlier and the boot line says
  "authenticating itself" rather than warning about a variable.
- **No tracker tool name may live in the daemon.** Linear does not publish theirs
  and Atlassian's are versioned. `skills/handle-review/SKILL.md` leans on the
  repo's own tracker skill, which is where the README already put the team id,
  the workflow state and the epic routing.
- **The id/URL agreement rule was Shortcut-shaped.** `StoryRef::consistent`
  required a path segment equal to the id's *digits*, which is true of
  `sc-12345` → `/story/12345` and false of every Linear (`/issue/ENG-123`) and
  Jira (`/browse/ABC-123`) URL there is. It came to accept the whole id in a
  segment too, before it would have refused every story either tracker filed, as
  "the agent reported an id and URL that disagree". `StoryRef` went with the
  overlay review's story filer.

## Session names come from an undocumented field.
`store::ai_title` tails the
transcript for `{"type":"ai-title","aiTitle":…}`. It degrades to the workspace
name rather than failing, so a rail that suddenly reads `dfafdf` everywhere
means Claude Code changed the format. Identical titles across unrelated sessions
are Claude Code's doing, not a bug here: one `ai-title` string turned up in 8
transcripts across 3 repositories, each correctly attributed to its own
sessionId. The reader is right; the file says that.

## There is no findings log any more.
`daemon.log` and `log_path` are gone: the
one finding the daemon ever produced (the review queue is unavailable) was already
in the snapshot and the pane, so the file was a second copy of one line. It once
spliced a block into `TODO.md` at the build-time path and churned this repo from
every build; do not bring back a file the daemon writes into a checkout.

## Stopping a session is `kill_gracefully`, on every path.
One `SIGHUP` is a
request Node is entitled to decline, and three sites still sent only that: the
rail's kill button "succeeded" while the row stayed Working, a review's hand-off
was armed on an exit that never came, and the story filer outlived its timeout.
`kill_gracefully` signals the *group* (the group id is the leader's pid, since
`portable-pty` `setsid`s the child; asking `getpgid` failed the moment the leader
was reaped, which is exactly when a HUP-ignoring grandchild needed reaching),
waits `KILL_GRACE`, `SIGKILL`s, and sweeps the group once more after the leader
exits. `kill` and `kill_hard` refuse an exited child, because a reaped pid may
already be somebody else's.

## The open screen merges into `config.json`, never replaces it.
It runs on
every reviewed add and used to build the file from scratch, so re-picking a moved
checkout dropped every hand-tuned key. It keeps the previous file as
`config.json.bak`, pins `repo` only when the remote does not already derive it,
and detects a fork layout itself (the daemon's own first write no longer runs,
since this write comes first).
**It writes the checkout's own directory now, and that is what makes the review
run at all.** The root `config.json` it used to write is one checkout's —
`host::checkout_dir` gives each its own `ORCHD_CONFIG_DIR` and the root file is
copied into one of them once — so a base branch or a dev process detected for the
*second* checkout you opened was detected for nobody. There is no undo any more
either: it existed because a refused switch left the root file naming a checkout
the daemon was not on, and a leftover config in a checkout's own directory is
read by that checkout's daemon alone.

## A session's environment is not the shell's, and the gap is invisible.
The
daemon's environment is whatever started it; from a desktop launcher that is the
systemd user manager's, which holds no checkout's variables. So a `.mcp.json`
header spelled `Bearer ${SHORTCUT_API_TOKEN}` went out as literal text and the
server answered 401 — while the same session started by typing `claude` in that
checkout worked, because `mise activate` exports at a shell prompt and an app has
no prompt. That is why the terminal is the worst place to reproduce this.
`config::session_env` now asks the tool itself (`crates/orchd-repo/src/env_source.rs`, `mise` by
default, `direnv` beside it, `none` to turn it off), per spawn, in the session's
own cwd. Two things it will not do: it never fails a spawn (a missing variable is
degraded, a refused spawn is lost), and it cannot trust a config for you — mise
refuses an untrusted `mise.toml`, a fresh worktree is a fresh path, and the only
sign is one warning in the log. Run `mise trust` in the repo's own
`WorktreeCreate` hook if that bites.


## A transcript search that reads what a tool printed answers for every conversation.
`store::first_spoken_match` is the archive filter's slow half, and what it leaves
out is the whole design. A transcript is what was said plus every tool result, and
the results are most of the file — the same fact `ai_title` reads a 128KB tail for
rather than parsing the file. **Measured on the machine this was written on: 286
transcripts, 363MB, and `rebase` matches 215 of them.** A filter that answers
"almost all of them" is not a filter.

So only `user` and `assistant` records count, and inside them only `text` blocks:
a `tool_result` rides a `user` record and is skipped by shape, and a record past
`SEARCH_RECORD_MAX` is skipped by size before it is even parsed. The cheap test
runs first on the raw line, because a `serde_json` parse per record is what makes
reading these files expensive at all.

**The page asks for two characters and the daemon refuses one.** One character
matches nearly everything and costs a full read of every transcript in the
checkout; the page debounces 250ms on top, because the names have already
answered by then and this is the half that opens files. `tools/e2e/flows/33-archive-search.mjs`
holds both halves of the archive — a conversation the daemon finished and one it
never started — and that a live session is not in either.

## `PermissionRequest` says a prompt at once, and only a question may turn the row amber on it.
`Notification` with `permission_prompt` arrives six seconds after the prompt is on
screen, so a question sat in the rail as `working` for that long. `PermissionRequest`
arrives 30 to 100 ms after `PreToolUse` (Claude Code 2.1.358), so a
question is a wait then, and the notification stays as the safety net.
**Not `PreToolUse`**: it also fires for a question another hook then denies, which
nobody ever sees. `PermissionRequest` does not.
**Not for other tools**: it fires for a command another `PermissionRequest` hook
approves by itself, and no notification follows that one. Nor does any hook fire when
you approve a prompt: a command that ran 9 seconds said nothing until its
`PostToolUse`. Either way the row would be amber for as long as the command runs,
with nobody needed. A question has no such gap, because its answer is its finish. An
allow rule and auto mode fired no `PermissionRequest` in the commands tried.
**Its tool is kept for the notification**, which says only "Claude needs your
permission". With no tool on the wait, any tool of the session's own agent finishing
beside the prompt put the row back to `working`, and a subagent's prompt was never
lifted by the subagent. A wait held to one tool needs every way out of it: a failed
command fires `PostToolUseFailure` and no `PostToolUse`, and a refusal with a reason
fires nothing, so that agent's next tool start ends the wait as well.
**What a question asks travels on that same wait** (`WaitedTool::asking`), so every
one of those ways out drops it and none has to be told to. The row's card draws it.

## An agent reports its state to the terminal, and orchd is the terminal.
`OSC 7501`, the Program Status Protocol, read by `osc.rs` in the pty's reader thread and
taken over by `Session::agent_says`. It says the two things no hook does: a prompt was
approved, 0.02s after the key, and a turn was escaped, within 0.1s. Measured on
2026-12-31 with Claude Code 2.1.355, Codex 0.166.0 and Antigravity 1.6.7.
**Claude Code sends nothing until the terminal has answered its question, and the answer
must come before the one to `CSI c`.** It asks both at once, and a device answer that is
first counts as a no. The page's xterm gives that one, so the reader thread answers
before any client has the bytes. Codex reports without asking. Inside tmux Claude Code
does not use it, so a probe needs a pty of its own.
**A command another hook approves is reported blocked as well**, for 30 ms. So a prompt
is a wait only once it has stood for `spawn::BLOCKED_SETTLE`.
**The hooks keep the start and the end of a turn**, because `Stop` does more than move
the state and a report would race it. `idle` ends a turn only straight after `working` or
`blocked`: a finished turn says `done`. A wait that a report started, a report ends, so
the rule about tools above holds only for an agent that does not report.
A report with an `id` is about a subagent and is skipped; a subagent's *prompt* is
reported for the session itself. Codex sends no words with a prompt. Not measured: what
Codex says when a turn fails, and a question in Codex.
**So a key can be sent for somebody with no pane** (`crates/orchd/src/state/keys.rs`): allowed by the
report as the byte is queued, proved by the next one. All three said `idle` within 0.1s
of an `Esc`, and Claude Code said `working` 0.02s after an option's number.
**A question is named by an id of the daemon's own.** `prompt_id` is the turn's: two
`AskUserQuestion` calls in one turn carried the same one, so a late answer to the first
would have passed for one to the second.

## Antigravity resumes a conversation in the folder it began in, wherever you start it.
`agy --conversation <id>` started in another worktree says nothing and goes on editing
the first one. A swap or a move is a resume in another folder, so it would have looked
like it worked: the row moves, the pane opens, and the changes land in the tree the
session left. Neither `--add-dir` nor `--new-project` changes it (1.6.6).
So `Agent::resumes_anywhere` says no and `Session::may_continue_in` refuses the move
before git runs. **By folder and not by the kind of move**, because a restart is a
relocation too, to where the session already is. A stopped session is left behind when
its branch goes (`carry_record`), since refusing the move for one nobody has open would
only be in the way. The rest of what sets it apart is in `docs/assumptions.md`, under
Antigravity: its waits are in the title, a no is only in its transcript, and a hook
that refuses has to exit 0.
