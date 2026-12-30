//! `orch` — what a running session can ask the daemon for.
//!
//! Shipped in the same tarball as the app and installed by the same mise tool, so
//! an agent finds it on `PATH` and the monorepo it is working in stays clean: no
//! script, no `.claude/` entry, nothing to keep in step with this repo.
//!
//! It needs no configuration. A session's environment already says where the
//! daemon is (`ORCH_URL`), who the session is (`ORCH_SESSION_ID`) and what it is
//! allowed to do (`ORCH_ASK_TOKEN`). That token opens asking, spawning, starting a
//! declared process, undoing or naming your own spawns, tearing down a clean worktree
//! and proposing an automation the person must approve, and nothing else: this is not a remote control for the daemon, it is what an
//! agent legitimately needs.
//!
//! It replaces a page of `curl | jq` in `commands/resolve-run.md`, where the
//! long-poll loop was written out by hand and easy to get wrong.
// A command-line binary: printing *is* its output, and `print_stdout` is denied
// across the workspace so the daemon library cannot quietly grow a `println!`
// that no log ever sees.
#![allow(clippy::print_stdout, clippy::print_stderr)]

// Beside this file rather than in `src/bin/`, where Cargo would take it for a
// binary of its own.
#[path = "orch/capture.rs"]
mod capture;
#[path = "orch/transcribe.rs"]
mod transcribe;

use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
orch — talk to the orchestrator you are running inside

  orch new [--project <name>] [--worktree [<name>] | --workspace <name>]
           [--prompt <text>] [--model <model>] [--effort <level>]
      Start another session. Prints its id, workspace and path. In another
      project it asks the user first.

  orch kill <id>
      End a session. Your own spawns go at once, with the worktree if that
      spawn cut one; any other session asks the user first.

  orch rename <id> <name>
      Name a session, so the human can find it in the app. Your own spawns
      at once; any other asks the user first.

  orch teardown <workspace>
      Remove a worktree, through the same checks as the app's button. One your
      spawns used goes at once; any other asks the user first. Refuses one
      holding a live session or unpushed work.

  orch pr [<id>] [--add <number>] [--remove <number>] [--clear]
      The pull requests linked to this session or one it spawned, and a way
      to add or take some off.

  orch done
      Say the PR pass you were asked for is finished, so the app offers its
      button on the PR again.

  orch ls [--state <state>] [--all]
      The sessions the daemon knows about, one per line, with their name last.
      Archived ones are hidden unless you ask.

  orch ask --question <text> --option <value>:<label> ...
      Ask the human something and block until they answer.

  orch refine new --title <text> --file <questions.json> [--replace]
  orch refine patch --file <round.json>
  orch refine finish [--plan <path>]
  orch refine capture [<url>] [--out <dir>] [--width <px>] [--height <px>]
      Ask the human questions in rounds, on the app's Refine tab. Answers come
      back through `orch wait`. `capture` saves a real screen of the project to show on a
      question; it needs Chrome.

  orch review chapters | ask | findings | draft --file <json>
  orch review say --text <words> | payload | posted [--url <url>]
      Walk the human through a pull request on the app's Review tab. What they
      say there comes back through `orch wait`.

  orch wait
      Block until the human sends what they staged for you, and print it.
      Refine's channel, and the Review tab's.

  orch tell <id> --text <text>
      Message a session that changes files you changed. It reads it as its
      next turn, once it is idle.

  orch wait-for <id>
      Block until another session has finished its turn, and print its state.

  orch run <name>
      Start one of the processes this workspace declares.

  orch stop <name>
      Stop one of them.

  orch automations ls
  orch automations show <id>
  orch automations add --file <rule.json>
  orch automations edit <id> --file <rule.json>
  orch automations rm <id>
  orch automations run <id> [--pr <number> | --story <key>]
  orch automations runs <id>
      The project's automations: rules that start an agent on a PR, a review,
      a story or the clock. Every add, edit, rm and run asks the user first.

  orch outside <path>
      Ask to run git in that folder. Remembered for it, for this session.

  orch open [<path>]
      Open a folder as a project in the running app. Works from any shell.

  orch guard push [--base <branch>] [--main <path>] [--worktrees <path>]
      Not for you to call — the daemon registers this as a PreToolUse hook.

  orch hook <route>
      Not for you to call: how a Codex session's hooks reach the daemon.

`orch <command> --help` for the flags each one takes.

Environment (set for you): ORCH_URL, ORCH_SESSION_ID, ORCH_ASK_TOKEN
";

const HELP_NEW: &str = "\
orch new [--project <name>] [--worktree [<name>] | --workspace <name>]
         [--prompt <text>] [--model <model>] [--effort <level>]

Start another session, and print `<id>  <workspace>  <path>` — where it landed as
well as what it is, so confirming the spawn went where you meant takes no second
command.

  --project <name>     Start it in another project the app has open, by its
                       name on the rail. The user is asked first, and it starts
                       only on a yes. --worktree and --workspace then mean that
                       project's. You cannot `orch kill` or `orch rename` it
                       afterwards, and `orch ls` does not list it.

  --worktree [<name>]  Cut a fresh worktree, on its own branch, and run there.
                       Without a name the daemon picks one. This is the shape you
                       want for work that must not touch yours: its own tree, its
                       own git index, its own branch, one PR.

  --workspace <name>   An *existing* checkout the daemon manages: `main`, or a
                       worktree named after the branch in it. It must already
                       exist — an unknown name is refused with the list of the
                       ones that do. `orch ls` prints them too.

                       It must also be free: a workspace with a live session in
                       it is refused, naming that session. Two agents in one tree
                       share one git index, and a restart brings only one back.

  --prompt <text>      Typed into the new session once it is up. Without one it
                       sits at an empty prompt waiting for somebody.

  --model <model>      The model it runs on, as the agent names it: an alias such
                       as `sonnet` or `opus`, or a full model name. Without one it
                       gets the agent's default.

  --effort <level>     How hard it thinks. Claude Code: low, medium, high, xhigh,
                       max. Codex: minimal, low, medium, high, xhigh. Anything
                       else is refused before the session starts.

The new session runs on your own agent, and keeps its model and effort when it is
resumed after a restart.

With neither flag it gets a worktree cut for it, as `--worktree` without a name
does. Your own tree is never shared: you are the session in it.

Refused when the machine is low on memory, so this cannot be how the desktop
dies. `orch kill` is the way back out.
";

const HELP_KILL: &str = "\
orch kill <id>

End a session and drop its row.

A session you spawned goes at once, and when that same `orch new` cut a worktree
for it the worktree goes too. It goes through the ordinary teardown checks, so one
holding uncommitted or unpushed work is kept and says why. The session is gone
either way.

Any other session is a question to the user first, in the app's ask box. Blocks
until they answer, then prints `killed <id>` or `left running`. Its worktree is
never removed. Your own session is refused: close it in the app.
";

const HELP_RENAME: &str = "\
orch rename <id> <name>

Name a session. The name replaces the title the agent would give it,
in the app's rail and in `orch ls`, and it stays when the agent finishes a turn.
Quote a name with spaces in it. An empty name (\"\") clears it, and the title
goes back to the agent's own.

A session you spawned is renamed at once. Any other, your own included, is a
question to the user first, in the app's ask box. Blocks until they answer. They
can allow every later rename of that session by you, until one of you closes.

A name is one line in the rail, so it is cut at 80 characters.
";

const HELP_PR: &str = "\
orch pr [<id>] [--add <number>] [--remove <number>] [--clear]

The pull requests linked to a session, one per line: number, state, title. With
no id, the session running this; with an id, a session it spawned (`orch new`
printed the id). They are found by branch, so a PR on a branch the session held
is linked by itself. The app shows them on the session's row and in the pane
header.

  --add <number>      Link a PR that is on no branch of the session's, such as
                      one it reviews or one it continues from. Repeatable.
  --remove <number>   Take a PR off. It stays off: the branch match does not
                      link it again. --add puts it back. Repeatable.
  --clear             Take every linked PR off, the same way.

A number may be written `123`, `#123` or as the PR's URL. With no flags it only
lists. Any other session is refused: the human edits those in the app.
";

const HELP_DONE: &str = "\
orch done

Say the PR pass this session was asked for (`/orchd:handle-review`) is finished.
While it runs, the PR's row in the app shows it as being handled rather than
offering the button again; this hands the button back. Run it when the pass
ends, posted or not. For a walkthrough (`/orchd:walkthrough`) it says the human is
finished with this PR, and the app prepares the next one. A session with no pass is
a no-op.
";

const HELP_TEARDOWN: &str = "\
orch teardown <workspace>

Remove a worktree, the way the app's own button does. One a session you spawned
works or worked in goes at once; any other is a question to the user first, in
the app's ask box, asked only once its checks pass. Blocks until they answer.
The transcripts of the
sessions that ran there are archived first, and each of them stays in the rail as
a resumable conversation — a resume rebuilds the tree at the same path.

**Every check the button runs, runs here.** A live session, uncommitted changes,
unpushed commits or an attached process refuse, and the refusal names which. It
is never forced. Use it when the person asks for a cleanup; `git worktree remove`
by hand skips the archive and leaves a row the daemon has to skip forever.

Your own workspace is refused too: the live session in it is you. Ask for it from
a session in main, or let the person remove it once you are done. `main` is not a
worktree and is never torn down.
";

const HELP_LS: &str = "\
orch ls [--state <state>] [--all]

One line per session: `id  workspace  state  branch  path  name`.

The name is the one the human or `orch rename` gave it, else the agent's own
title. It is last because it holds spaces; every column before it splits on
whitespace.

The last two answer the question the first three could not — whether two sessions
can safely work in parallel. A shared path means one git index; the same branch
in two rows means one branch.

  --state <state>  Only sessions in this state. One of: starting, working,
                   your_turn, build_failing, error, exited, archived.

  --all            Include archived sessions. They are hidden by default,
                   because the archive is a long tail that buries the live rows.
";

const HELP_ASK: &str = "\
orch ask --question <text> [--detail <text>] [--thread <id>]
         --option <value>:<label>[:<sub>] ...  [--free <value>:<label>]

Ask the human something and block until they answer. Prints the chosen value, and
their words on a second line when they wrote any.

  --question <text>    What you are asking. Required.

  --option <value>:<label>[:<sub>]
                       One answer they may pick. Repeatable, and at least one is
                       required — an open question has no box to type into.

  --free <value>:<label>
                       An option that opens a text box instead of answering, for
                       when none of the above fit.

  --detail <text>      Context under the question: a diff, a file, the
                       reviewer's words. Rendered as-is.

  --thread <id>        The review thread this is about, so the card can say so
                       without you repeating it in the question.

Each poll blocks up to a minute and loops, so a human taking ten minutes is safe.
";

const HELP_REFINE: &str = r##"orch refine new --title <text> --file <questions.json> [--replace]
orch refine patch --file <round.json>
orch refine finish [--plan <path>]
orch refine capture [<url>] [--out <dir>] [--width <px>] [--height <px>]

Put questions on the app's Refine tab, where the human answers them in a batch, then
read the answers with `orch wait`. The method is in the `refine` skill; this is the
mechanics.

  new      Start a refinement: round 1. Refused while another refinement here has open
           questions, unless --replace.
  patch    Add the next round, reply to the human's notes, or both.
  finish   Close the refinement. --plan names the plan file you wrote, so the tab's
           closing card can point at it. Nothing opens it.

  --title <text>     What the refinement is about, one line. Required by new.
  --file <path>      The JSON, read from that file; `-` reads stdin.
  --replace          With new: drop the open refinement rather than refuse.
  --plan <path>      With finish: where you wrote the plan.

A question, in `new`'s `questions` and `patch`'s `questions`:

  {"id": "q1",                              short, unique in this refinement
   "title": "Where does a staged answer live?",
   "body": "One or two sentences of context.",
   "evidence": "web/js/core.js:234 keeps pane state per browser",
   "options": [{"label": "In the daemon", "detail": "survives a reload"},
               {"label": "In the browser", "detail": "no route"}],
   "recommended": 0,                        index into options, from 0
   "from": "review · architecture"}         optional: who raised it

new's file:    {"questions": [ ... ]}       (a bare [ ... ] works too)
patch's file:  {"questions": [ ... ], "replies": [{"id": "q2", "text": "..."}]}

A question can have one visual beside its words: `show`, `code` or `chart`.

`show` is for how something looks. Give each option a page, and the card draws the
page of the answer the human has marked:

  "options": [{"label": "On the tab", "show": ".plan/preview/start/tab.html"},
              {"label": "As it is"}],
  "show": ".plan/preview/start/index.html",  for the options with no page of their own
  "focus": "#ctxtabs"                        optional: a CSS selector to zoom in on

Pages are .html files in your worktree, laid out 1280 wide. Make them with
`orch refine capture`.

`show` is also for a diagram: a flow, a timeline, states. Draw it as SVG on a page
whose body says so, and it is laid out 640 wide, in the app's colours:

  <body data-orch-figure><svg viewBox="0 0 640 200">
    <rect class="box" x="0" y="60" width="180" height="60" rx="8"/>
    <text x="90" y="95" text-anchor="middle">git fails</text>
    <path class="link" d="M180 90H240" marker-end="url(#orch-arrow)"/>

  Classes: box, mark (the part it is about), bad; link, link mark, link bad; dim.

`code` is for what the code would be with each answer, in a fenced block:

  "options": [{"label": "Retry", "code": "```rust src/git.rs:80\n...\n```"},
              {"label": "Leave it"}],
  "code": "```rust src/git.rs:80\n...\n```"   for the options with none of their own

`chart` is for numbers you measured. The app draws it; send the numbers:

  "chart": {"source": "hyperfine, 20 runs", "unit": "ms",
            "bars": [{"label": "New", "value": 4700}, {"label": "Pre-cut", "value": 84}]}
  "chart": {"source": "orchd.log, 21 Dec", "unit": "MB", "x_unit": "min",
            "lines": [{"label": "daemon", "points": [[0, 41], [10, 44], [20, 90]]}]}

  A bar named exactly like an option lights up while that option is marked.

2 to 6 options per question. Every rule is checked before anything is written, so
a refused file changes nothing; the error says which question and why.

What `orch wait` returns for a refinement:
  refine · q1       an answer; the question is settled on the tab. One of your
    In the daemon   options, or the human's own words
  refine-note · q2  the human asks you something back. Reply in the
    why not both?   next patch's "replies"; the question stays open.

capture  Save the page at <url> as it renders: the DOM after its scripts ran,
         with the scripts removed and every stylesheet, font and image it links
         saved under <dir>/assets/. Then screenshot the live page and the copy and
         compare them. Exits non-zero, naming what could not be fetched, when they
         differ by more than half a percent of the pixels. Edit the copy only once
         the check passes: it is the project's own markup and classes, so an edit
         that reuses them is styled like the project.

         <url> defaults to the checkout's `capture_url`. With neither, ask the human
         for the address of their running dev server.

  --out <dir>      Where to write it. Default: .plan/refine/<page>/ in this
                   worktree. The screenshots of the check go to <dir>/.check/.
  --width <px>     The window to render in. Default 1280.
  --height <px>    Default 900.

Chrome: `ORCH_CHROME` names the binary when it is not on PATH as google-chrome or
chromium; `ORCH_CHROME_FLAGS` adds flags, such as --no-sandbox in a container.
"##;

const HELP_REVIEW: &str = r##"orch review chapters | ask | findings | draft --file <json>
orch review say --text <words> | --file <json>
orch review payload
orch review posted [--url <url>]

Put a walkthrough of a pull request on the app's Review tab, and hear what the human
says there from `orch wait`. The method is in the `walkthrough` skill; this is the
file format. --file takes `-` for stdin. What is refused changes nothing.

chapters  Every chapter so far, in order; a later call replaces them all.
  {"base": "main",                the PR's baseRefName
   "again": true,                 the human reviewed this PR before: no intent, see below
   "more": true,                  others follow; leave it out on the last call
   "chapters": [{"title": "...",
     "text": "markdown",          what it does and what it causes, 280 characters
     "check": "...",              the one question to judge here, 140; not on chapter 0
     "places": [{"path": "src/a.rs", "from": 120, "to": 148}]}],
   "rest": "markdown"}            about the files no chapter names
  Chapter 0 is the intent, and short: its text is 450 characters at most. It alone also
  takes "before" and "now", 240 each, and up to 3 "choices":
     "choices": [{"label": "80 characters", "detail": "the reason, 160"}]
  With "again" there is no intent: chapter 0 is an open point like the others, with a
  check, a text of 450 characters at most, and none of before, now and choices.
  A chapter can have one visual under its text. Chapter 0 has before and now, or this:
     "show": ".plan/review/77/flow.html"    a diagram, drawn as `orch refine --help` says
     "chart": {"source": "...", "bars": [...]}    numbers you measured, the same as there
  A chapter whose code is seen on a screen takes a screenshot over the code instead:
     "shot": {"show": ".plan/review/77/list.png",    png, jpg, webp or gif
              "caption": "the list, after this change",    80 characters
              "area": [62, 18, 30, 8]}    left, top, width, height of the part the code is
                                  about, in percent of the image; the tab zooms in on it
  A visual you changed needs a new file name, or the tab keeps the old one.
  The app takes the code from the PR's diff, so quote none. `from` and `to` are
  new-side lines, the old side's with "old": true; without them it is the whole file.
  Up to 7 chapters, and 90 lines of code in one: only what its check is judged by. The
  tab shows one visual at a time, so beside a diagram the code waits until it is asked for.
  A place that holds no change is refused. Changes in no chapter are folded on the
  last page, and the answer names them.

ask       One question, then `orch wait`. Refused while another is open.
  {"id": "tier", "title": "Inline or deep?", "body": "...", "recommended": 1,
   "options": [{"label": "Inline", "detail": "..."}, {"label": "Deep"}]}

findings  All of the review's findings, once every chapter is in. An empty list is one.
  [{"n": 1, "chapter": 2, "critical": true, "title": "...", "text": "markdown",
    "at": "src/a.rs:130"}]        chapter counts from 0; none gives it a page of its own

say       Answer a message, on the page it was sent from. With --file it can draw too:
  {"text": "markdown", "show": "..."}          or "chart", as in a chapter. Code goes in
                                  the text, in a fence that names its place:
                                  ```rust src/a.rs:120

draft     The exact comments, for the human to read before they press Post.
  {"body": "...", "comments": [{"path": "src/a.rs", "line": 130, "body": "..."}],
   "replies": [{"to": "the thread about x", "comment_id": 1, "body": "...",
                "resolve": true}]}

payload   The approved review as GitHub's API takes it, for `gh api --input`.
          Refused until they pressed Post on the last draft.

posted    Say it is posted, with the review's address. This closes your session, so post
          the replies first.

What `orch wait` returns for a review:
  review · tier                   the answer to that question
  review-chat · chapter 2: ...    a message, never an answer: reply with `say`, and the
                                  question it was sent beside stays open
  review-finish                   the verdict and which findings go: write the draft
  review-post                     they pressed Post: post what `payload` prints
"##;

const HELP_WAIT: &str = "\
orch wait

Block until the human sends you something from the Refine or the Review tab,
then print each item: where it came from, what it is about, and the words.

On the Refine tab nothing arrives before they press Send. If they sent something while you were not
waiting, the next `orch wait` returns it at once, so a Send is never lost.

When it prints `not yet`, nothing has been sent: run `orch wait` again, with
nothing in between. On Claude Code it does not print that; it keeps waiting in one
call, and the call moves to the background after two minutes and wakes you when
it returns.
";

const HELP_TELL: &str = "\
orch tell <id> --text <text>

Message another session, to settle files you both changed. The text is typed into
it as its next turn once it is idle, never in the middle of one, with your id so
it can answer with `orch tell` too. Prints whether it went in now or is queued.

**Only a session whose workspace changed a file yours did**, which is what the
daemon calls an overlap. Anyone else is refused.

**Three messages each way.** Past that the two of you are not converging, and the
question is the user's: ask them with `orch ask`.
";

const HELP_WAIT_FOR: &str = "\
orch wait-for <id>

Block until that session has finished its turn, then print `<id>  <state>` and,
for `your_turn`, why. Use it after `orch new` instead of asking `orch ls` again and
again.

It waits through a prompt that is still to be typed, and through a question the
session has for the user, which you cannot answer. So it returns when the work ended,
was interrupted or failed, or the session is gone from its pane. A session nobody
gave a prompt has no turn to finish, and the wait goes on until it does.

When it prints `not yet`, run it again, with nothing in between. On Claude Code it
does not print that; the call moves to the background and wakes you.
";

const HELP_STOP: &str = "\
orch stop <name>

Stop a process this workspace declares, the ones `orch run` starts. Only in your own
workspace, and never a shell the user opened. Its tab stays, with its output.

The user may be reading it, so stop what you started or what is in your way.
";

const HELP_RUN: &str = "\
orch run <name>

Start one of the processes this workspace declares — the tabs in the app's
drawer, `docker` or a watch build.

A *name*, not a command: the daemon resolves it against the config and refuses
anything else, so this cannot run arbitrary things. Refused when it is already
up, which is the answer you wanted anyway.
";

const HELP_AUTOMATIONS: &str = r#"orch automations ls
orch automations show <id>
orch automations add --file <rule.json>
orch automations edit <id> --file <rule.json>
orch automations rm <id>
orch automations run <id> [--pr <number> | --story <key>]
orch automations runs <id>

The rules on the app's Automations page. A rule starts an agent later, with
nobody watching, so every add, edit, rm and run is a question to the user in
the app first. Each blocks until they answer, and a no changes nothing.

  ls     One line per rule: `id  on|off  name`.
  show   One rule as JSON, the shape add and edit take. To change a rule, save
         this to a file, change the file, and pass it to edit.
  add    A new rule from the file. Without an "id" it gets a new one, which is
         printed. The daemon checks it the way the page does, before asking.
  edit   Replace the rule with this id by the file. The user sees what changes.
  rm     Delete the rule and its past runs.
  run    Start it now, like Run now on the page: its conditions and its limit
         are skipped. A rule on PRs or reviews needs --pr, one on stories
         --story; a rule on the clock or on an epic needs neither.

  runs   What became of it, newest first: `age  state  about  text  session`. A
         `skipped` run says which condition was not true.

  --file <path>   The rule as JSON. `-` reads it from stdin.

A rule:

  {
    "name": "Fix red checks",
    "on": true,
    "when": [{ "type": "pr.checks_red" }],
    "if":   [{ "type": "usage.claude", "is": "less", "percent": 80 }],
    "do":   { "agent": "claude", "prompt": "the checks on #{pr} are red; fix them",
              "in": "own-worktree" }
  }

"when" is one or more of: pr.opened, pr.checks_red, pr.needs_you, pr.conflict,
pr.merged, pr.parent_merged, review.requested, review.waiting, clock.at,
clock.every, clock.month, clock.once, clock.limit, story.added, story.assigned,
story.state, epic.over. All of one rule listen to the same
thing: PRs and reviews, the clock, or stories.

"do" runs a prompt, or a skill: "skill": "orchd:fix-pr" with "args". "in" is
own-worktree, new-worktree or main. "model" and "effort" are optional. For a
rule on PRs, "labels": { "remove": "A", "add": "B" } changes labels instead,
with no agent; one of the two is enough.

A review.waiting starts when more than "over" reviews wait on the user, 3 when
unset and 0 for always, and goes on until none waits. It keeps a few open at once
and starts the next when one is finished.

A pr.checks_red gives up after "tries" failed tries in a row, 3 when unset.
`show` on a rule the user made on the page
is the quickest way to see a clock or a story trigger, and the conditions.
"#;

const HELP_OUTSIDE: &str = "\
orch outside <path>

Ask to run git outside this session's own worktree. The push guard refuses that
by default; this puts the question to the user and remembers a yes for that folder
for the rest of the session. Another folder is another question. Blocks until they
answer, then prints `allowed` or `refused`.

  <path>  What you were refused, named in the question so the answer is informed.
          A yes covers this folder and what is under it, and nothing else.
";

const HELP_GUARD: &str = "\
orch guard push [--base <branch>] [--main <path>] [--worktrees <path>] [--ask-base]
                [--agent agy]

Not for you to call. The daemon registers this as a PreToolUse hook; it reads the
payload on stdin and exits 2 to refuse a dangerous push, or a git command aimed
out of the area the session works in.

  --base <branch>     The base branch, which a push may not write unasked.
                      Defaults to the daemon's configured upstream ref.
  --ask-base          Ask the person before a push that writes the base branch,
                      instead of refusing it. For an agent whose hooks can ask.
  --agent agy         Read Antigravity's payload, and refuse in its words: JSON on
                      stdout and exit 0, because it ignores any other exit code.
  --main <path>       The main checkout. Without it both boundary rules are
                      skipped, since there is nothing to measure against.
  --worktrees <path>  Where the daemon keeps its worktrees. A session standing in
                      main is asked before it aims git into one of them; without
                      it that half is skipped.
";

const HELP_OPEN: &str = "\
orch open [<path>]

Open a folder in the running app, the current one when no path is given: switched
to when it is already open, and reviewed first when it is new. Works from any
shell, not only inside a session. Fails when the app is not running.
";

const HELP_HOOK: &str = "\
orch hook <route>

Not for you to call. The daemon registers this as each of a Codex session's hooks:
it posts the payload on stdin to the daemon's `/hooks/<route>` and prints the
answer, if there is one, for Codex to read. `orch hook agy` is Antigravity's, for
every event: the payload says which, and so which route. Always exits 0.
";

const HELP_STATUS_LINE: &str = "\
orch status-line

Not for you to call. The daemon registers this as each Claude Code session's status
line, the one place that says how much of the session limit is used: it posts the
payload on stdin to the daemon, then runs your own status line, from the project's
or your settings, and prints what that says. Always exits 0.
";

/// The states `--state` will accept, which are the ones `model::State` has.
///
/// Checked rather than passed through, because an unknown state filters everything
/// out and an empty list reads as "no sessions" rather than "you typo'd".
const STATES: [&str; 7] = [
    "starting",
    "working",
    "your_turn",
    "build_failing",
    "error",
    "exited",
    "archived",
];

fn help_for(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "new" => HELP_NEW,
        "kill" => HELP_KILL,
        "rename" => HELP_RENAME,
        "pr" => HELP_PR,
        "done" => HELP_DONE,
        "teardown" => HELP_TEARDOWN,
        "ls" => HELP_LS,
        "ask" => HELP_ASK,
        "wait" => HELP_WAIT,
        "wait-for" => HELP_WAIT_FOR,
        "stop" => HELP_STOP,
        "refine" => HELP_REFINE,
        "review" => HELP_REVIEW,
        "tell" => HELP_TELL,
        "run" => HELP_RUN,
        "outside" => HELP_OUTSIDE,
        "automations" => HELP_AUTOMATIONS,
        "guard" => HELP_GUARD,
        "hook" => HELP_HOOK,
        "status-line" => HELP_STATUS_LINE,
        "open" => HELP_OPEN,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// The argv guard
// ---------------------------------------------------------------------------

/// Whether a flag takes a value, and whether that value may be left off.
#[derive(Clone, Copy, PartialEq)]
enum Arity {
    /// Presence is the whole meaning — `--all`.
    Flag,
    /// The next word is the value, and there must be one.
    Value,
    /// A value when the next word is not itself a flag. `--worktree` alone means
    /// "cut one, you name it"; `--worktree fixer-a` names it.
    Maybe,
}

/// What each command accepts. **This table is the whole of the argv guard.**
///
/// `orch new --help` used to *spawn a session*: an unrecognised argument was
/// ignored, so the probe every CLI in the world answers for free became a side
/// effect with an empty prompt and, at the time, no way to undo it. A command whose
/// job is a side effect must never act on an argv it only partly understood, so
/// anything missing from here is refused with a usage line and a non-zero exit.
fn spec(cmd: &str) -> Option<&'static [(&'static str, Arity)]> {
    Some(match cmd {
        "new" => &[
            ("--project", Arity::Value),
            ("--workspace", Arity::Value),
            ("--worktree", Arity::Maybe),
            ("--prompt", Arity::Value),
            ("--model", Arity::Value),
            ("--effort", Arity::Value),
        ],
        "kill" => &[],
        "rename" => &[],
        "pr" => &[
            ("--add", Arity::Value),
            ("--remove", Arity::Value),
            ("--clear", Arity::Flag),
        ],
        "teardown" => &[],
        "done" => &[],
        "ls" => &[("--state", Arity::Value), ("--all", Arity::Flag)],
        "ask" => &[
            ("--question", Arity::Value),
            ("--detail", Arity::Value),
            ("--thread", Arity::Value),
            ("--option", Arity::Value),
            ("--free", Arity::Value),
        ],
        "tell" => &[("--text", Arity::Value)],
        "wait" => &[],
        "wait-for" => &[],
        "stop" => &[],
        "refine" => &[
            ("--title", Arity::Value),
            ("--file", Arity::Value),
            ("--replace", Arity::Flag),
            ("--plan", Arity::Value),
            ("--out", Arity::Value),
            ("--width", Arity::Value),
            ("--height", Arity::Value),
        ],
        "review" => &[
            ("--file", Arity::Value),
            ("--text", Arity::Value),
            ("--url", Arity::Value),
        ],
        "run" => &[],
        "outside" => &[],
        "automations" => &[
            ("--file", Arity::Value),
            ("--pr", Arity::Value),
            ("--story", Arity::Value),
        ],
        "guard" => &[
            ("--base", Arity::Value),
            ("--ask-base", Arity::Flag),
            ("--main", Arity::Value),
            ("--worktrees", Arity::Value),
            ("--agent", Arity::Value),
        ],
        "hook" => &[],
        "status-line" => &[],
        "open" => &[],
        _ => return None,
    })
}

/// How many bare words a command takes, and what to say when one is missing.
fn words_wanted(cmd: &str) -> (usize, &'static str) {
    match cmd {
        "kill" => (1, "kill needs the id of a session"),
        // Two, so an unquoted name with a space is refused rather than cut to
        // its first word — a name that is silently half of what you typed is
        // worse than a refusal that says to quote it.
        "rename" => (
            2,
            "rename needs the id of a session and a name (quoted, if it has spaces)",
        ),
        "teardown" => (
            1,
            "teardown needs the name of a worktree — `orch ls` prints them",
        ),
        "run" => (1, "run needs the name of a process"),
        "stop" => (1, "stop needs the name of a process"),
        "wait-for" => (1, "wait-for needs the id of a session"),
        "tell" => (1, "tell needs the id of the session to message"),
        "outside" => (1, "outside needs the path you were refused"),
        // `guard push`: the sub-verb is a word, and `guard` checks which one.
        "guard" => (1, "the only guard is `orch guard push`"),
        "hook" => (1, "hook needs the route it posts to"),
        "refine" => (1, "refine needs new, patch, finish or capture"),
        "review" => (
            1,
            "review needs chapters, ask, findings, say, draft, payload or posted",
        ),
        "automations" => (1, "automations needs ls, show, add, edit, rm, run or runs"),
        _ => (0, ""),
    }
}

#[derive(Default, Debug)]
struct Parsed {
    /// Flag to value, in the order given. A `Flag`, and a `Maybe` with nothing
    /// after it, store an empty string — so `has` answers on presence and `value`
    /// on content, and the two questions stay separate.
    given: Vec<(String, String)>,
    words: Vec<String>,
}

impl Parsed {
    fn has(&self, name: &str) -> bool {
        self.given.iter().any(|(n, _)| n == name)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.given
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Every occurrence, in order — `--option` is repeatable.
    fn every(&self, name: &str) -> Vec<&str> {
        self.given
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }
}

fn parse(cmd: &str, args: &[String]) -> Result<Parsed, String> {
    let spec = spec(cmd).ok_or_else(|| format!("unknown command `{cmd}`"))?;
    let known = |w: &str| spec.iter().any(|(n, _)| *n == w);

    let mut out = Parsed::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !a.starts_with('-') {
            out.words.push(a.to_string());
            i += 1;
            continue;
        }
        let Some(&(_, arity)) = spec.iter().find(|(n, _)| *n == a) else {
            return Err(format!("unknown flag {a} for `orch {cmd}`"));
        };
        match arity {
            Arity::Flag => {
                out.given.push((a.to_string(), String::new()));
                i += 1;
            }
            // A value that is itself one of this command's flags is a *missing*
            // value: `orch new --prompt --workspace x` left a word out. Anything
            // else is taken verbatim, so a prompt that happens to start with a dash
            // still works — refusing prose for its first character would be its own
            // bug.
            Arity::Value => match args.get(i + 1) {
                Some(v) if !known(v) => {
                    out.given.push((a.to_string(), v.clone()));
                    i += 2;
                }
                _ => return Err(format!("{a} needs a value")),
            },
            // Stricter, because here there is nothing to tell an omitted optional
            // value from a value: anything dash-led ends the flag.
            Arity::Maybe => match args.get(i + 1) {
                Some(v) if !v.starts_with('-') => {
                    out.given.push((a.to_string(), v.clone()));
                    i += 2;
                }
                _ => {
                    out.given.push((a.to_string(), String::new()));
                    i += 1;
                }
            },
        }
    }

    let (wanted, missing) = words_wanted(cmd);
    if out.words.len() < wanted {
        return Err(missing.to_string());
    }
    // `orch pr` takes one optional word: no id is the calling session. `orch
    // refine capture` takes one after its verb, the URL, which is optional.
    let wanted = match cmd {
        "pr" => 1,
        "refine" if out.words[0] == "capture" => 2,
        // Every verb but `ls` and `add` names a rule.
        "automations" => match out.words[0].as_str() {
            "ls" | "add" => 1,
            verb => {
                if out.words.len() < 2 {
                    return Err(format!("automations {verb} needs the id of a rule"));
                }
                2
            }
        },
        _ => wanted,
    };
    if out.words.len() > wanted {
        return Err(format!(
            "`orch {cmd}` does not take `{}`",
            out.words[wanted]
        ));
    }
    Ok(out)
}

/// A PR number as a person writes one: `123`, `#123`, or the PR's URL.
fn pr_number(raw: &str) -> Result<u64, Failure> {
    let raw = raw.trim();
    let tail = raw.split_once("/pull/").map_or(raw, |(_, rest)| {
        rest.split(['/', '?', '#']).next().unwrap_or("")
    });
    tail.trim_start_matches('#')
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            format!("`{raw}` is not a PR number: write 123, #123 or the PR's URL").into()
        })
}

// ---------------------------------------------------------------------------
// Talking to the daemon
// ---------------------------------------------------------------------------

/// The three variables, and a refusal that names the ones that are absent.
///
/// The old message said "only runs inside a session the daemon started" for every
/// subset, which sends the reader to look at *where they are* — and the session
/// that produced this complaint was in exactly the right place, missing two
/// variables because `spawn_worktree_session` built its environment by hand.
///
/// It does not say whose fault a subset is, because from here that is unknowable:
/// `ORCH_SESSION_ID` is set for every session the daemon starts, since the hooks
/// correlate on it, while `ORCH_URL` and the ask token are the *ask channel* — and
/// a run with nothing to ask legitimately has none. Naming the variables is the
/// part that saves the time either way.
fn session_env() -> Result<(String, String, String), String> {
    let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let (url, me, token) = (
        get("ORCH_URL"),
        get("ORCH_SESSION_ID"),
        get("ORCH_ASK_TOKEN"),
    );
    let missing: Vec<&str> = [
        ("ORCH_URL", url.is_none()),
        ("ORCH_SESSION_ID", me.is_none()),
        ("ORCH_ASK_TOKEN", token.is_none()),
    ]
    .into_iter()
    .filter(|(_, absent)| *absent)
    .map(|(k, _)| k)
    .collect();

    if let (Some(url), Some(me), Some(token)) = (url, me, token) {
        return Ok((url, me, token));
    }

    match missing.len() {
        3 => Err("this only runs inside a session the daemon started — \
                  ORCH_URL, ORCH_SESSION_ID and ORCH_ASK_TOKEN are all unset"
            .into()),
        _ => Err(format!(
            "{} not set, so there is no channel to the daemon from here — \
             an interactive session is given all three",
            missing.join(" and ")
        )),
    }
}

/// A refusal, and what a script should make of it.
///
/// **An exit code, because matching on English is the alternative.** Every one of
/// the daemon's refusals used to be a `400` and this binary exited `1` for all of
/// them, so a script could not tell "that session is gone" from "wait, an agent is
/// mid-turn" from "the daemon fell over" without reading the sentence. The daemon
/// answers `404` and `409` for the two it can name (`orchd::api::Refusal`), and
/// these are the two codes that carry it out:
///
/// * **4** — nothing here by that name. Retrying will not help.
/// * **9** — here, but held. Retrying later is exactly the thing to do.
/// * **1** — everything else, which is what it always was.
///
/// The message is unchanged in all three: the code is for a script and the
/// sentence is for a person, and neither has to give way to the other.
#[derive(Debug)]
struct Failure {
    message: String,
    code: u8,
}

impl Failure {
    fn of(message: impl Into<String>) -> Self {
        Failure {
            message: message.into(),
            code: 1,
        }
    }

    /// The code an HTTP status means to a caller of this binary.
    fn from_status(status: u32, message: impl Into<String>) -> Self {
        Failure {
            message: message.into(),
            code: match status {
                404 => 4,
                409 => 9,
                _ => 1,
            },
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::of(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Failure::of(message)
    }
}

/// One blocking HTTP call, via `curl`.
///
/// `curl` rather than an HTTP crate on purpose: this binary rides in the same
/// tarball as the app, and the daemon already shells to `curl` for its own
/// GitHub calls. A second TLS stack for loopback JSON would be all cost.
fn http(method: &str, url: &str, token: &str, body: Option<&str>) -> Result<String, Failure> {
    let mut cmd = std::process::Command::new("curl");
    // `-w` puts the status on the end, because it is the half `reply` cannot infer:
    // the body of a refusal says what went wrong and the status says what kind.
    cmd.args([
        "-sS",
        "-w",
        "\n%{http_code}",
        "-X",
        method,
        "-H",
        &format!("x-orch-ask: {token}"),
    ]);
    if let Some(b) = body {
        cmd.args(["-H", "content-type: application/json", "-d", b]);
    }
    cmd.arg(url);
    let out = cmd.output().map_err(|e| format!("running curl: {e}"))?;
    if !out.status.success() {
        return Err(Failure::of(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').unwrap_or((text.as_str(), "0"));
    Ok(format!("{}\n{}", status.trim(), body))
}

/// The daemon's reply, or its `{"error": …}` as an `Err`.
///
/// This used to be a hand-rolled field scan, on the grounds that the replies are
/// flat and a real parser bought nothing. `orch ls` ended that: the snapshot is
/// nested, its session objects hold objects of their own, and the scan read the
/// wrong `"state"` and the wrong `"id"` often enough to need two comments saying
/// where to start looking. `serde_json` is already linked in for the guard's
/// payload, so there is nothing left to save.
/// Block until an ask is answered: the option value, and the words if any came.
///
/// Each poll blocks up to a minute and comes back "not yet"; looping is what makes
/// a human taking ten minutes safe. Shared by `ask` and `outside`, which differ
/// only in what they do with the answer — the loop was `ask`'s alone and the second
/// caller is exactly when a copy would start drifting.
fn await_answer(base: &str, me: &str, token: &str, ask: &str) -> Result<(String, String), Failure> {
    loop {
        let r = http(
            "GET",
            &format!("{base}/api/session/{me}/ask/{ask}/wait"),
            token,
            None,
        )?;
        let v = reply(&r)?;
        if v.get("answered").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        return Ok((
            v.get("answer")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            v.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        ));
    }
}

/// POST a `kill`, `rename`, `teardown` or `new --project`, and when it reaches past
/// what you spawned, wait on the person's answer and POST again to spend the yes.
/// `None` is a no.
fn approved_post(
    base: &str,
    me: &str,
    token: &str,
    url: &str,
    body: Option<&str>,
) -> Result<Option<Value>, Failure> {
    let v = reply(&http("POST", url, token, body)?)?;
    let Some(ask) = v.get("ask").and_then(Value::as_str) else {
        return Ok(Some(v));
    };
    let (answer, _) = await_answer(base, me, token, ask)?;
    if answer != orchd::api::APPROVE && answer != orchd::api::APPROVE_ALWAYS {
        return Ok(None);
    }
    Ok(Some(reply(&http("POST", url, token, body)?)?))
}

/// What `--file` names, as JSON, or stdin for `-`.
///
/// A file rather than an argument: a round of questions or a rule is JSON with
/// quotes in it, which no shell quotes reliably.
fn json_file(a: &Parsed) -> Result<Value, Failure> {
    let path = a.value("--file").ok_or("this needs --file <path>")?;
    let raw = if path == "-" {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)
            .map_err(|e| format!("reading stdin: {e}"))?;
        s
    } else {
        std::fs::read_to_string(path).map_err(|e| format!("reading {path}: {e}"))?
    };
    serde_json::from_str(&raw).map_err(|e| format!("{path} is not JSON: {e}").into())
}

/// One run of a rule as `orch automations runs` prints it. An age rather than a time,
/// because an agent has no clock to hold one against.
fn run_line(r: &Value, now_ms: u64) -> String {
    let at = r.get("at_ms").and_then(Value::as_u64).unwrap_or(now_ms);
    let mins = now_ms.saturating_sub(at) / 60_000;
    let age = match mins {
        0..=59 => format!("{mins}m"),
        60..=2879 => format!("{}h", mins / 60),
        _ => format!("{}d", mins / 1440),
    };
    let about = match r.get("number").and_then(Value::as_u64) {
        Some(n) => format!("#{n}"),
        None => str_at(r, "about"),
    };
    // One line a run: the text can be an agent's or git's own, with breaks in it.
    let text = str_at(r, "text");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let session = str_at(r, "session");
    format!("{age}  {}  {about}  {text}  {session}", str_at(r, "state"))
}

/// `orch automations`.
fn automations(a: &Parsed, base: &str, me: &str, token: &str) -> Result<String, Failure> {
    let state = || -> Result<Value, Failure> {
        reply(&http("GET", &format!("{base}/api/state"), token, None)?)
    };
    let list = |snap: &Value, at: &str| -> Vec<Value> {
        let found = snap.pointer(at).and_then(Value::as_array);
        found.cloned().unwrap_or_default()
    };
    let rules =
        || -> Result<Vec<Value>, Failure> { Ok(list(&state()?, "/automations/rules/rules")) };
    let unknown = |id: &str| format!("there is no rule {id} — `orch automations ls` lists them");
    let id = a.words.get(1).map(String::as_str).unwrap_or("");
    let post = |route: &str, body: Value| {
        approved_post(
            base,
            me,
            token,
            &format!("{base}/api/session/{me}/{route}"),
            Some(&body.to_string()),
        )
    };
    match a.words[0].as_str() {
        "ls" => {
            let lines: Vec<String> = rules()?
                .iter()
                .map(|r| {
                    let on = r.get("on").and_then(Value::as_bool) == Some(true);
                    format!(
                        "{}  {}  {}",
                        str_at(r, "id"),
                        if on { "on" } else { "off" },
                        str_at(r, "name")
                    )
                })
                .collect();
            Ok(if lines.is_empty() {
                "no automations".to_string()
            } else {
                lines.join("\n")
            })
        }
        "show" => {
            let rule = rules()?
                .into_iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(id))
                .ok_or_else(|| unknown(id))?;
            serde_json::to_string_pretty(&rule).map_err(|e| e.to_string().into())
        }
        "runs" => {
            let snap = state()?;
            if !list(&snap, "/automations/rules/rules")
                .iter()
                .any(|r| str_at(r, "id") == id)
            {
                return Err(unknown(id).into());
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            let lines: Vec<String> = list(&snap, "/automations/runs")
                .iter()
                .filter(|r| str_at(r, "rule") == id)
                .map(|r| run_line(r, now))
                .collect();
            Ok(if lines.is_empty() {
                "no runs".to_string()
            } else {
                lines.join("\n")
            })
        }
        verb @ ("add" | "edit") => {
            let mut rule = json_file(a)?;
            let fields = rule.as_object_mut().ok_or("a rule is a JSON object")?;
            let replace = verb == "edit";
            if replace {
                fields.insert("id".into(), json!(id));
            } else if !fields.contains_key("id") {
                fields.insert("id".into(), json!(uuid::Uuid::new_v4()));
            }
            let id = str_at(&rule, "id");
            let body = json!({ "rule": rule, "replace": replace });
            Ok(match post("rule-save", body)? {
                Some(_) if replace => format!("changed {id}"),
                Some(_) => format!("added {id}"),
                None => format!("nothing saved — the user said no to {verb}ing the rule"),
            })
        }
        "rm" => Ok(match post("rule-delete", json!({ "rule": id }))? {
            Some(_) => format!("deleted {id}"),
            None => format!("kept {id} — the user said no to deleting it"),
        }),
        "run" => {
            let mut body = json!({ "rule": id });
            if let Some(n) = a.value("--pr") {
                body["number"] = json!(pr_number(n)?);
            }
            if let Some(k) = a.value("--story") {
                body["story"] = json!(k);
            }
            Ok(match post("rule-run", body)? {
                Some(v) if v.get("session").is_some_and(Value::is_string) => {
                    format!("started {}", str_at(&v, "session"))
                }
                // A rule that changes labels starts no session.
                Some(_) => format!("ran {id}"),
                None => format!("not run — the user said no to running {id}"),
            })
        }
        other => {
            Err(format!("automations {other}: use ls, show, add, edit, rm, run or runs").into())
        }
    }
}

/// `orch refine capture`: the page as it renders, saved and checked.
fn refine_capture(a: &Parsed, base: &str, token: &str) -> Result<String, Failure> {
    let url = match a.words.get(1) {
        Some(u) => u.clone(),
        None => {
            let snap = reply(&http("GET", &format!("{base}/api/state"), token, None)?)?;
            snap.get("capture_url")
                .and_then(Value::as_str)
                .filter(|u| !u.is_empty())
                .map(str::to_string)
                .ok_or(
                    "no address to capture: pass the URL of the running dev server, or ask the \
                     human for it (the checkout's `capture_url` is unset)",
                )?
        }
    };
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!("{url} is not an http address").into());
    }
    let px = |flag: &str, def: u32| -> Result<u32, Failure> {
        a.value(flag)
            .map(|v| {
                v.parse::<u32>()
                    .ok()
                    .filter(|n| (200..=4000).contains(n))
                    .ok_or(format!("{flag} {v}: a number of pixels, 200 to 4000"))
            })
            .transpose()
            .map(|v| v.unwrap_or(def))
            .map_err(Failure::of)
    };
    let (width, height) = (px("--width", 1280)?, px("--height", 900)?);
    let page = url
        .split("://")
        .nth(1)
        .and_then(|r| r.split_once('/'))
        .map(|(_, p)| p.split(['?', '#']).next().unwrap_or(""))
        .unwrap_or("")
        .trim_matches('/')
        .replace('/', "-");
    let out = std::path::PathBuf::from(a.value("--out").map(str::to_string).unwrap_or_else(|| {
        format!(
            ".plan/refine/{}",
            if page.is_empty() {
                "home"
            } else {
                page.as_str()
            }
        )
    }));

    let chrome = capture::chrome()?;
    let dom = capture::dump_dom(&chrome, &url, width, height)?;
    let (html, report) = capture::localize(&dom, &url, &out, &capture::Curl)?;
    let index = out.join("index.html");
    std::fs::write(&index, html).map_err(|e| format!("writing {}: {e}", index.display()))?;

    let check = out.join(".check");
    std::fs::create_dir_all(&check).map_err(|e| format!("creating {}: {e}", check.display()))?;
    let (live, copy) = (check.join("live.png"), check.join("capture.png"));
    let _ = std::fs::remove_file(&live);
    let _ = std::fs::remove_file(&copy);
    let abs = std::fs::canonicalize(&index).map_err(|e| format!("{}: {e}", index.display()))?;
    capture::screenshot(&chrome, &url, &live, width, height)?;
    capture::screenshot(
        &chrome,
        &format!("file://{}", abs.display()),
        &copy,
        width,
        height,
    )?;
    let diff = capture::differ(&live, &copy)?;
    let off = diff.share;
    let place = diff
        .bounds
        .map(|(x, y, w, h)| format!(", all inside {w}×{h} px at x {x}, y {y} of {width}×{height}"))
        .unwrap_or_default();

    let mut said = format!(
        "captured {url} into {}\n  {} stylesheet{}, {} font{} and image{}",
        index.display(),
        report.stylesheets,
        if report.stylesheets == 1 { "" } else { "s" },
        report.other,
        if report.other == 1 { "" } else { "s" },
        if report.other == 1 { "" } else { "s" },
    );
    for (u, why) in &report.missing {
        said.push_str(&format!("\n  missing: {u} ({why})"));
    }
    let pct = off * 100.0;
    if off > capture::TOLERANCE {
        return Err(format!(
            "{said}\ncheck failed: {pct:.2}% of the pixels differ from the live page{place} (compare {} and {}). \
             Fix what is missing before you edit the capture — unless that box is only dev-server chrome the \
             live page draws on top, such as an error badge, which the capture is right to leave out.",
            live.display(),
            copy.display()
        )
        .into());
    }
    said.push_str(&format!(
        "\ncheck: {pct:.2}% of the pixels differ{place}, so the capture matches the live page. \
         Copy {} per answer and edit the copies.",
        index.display()
    ));
    Ok(said)
}

/// What `orch wait` prints when something was sent: one block per item, oldest
/// first, so the agent reads them in the order they were staged.
fn released_items(v: &Value) -> String {
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = format!("sent: {}\n", items.len());
    for i in &items {
        let source = i.get("source").and_then(Value::as_str).unwrap_or("?");
        let reference = i.get("ref").and_then(Value::as_str).unwrap_or("");
        let text = i.get("text").and_then(Value::as_str).unwrap_or("");
        out.push('\n');
        out.push_str(source);
        if !reference.is_empty() {
            out.push_str(" · ");
            out.push_str(reference);
        }
        out.push('\n');
        for line in text.lines() {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

/// What `orch wait` prints when it hands the call back with nothing sent.
const NOT_YET: &str = "not yet: nothing has been sent. Run `orch wait` again.";

fn reply(out: &str) -> Result<Value, Failure> {
    // `http` puts the status on the first line. A caller that built this string
    // itself (a test) has no status, and `0` then means "unknown", which maps to
    // the ordinary exit code.
    let (status, body) = out.trim_start().split_once('\n').unwrap_or(("0", out));
    let status: u32 = status.trim().parse().unwrap_or(0);
    let v: Value = serde_json::from_str(body.trim()).map_err(|e| {
        Failure::from_status(
            status,
            format!(
                "the daemon answered something that is not JSON ({e}): {}",
                body.trim()
            ),
        )
    })?;
    if let Some(err) = v.get("error").and_then(Value::as_str) {
        return Err(Failure::from_status(status, err));
    }
    Ok(v)
}

fn str_at(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or("-")
        .to_string()
}

// ---------------------------------------------------------------------------

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    };

    /* **Three commands nobody types, answered before anything else.** What follows
    `exec-disclaimed --` is an agent's whole argv, which may hold `--help` or any
    other word, so it must not reach help or the argv guard below. */
    match cmd {
        "exec-disclaimed" => return disclaim::exec(&args[1..]),
        "responsible-pid" => return disclaim::responsible(&args[1..]),
        // The app's, once per Stop of the record button. Not a session's, so it
        // needs none of the session environment the guard below asks for.
        "transcribe" => return transcribe::run(&args[1..]),
        _ => {}
    }

    // **Before everything, including the guard and the session environment.** No
    // ordering further down can make `orch new --help` not have spawned a session,
    // so help is answered here and nothing else runs at all. A `--prompt "--help"`
    // is caught by this too; erring towards printing help is the harmless direction.
    if matches!(cmd, "-h" | "--help" | "help") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args[1..].iter().any(|a| a == "-h" || a == "--help") {
        return match help_for(cmd) {
            Some(h) => {
                print!("{h}");
                ExitCode::SUCCESS
            }
            None => {
                eprintln!("orch: unknown command `{cmd}`\n\n{USAGE}");
                ExitCode::FAILURE
            }
        };
    }

    let parsed = match parse(cmd, &args[1..]) {
        Ok(p) => p,
        Err(e) => {
            // The usage with the refusal, so a wrong flag does not cost a second
            // command to find out what the right ones were.
            let usage = help_for(cmd).unwrap_or(USAGE);
            eprintln!("orch: {e}\n\n{usage}");
            return ExitCode::FAILURE;
        }
    };

    // The guard is spawned by Claude Code, not by the daemon, so `ORCH_URL` and the
    // ask token are not guaranteed to be there. It asks the daemon one thing when
    // they are (the worktree grant) and refuses as usual when they are not, so it
    // is the one command that must not be gated on a session environment.
    if cmd == "guard" {
        return guard(&parsed);
    }
    // The same for a hook, which never carries an ask token.
    if cmd == "hook" {
        return hook(&parsed);
    }
    if cmd == "status-line" {
        return status_line();
    }
    // And `open`, which talks to the app rather than to a checkout's daemon, so it
    // works from any shell and needs no session at all.
    if cmd == "open" {
        return open_project(&parsed);
    }
    match run(cmd, &parsed) {
        Ok(out) => {
            if !out.is_empty() {
                println!("{out}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("orch: {e}");
            // The kind, for a script. A person reads the line above and gets the
            // same sentence either way — see `Failure`.
            ExitCode::from(e.code)
        }
    }
}

/// `orch open [<path>]`: hand a folder to the running app, like `code .`.
fn open_project(a: &Parsed) -> ExitCode {
    let path = match a.words.first() {
        Some(p) => std::path::PathBuf::from(p),
        None => match std::env::current_dir() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("orch: cannot read the current folder: {e}");
                return ExitCode::FAILURE;
            }
        },
    };
    // Absolute before it leaves, because the app resolves it against its own cwd.
    let path = std::path::absolute(&path).unwrap_or(path);
    match orchd_serve::link::open_project(orchd_serve::host::PORT, &path.to_string_lossy()) {
        Ok(()) => {
            println!("opened {} in the app", path.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("orch: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// `orch hook <route>`: one of a Codex session's hooks, handed to the daemon.
///
/// **Codex runs only command hooks**, where Claude Code posts to the daemon over
/// HTTP itself, so this is that HTTP hook as a process: the same route, the same
/// `X-Orch-Session` correlation, and the daemon's answer on stdout, which Codex
/// reads in Claude Code's own `hookSpecificOutput` shape.
///
/// The command line is the same for every session, the session coming from the
/// environment. That is what keeps Codex's trust in it stable: Codex hashes each
/// hook's definition and runs only one whose hash it was told to trust, so a
/// session id in the argv would be a new hash, and a new trust, per session.
///
/// **`orch hook agy` is Antigravity's**, whose payloads and answers are its own:
/// [`orchd::agy::translate`] finds the route and the body, and
/// [`orchd::agy::answer`] turns the daemon's answer back.
///
/// An observer like the rest: a missing variable, a dead daemon and a refusal all
/// exit 0 with nothing printed, because a hook that fails would fail the turn.
fn hook(a: &Parsed) -> ExitCode {
    use std::io::{Read, Write};
    let agy = a.words[0] == "agy";
    let mut route = a.words[0].as_str();
    // A route, never a URL fragment: this goes into a URL unescaped.
    if !route
        .chars()
        .all(|c| c.is_ascii_lowercase() || matches!(c, '-' | '_' | '/'))
    {
        return ExitCode::SUCCESS;
    }
    let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let (Some(url), Some(me)) = (get("ORCH_URL"), get("ORCH_SESSION_ID")) else {
        return ExitCode::SUCCESS;
    };
    let mut payload = Vec::new();
    if std::io::stdin().read_to_end(&mut payload).is_err() {
        return ExitCode::SUCCESS;
    }
    if agy {
        let Some((to, body)) = serde_json::from_slice::<Value>(&payload)
            .ok()
            .and_then(|v| orchd::agy::translate(&v))
        else {
            return ExitCode::SUCCESS;
        };
        route = to;
        payload = body.to_string().into_bytes();
    }
    let child = std::process::Command::new("curl")
        .args([
            // `-f`: a refusal's `{"error": …}` is not an answer Codex can read.
            "-fsS",
            // The daemon answers every observer on arrival (`hooks::detach`), so
            // this is a bound on a daemon that is not there, not on the work.
            "-m",
            "2",
            "-X",
            "POST",
            "-H",
            "content-type: application/json",
            "-H",
            &format!("x-orch-session: {me}"),
            "--data-binary",
            "@-",
            &format!("{url}/hooks/{route}"),
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return ExitCode::SUCCESS;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&payload);
    }
    let Ok(out) = child.wait_with_output() else {
        return ExitCode::SUCCESS;
    };
    let mut body = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if agy {
        let said = serde_json::from_str(&body).unwrap_or(Value::Null);
        body = orchd::agy::answer(&said).to_string();
    }
    // `{}` is every observer's answer, and it says nothing to Codex either.
    if out.status.success() && !body.is_empty() && body != "{}" {
        println!("{body}");
    }
    ExitCode::SUCCESS
}

/// `orch status-line`: tell the daemon, then be the status line somebody chose.
///
/// The daemon's `--settings` value wins over every other, so without the second half
/// a session in here would lose the line its user has everywhere else. Nothing here
/// may fail or wait: Claude Code draws what this prints under every answer.
fn status_line() -> ExitCode {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let mut payload = Vec::new();
    if std::io::stdin().read_to_end(&mut payload).is_err() {
        return ExitCode::SUCCESS;
    }
    let feed = |mut c: Command| {
        let mut child = c.stdin(Stdio::piped()).spawn().ok()?;
        let _ = child.stdin.take()?.write_all(&payload);
        Some(child)
    };
    let told = std::env::var("ORCH_URL").ok().and_then(|url| {
        let mut c = Command::new("curl");
        c.args(["-sS", "-m", "1", "-X", "POST"])
            .args([
                "-H",
                "content-type: application/json",
                "--data-binary",
                "@-",
            ])
            .arg(format!("{url}/hooks/status-line"))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        feed(c)
    });
    let yours = serde_json::from_slice::<Value>(&payload)
        .ok()
        .and_then(|v| own_status_line(&v));
    if let Some(line) = yours {
        let mut c = Command::new("sh");
        c.args(["-c", &line]);
        if let Some(mut child) = feed(c) {
            let _ = child.wait();
        }
    }
    if let Some(mut child) = told {
        let _ = child.wait();
    }
    ExitCode::SUCCESS
}

/// The status line command from your own settings, in the order Claude Code reads
/// them: the project's local file, the project's, yours.
fn own_status_line(payload: &Value) -> Option<String> {
    let project = payload
        .pointer("/workspace/project_dir")
        .or_else(|| payload.get("cwd"))
        .and_then(Value::as_str)
        .map(|d| PathBuf::from(d).join(".claude"));
    let user = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")));
    let files = [
        project.as_ref().map(|p| p.join("settings.local.json")),
        project.as_ref().map(|p| p.join("settings.json")),
        user.map(|u| u.join("settings.json")),
    ];
    files.into_iter().flatten().find_map(|f| {
        let v: Value = serde_json::from_slice(&std::fs::read(f).ok()?).ok()?;
        let line = v.pointer("/statusLine/command")?.as_str()?;
        (!line.trim().is_empty()).then(|| line.to_string())
    })
}

/// `orch guard push` — the `PreToolUse` hook body.
///
/// Exit 2 refuses the tool call and shows stderr to the model; everything else
/// lets it through. Antigravity's refusal is JSON and exit 0 ([`orchd::agy::deny`]).
/// **Every unreadable thing here exits 0 on purpose**: a guard
/// that blocks a turn because a payload changed shape would be worse than the
/// mistake it is watching for, and the rules it enforces are a safety net rather
/// than a boundary (see `orchd::guard`).
fn guard(a: &Parsed) -> ExitCode {
    if a.words[0] != "push" {
        eprintln!("orch: the only guard is `orch guard push`");
        return ExitCode::FAILURE;
    }
    let mut payload = String::new();
    if std::io::Read::read_to_string(&mut std::io::stdin(), &mut payload).is_err() {
        return ExitCode::SUCCESS;
    }
    let Ok(mut v) = serde_json::from_str::<Value>(&payload) else {
        return ExitCode::SUCCESS;
    };
    let agy = a.value("--agent") == Some("agy");
    if agy {
        let Some((_, body)) = orchd::agy::translate(&v) else {
            return ExitCode::SUCCESS;
        };
        v = body;
    }
    let tool_name = v.get("tool_name").and_then(Value::as_str).unwrap_or("");
    let command = v
        .get("tool_input")
        .and_then(|i| i.get("command"))
        .and_then(Value::as_str)
        .unwrap_or("");

    // The branch only matters for a bare `git push`, and it is read from the
    // payload's own cwd rather than this process's — a hook's working directory
    // is not promised to be the checkout the command runs in.
    //
    // **Behind `mentions_git` like the `rev-parse` below**, which is what that
    // claim already implied and the code did not: this ran a `symbolic-ref` on
    // every Bash call an agent makes, so an `ls` paid for a git subprocess inside
    // a hook Claude Code gives one second. `guard::check` reads it in one place —
    // the bare-`git push` rule — which cannot fire without a git command.
    let cwd = v.get("cwd").and_then(Value::as_str);
    let branch = cwd
        .filter(|_| mentions_git(command))
        .and_then(current_branch);

    /* Which bound this session gets, asked of git rather than derived from the
    path: one `rev-parse` answers the tree and its git dir, and that git dir is the
    exemption the rule cannot do without — a worktree's real one sits under the
    *main* checkout. Only when there is a git command to judge, so the ordinary
    Bash call pays nothing.

    **Main is bounded too now, and inwards.** It used to fall through here with
    nothing, on the reading that a session in main "is not isolated from anything".
    That is true of other checkouts and false of the trees *under* it: those are the
    daemon's, and a `git -C <tree> checkout` from main moves a branch under whoever
    is working in it. So a session in main is handed the worktrees dir as its fence
    and asked about the tree it aimed at, exactly as a worktree session is asked
    about another checkout. A session that is neither — an unreadable cwd, no
    `--main` — still gets nothing, which is this file's fail-open rule.

    A worktree session is fenced the same way, out of main and the other trees,
    and not out of everything but its own tree: a scratch repo in `/tmp` is none of
    the daemon's business. Without `--worktrees`, which is what an older daemon's
    settings file looks like, only main is fenced. */
    let trees = a.value("--worktrees").map(std::path::PathBuf::from);
    let (worktree, git_dir, worktrees_dir) =
        match (a.value("--main"), cwd.filter(|_| mentions_git(command))) {
            (Some(main), Some(cwd)) => match worktree_of(cwd) {
                Some((top, dir)) if top != std::path::Path::new(main) => {
                    (Some(top), Some(dir), trees)
                }
                Some(_) => (None, None, trees),
                None => (None, None, None),
            },
            _ => (None, None, None),
        };
    /* **The grants are handed to the rule rather than turning it off.** The daemon
    holds them per session (`api::allow_outside`), one folder per yes, and
    [`orchd::guard::isolation`] reads them exactly like the worktree — so the rule
    stays a pure function of the command and can still say no to the checkout you
    never approved. This used to drop the worktree from the `Call` on a blanket
    yes, which no list of folders can be expressed as.
    Only asked when there *is* a bound to be let out of — a worktree to leave, or
    main's fence to cross — so a session with neither pays nothing, and an empty
    answer leaves the rule on: a daemon that does not answer must not silently
    widen what an agent may reach. */
    let granted = if worktree.is_some() || worktrees_dir.is_some() {
        outside_grants()
    } else {
        Vec::new()
    };

    let call = orchd::guard::Call {
        tool_name,
        command,
        current_branch: branch.as_deref(),
        cwd: cwd.map(std::path::Path::new),
        worktree: worktree.as_deref(),
        git_dir: git_dir.as_deref(),
        main: a.value("--main").map(std::path::Path::new),
        worktrees_dir: worktrees_dir.as_deref(),
        granted: &granted,
    };
    match orchd::guard::verdict(&call, a.value("--base")) {
        /* **Claude Code's own permission prompt**, which a PreToolUse hook raises by
        answering `ask` on stdout and exiting 0. Only with `--ask-base`, which the
        daemon gives Claude Code's hook and not Codex's: an agent that ignored the
        answer would let the push through with nobody asked. */
        Some(orchd::guard::Verdict::Ask(reason)) if a.has("--ask-base") => {
            println!(
                "{}",
                serde_json::json!({ "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "ask",
                    "permissionDecisionReason": reason,
                }})
            );
            ExitCode::SUCCESS
        }
        Some(v) if agy => {
            println!("{}", orchd::agy::deny(Some(v.reason())));
            ExitCode::SUCCESS
        }
        Some(v) => {
            eprintln!("{}", v.reason());
            // Claude Code's "block and tell the model why" code.
            ExitCode::from(2)
        }
        None => ExitCode::SUCCESS,
    }
}

/// Which folders has the user let this session out to?
///
/// Empty on anything unreadable, which is the direction that keeps the guard
/// honest: the environment may be missing (this runs as Claude Code's child, not
/// the daemon's), the daemon may be gone, and neither is a reason to allow what it
/// would otherwise refuse. The agent's own `orch outside <path>` is what fills it,
/// one folder per answer.
fn outside_grants() -> Vec<std::path::PathBuf> {
    let Ok((base, me, token)) = session_env() else {
        return Vec::new();
    };
    let Ok(out) = http(
        "GET",
        &format!("{base}/api/session/{me}/outside"),
        &token,
        None,
    ) else {
        return Vec::new();
    };
    let Ok(v) = reply(&out) else {
        return Vec::new();
    };
    v.get("paths")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(std::path::PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Is there a `git` anywhere in this command? The cheap gate in front of the two
/// subprocesses the worktree rule needs, since most Bash calls are not git at all.
fn mentions_git(command: &str) -> bool {
    command
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| w == "git")
}

/// The worktree root and the real git dir of `cwd`, in one `rev-parse`.
///
/// `--absolute-git-dir` rather than `--git-dir`, which answers a bare `.git` from
/// inside the checkout and would then be resolved against the wrong directory.
fn worktree_of(cwd: &str) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let out = std::process::Command::new("git")
        .args([
            "-C",
            cwd,
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let top = lines.next()?.trim();
    let dir = lines.next()?.trim();
    (!top.is_empty() && !dir.is_empty())
        .then(|| (std::path::PathBuf::from(top), std::path::PathBuf::from(dir)))
}

fn current_branch(cwd: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["-C", cwd, "symbolic-ref", "--short", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!name.is_empty()).then_some(name)
}

fn run(cmd: &str, a: &Parsed) -> Result<String, Failure> {
    let (base, me, token) = session_env()?;

    match cmd {
        "new" => {
            // Refused here as well as by the daemon, because this is where the words
            // are: two names for one place is a request nobody can honour.
            if a.has("--workspace") && a.has("--worktree") {
                return Err(
                    "--workspace names an existing checkout and --worktree cuts a \
                            new one; pick one"
                        .into(),
                );
            }
            let mut body = json!({ "prompt": a.value("--prompt").unwrap_or("") });
            if let Some(w) = a.value("--workspace") {
                body["workspace"] = json!(w);
            }
            for flag in ["--project", "--model", "--effort"] {
                if let Some(v) = a.value(flag) {
                    body[flag.trim_start_matches('-')] = json!(v);
                }
            }
            if a.has("--worktree") {
                body["worktree"] = json!(true);
                match a.value("--worktree").unwrap_or("") {
                    "" => {}
                    name => body["name"] = json!(name),
                }
            }
            // Through `approved_post`, because another project asks the user first.
            let Some(v) = approved_post(
                &base,
                &me,
                &token,
                &format!("{base}/api/session/{me}/spawn"),
                Some(&body.to_string()),
            )?
            else {
                return Ok("not started — the user said no".into());
            };
            // Where as well as what: a bare uuid left the caller with no way to
            // confirm the spawn landed where it was aimed.
            Ok(format!(
                "{}  {}  {}",
                str_at(&v, "session"),
                str_at(&v, "workspace"),
                str_at(&v, "path")
            ))
        }
        "tell" => {
            let Some(text) = a.value("--text") else {
                return Err("tell needs --text".into());
            };
            let out = http(
                "POST",
                &format!("{base}/api/session/{me}/message"),
                &token,
                Some(&json!({ "to": a.words[0], "text": text }).to_string()),
            )?;
            let v = reply(&out)?;
            Ok(
                if v.get("delivered").and_then(Value::as_bool) == Some(true) {
                    "delivered".into()
                } else {
                    "queued: it is busy or waiting on a prompt, and reads it when its turn \
                 ends. The user can also send it from the overlap card."
                        .into()
                },
            )
        }
        "pr" => {
            let add = a
                .every("--add")
                .into_iter()
                .map(pr_number)
                .collect::<Result<Vec<_>, _>>()?;
            let remove = a
                .every("--remove")
                .into_iter()
                .map(pr_number)
                .collect::<Result<Vec<_>, _>>()?;
            let out = http(
                "POST",
                &format!("{base}/api/session/{me}/link-prs"),
                &token,
                Some(
                    &json!({
                        "add": add,
                        "remove": remove,
                        "clear": a.has("--clear"),
                        "session": a.words.first(),
                    })
                    .to_string(),
                ),
            )?;
            let v = reply(&out)?;
            let prs = v
                .get("prs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if prs.is_empty() {
                return Ok("no pull requests linked".into());
            }
            Ok(prs
                .iter()
                .map(|p| {
                    let state = p.get("outcome").and_then(Value::as_str).unwrap_or("open");
                    let n = p.get("number").and_then(Value::as_u64).unwrap_or(0);
                    format!("#{n}  {state}  {}", str_at(p, "title"))
                        .trim_end()
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "done" => {
            let out = http(
                "POST",
                &format!("{base}/api/session/{me}/pass-done"),
                &token,
                None,
            )?;
            let v = reply(&out)?;
            Ok(match v.get("ended").and_then(Value::as_str) {
                Some(pass) => format!("{pass} done"),
                None => "no pass to end".into(),
            })
        }
        "kill" => {
            let child = &a.words[0];
            let Some(v) = approved_post(
                &base,
                &me,
                &token,
                &format!("{base}/api/session/{me}/spawned/{child}/discard"),
                None,
            )?
            else {
                return Ok(format!("left running — the user said no to ending {child}"));
            };
            let mut said = format!("killed {}", str_at(&v, "killed"));
            // The worktree is a separate outcome from the session, and a tree that
            // was kept has to say why — the session is gone regardless, so silence
            // here would read as "removed".
            if let Some(ws) = v.get("removed").and_then(Value::as_str) {
                said.push_str(&format!("  (worktree {ws} removed)"));
            } else if let Some(why) = v.get("kept").and_then(Value::as_str) {
                said.push_str(&format!(
                    "  (worktree {} kept: {why})",
                    str_at(&v, "workspace")
                ));
            }
            Ok(said)
        }
        "rename" => {
            let child = &a.words[0];
            let Some(v) = approved_post(
                &base,
                &me,
                &token,
                &format!("{base}/api/session/{me}/spawned/{child}/name"),
                Some(&json!({ "name": a.words[1] }).to_string()),
            )?
            else {
                return Ok(format!(
                    "not renamed — the user said no to renaming {child}"
                ));
            };
            Ok(match v.get("name").and_then(Value::as_str) {
                Some(name) => format!("renamed {child} to {name}"),
                None => format!("cleared the name of {child}"),
            })
        }
        "teardown" => {
            let workspace = &a.words[0];
            // A refusal comes back as the error, with the failed checks in its
            // text; success is the preflight that passed, which needs no reading.
            let Some(v) = approved_post(
                &base,
                &me,
                &token,
                &format!("{base}/api/session/{me}/teardown"),
                Some(&json!({ "workspace": workspace }).to_string()),
            )?
            else {
                return Ok(format!("kept worktree {workspace} — the user said no"));
            };
            Ok(format!("removed worktree {}", str_at(&v, "workspace")))
        }
        "ls" => {
            if let Some(want) = a.value("--state") {
                if !STATES.contains(&want) {
                    return Err(Failure::of(format!(
                        "unknown state {want} — one of: {}",
                        STATES.join(", ")
                    )));
                }
            }
            let out = http("GET", &format!("{base}/api/state"), &token, None)?;
            let snap = reply(&out)?;
            let sessions = snap
                .get("sessions")
                .and_then(Value::as_array)
                .ok_or("the daemon's state has no sessions")?;

            let mut rows: Vec<[String; 6]> = Vec::new();
            for s in sessions {
                let st = s
                    .get("state")
                    .and_then(|v| v.get("state"))
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                match a.value("--state") {
                    Some(want) if st != want => continue,
                    // The archive is a long tail and it buried every live row, so it
                    // is opt-in. `--state archived` asks for it too.
                    None if st == "archived" && !a.has("--all") => continue,
                    _ => {}
                }
                rows.push([
                    str_at(s, "id"),
                    str_at(s, "workspace"),
                    st.to_string(),
                    str_at(s, "branch"),
                    str_at(s, "cwd"),
                    // The name you gave it, else the agent's title — the label the
                    // rail shows. Last, because it holds spaces: every column
                    // before it still splits on whitespace.
                    str_at(s, "title"),
                ]);
            }
            // Padded rather than tab-separated: the columns stay splittable on
            // whitespace for a shell loop, and readable when a human runs it.
            let width = |col: usize| rows.iter().map(|r| r[col].len()).max().unwrap_or(0);
            let (w1, w2, w3, w4) = (width(1), width(2), width(3), width(4));
            Ok(rows
                .iter()
                .map(|r| {
                    format!(
                        "{}  {:w1$}  {:w2$}  {:w3$}  {:w4$}  {}",
                        r[0], r[1], r[2], r[3], r[4], r[5]
                    )
                    .trim_end()
                    .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "run" => {
            let body = json!({ "name": a.words[0] });
            let out = http(
                "POST",
                &format!("{base}/api/session/{me}/process"),
                &token,
                Some(&body.to_string()),
            )?;
            Ok(str_at(&reply(&out)?, "process"))
        }
        "outside" => {
            let path = &a.words[0];
            let out = http(
                "POST",
                &format!("{base}/api/session/{me}/outside"),
                &token,
                Some(&json!({ "path": path }).to_string()),
            )?;
            let v = reply(&out)?;
            // Answered once already, and still in force: no second question.
            if v.get("allowed").and_then(Value::as_bool) == Some(true) {
                return Ok("allowed".into());
            }
            let ask = v
                .get("ask")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("the daemon did not take the question: {}", out.trim()))?
                .to_string();
            let (answer, _) = await_answer(&base, &me, &token, &ask)?;
            Ok(if answer == orchd::api::OUTSIDE_ALLOW {
                "allowed".into()
            } else {
                "refused — keep git inside this worktree".into()
            })
        }
        "refine" if a.words[0] == "capture" => refine_capture(a, &base, &token),
        "automations" => automations(a, &base, &me, &token),
        "refine" => {
            let (route, body) = match a.words[0].as_str() {
                "new" => {
                    let title = a.value("--title").ok_or("refine new needs --title")?;
                    let questions = match json_file(a)? {
                        Value::Array(q) => Value::Array(q),
                        mut v => v
                            .get_mut("questions")
                            .map(Value::take)
                            .unwrap_or(Value::Null),
                    };
                    (
                        "refine-new",
                        json!({ "title": title, "questions": questions, "replace": a.has("--replace") }),
                    )
                }
                "patch" => ("refine-patch", json_file(a)?),
                "finish" => ("refine-finish", json!({ "plan": a.value("--plan") })),
                other => {
                    return Err(format!("refine {other}: use new, patch, finish or capture").into());
                }
            };
            let out = http(
                "POST",
                &format!("{base}/api/session/{me}/{route}"),
                &token,
                Some(&body.to_string()),
            )?;
            let g = reply(&out)?;
            let g = g.get("refine").cloned().unwrap_or(Value::Null);
            Ok(format!(
                "refine {:?}: round {}, {} open{}",
                g.get("title").and_then(Value::as_str).unwrap_or(""),
                g.get("round").and_then(Value::as_u64).unwrap_or(0),
                g.get("open").and_then(Value::as_u64).unwrap_or(0),
                if g.get("finished").and_then(Value::as_bool) == Some(true) {
                    ", finished"
                } else {
                    ". Now run `orch wait`."
                }
            ))
        }
        "review" => {
            let words = |flag: &str| a.value(flag).unwrap_or_default().to_string();
            let body = match a.words[0].as_str() {
                "chapters" => {
                    let mut v = json_file(a)?;
                    if !v.is_object() {
                        return Err("chapters takes an object with \"chapters\" in it".into());
                    }
                    v["do"] = json!("chapters");
                    v
                }
                "ask" => json!({ "do": "ask", "question": json_file(a)? }),
                "findings" => {
                    let mut v = json_file(a)?;
                    let list = match v.get_mut("findings") {
                        Some(list) => list.take(),
                        None => v,
                    };
                    json!({ "do": "findings", "findings": list })
                }
                "say" if a.value("--file").is_some() => {
                    let mut v = json_file(a)?;
                    if !v.is_object() {
                        return Err("say takes an object with \"text\" in it".into());
                    }
                    v["do"] = json!("say");
                    v
                }
                "say" => json!({ "do": "say", "text": words("--text") }),
                "draft" => json!({ "do": "draft", "draft": json_file(a)? }),
                "posted" => json!({ "do": "posted", "url": words("--url") }),
                "payload" => {
                    let url = format!("{base}/api/session/{me}/review-payload");
                    let out = reply(&http("GET", &url, &token, None)?)?;
                    return Ok(out.to_string());
                }
                other => {
                    let (_, verbs) = words_wanted("review");
                    return Err(format!("review {other}: {verbs}").into());
                }
            };
            let out = http(
                "POST",
                &format!("{base}/api/session/{me}/review-write"),
                &token,
                Some(&body.to_string()),
            )?;
            let out = reply(&out)?;
            let note = out.get("note").and_then(Value::as_str).unwrap_or("");
            Ok(match a.words[0].as_str() {
                "ask" => "asked. Now run `orch wait`.".into(),
                "draft" => "shown. Now run `orch wait`; post nothing before it says so.".into(),
                _ if note.is_empty() => "shown on the Review tab".into(),
                _ => note.to_string(),
            })
        }
        "wait-for" => loop {
            let child = &a.words[0];
            let v = reply(&http(
                "GET",
                &format!("{base}/api/session/{me}/spawned/{child}/at-rest"),
                &token,
                None,
            )?)?;
            if v.get("at_rest").and_then(Value::as_bool) == Some(true) {
                let word = |at: &str| v.pointer(at).and_then(Value::as_str);
                let mut said = format!("{child}  {}", word("/state/state").unwrap_or("?"));
                let why = ["/state/reason", "/state/message", "/state/summary"];
                if let Some(why) = why.into_iter().find_map(word) {
                    said.push_str(&format!("  {why}"));
                }
                return Ok(said);
            }
            if v.get("hand_back").and_then(Value::as_bool) == Some(true) {
                return Ok(format!(
                    "not yet: {child} is still busy. Run `orch wait-for` again."
                ));
            }
        },
        "stop" => {
            let v = reply(&http(
                "POST",
                &format!("{base}/api/session/{me}/process-stop"),
                &token,
                Some(&json!({ "name": a.words[0] }).to_string()),
            )?)?;
            Ok(format!("stopped {}", str_at(&v, "stopped")))
        }
        "wait" => loop {
            // Polls, each held by the daemon until something is sent or its own
            // deadline. Whether to poll again inside this call or hand it back is
            // the daemon's answer, because the daemon knows which agent this is.
            let r = http(
                "GET",
                &format!("{base}/api/session/{me}/inbox"),
                &token,
                None,
            )?;
            let v = reply(&r)?;
            if v.get("released").and_then(Value::as_bool) == Some(true) {
                return Ok(released_items(&v));
            }
            if v.get("hand_back").and_then(Value::as_bool) == Some(true) {
                return Ok(NOT_YET.into());
            }
        },
        "ask" => {
            let question = a.value("--question").ok_or("ask needs --question")?;
            let mut opts: Vec<Value> = Vec::new();
            for o in a.every("--option") {
                let mut parts = o.splitn(3, ':');
                let value = parts.next().unwrap_or_default();
                let label = parts.next().unwrap_or(value);
                let sub = parts.next().unwrap_or("");
                opts.push(json!({ "value": value, "label": label, "sub": sub }));
            }
            // The way out when none of the offered answers fit: the overlay opens
            // a box instead of answering, and what they type comes back too.
            if let Some(f) = a.value("--free") {
                let mut parts = f.splitn(2, ':');
                let value = parts.next().filter(|v| !v.is_empty()).unwrap_or("mine");
                let label = parts.next().unwrap_or("Let me write it…");
                opts.push(json!({ "value": value, "label": label, "free": true }));
            }
            if opts.is_empty() {
                return Err("ask needs at least one --option".into());
            }
            let mut body = json!({ "question": question, "options": opts });
            if let Some(d) = a.value("--detail") {
                body["detail"] = json!(d);
            }
            if let Some(t) = a.value("--thread") {
                body["thread_id"] = json!(t);
            }

            let out = http(
                "POST",
                &format!("{base}/api/session/{me}/ask"),
                &token,
                Some(&body.to_string()),
            )?;
            let ask = reply(&out)?
                .get("ask")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("the daemon did not take the question: {}", out.trim()))?
                .to_string();

            let (answer, text) = await_answer(&base, &me, &token, &ask)?;
            Ok(if text.is_empty() {
                answer
            } else {
                format!("{answer}\n{text}")
            })
        }
        other => Err(Failure::of(format!("unknown command `{other}`\n\n{USAGE}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example in `orch automations --help` is what an agent copies, so it must
    /// be a rule the daemon takes.
    #[test]
    fn the_rule_in_the_automations_help_is_one_the_daemon_takes() {
        let at = HELP_AUTOMATIONS
            .find("\n  {\n")
            .expect("the help shows a rule");
        let end = HELP_AUTOMATIONS[at..]
            .find("\n  }\n")
            .expect("the rule ends")
            + at
            + 4;
        let mut rule: Value = serde_json::from_str(&HELP_AUTOMATIONS[at..end]).unwrap();
        rule["id"] = json!(uuid::Uuid::new_v4());
        let rules = orchd::trigger::Rules {
            revision: 0,
            rules: vec![serde_json::from_value(rule).unwrap()],
        };
        rules.check().unwrap();
    }

    #[test]
    fn a_run_is_one_line_whatever_its_text_holds() {
        let r = json!({
            "at_ms": 1_000, "state": "skipped", "number": 7, "about": null,
            "text": "The usage of Claude\n is 90%", "session": null,
        });
        let line = run_line(&r, 1_000 + 3 * 3_600_000);
        assert_eq!(line, "3h  skipped  #7  The usage of Claude is 90%  -");
    }

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    /// The fault this whole guard exists for. `orch new --help` spawned a session
    /// with an empty prompt, because an unrecognised argument was ignored and the
    /// command went ahead on an argv it had only partly understood.
    #[test]
    fn an_unknown_flag_is_refused_rather_than_ignored() {
        let e = parse("new", &argv(&["--nonsense"])).expect_err("must not be tolerated");
        assert!(e.contains("unknown flag --nonsense"), "{e}");
        // And on every command, not just the one that bit: a tolerated flag on
        // `ask` sends a question nobody meant to ask.
        for cmd in [
            "ask", "ls", "run", "kill", "rename", "teardown", "outside", "guard", "wait", "refine",
            "review", "wait-for", "stop",
        ] {
            assert!(
                parse(cmd, &argv(&["--nonsense"])).is_err(),
                "{cmd} tolerated it"
            );
        }
    }

    /// A flag whose value was left out must not swallow the next flag as its value.
    #[test]
    fn a_flag_missing_its_value_is_refused() {
        let e = parse("new", &argv(&["--prompt"])).expect_err("nothing follows it");
        assert!(e.contains("--prompt needs a value"), "{e}");
        let e = parse("new", &argv(&["--prompt", "--workspace", "main"]))
            .expect_err("a flag is not a value");
        assert!(e.contains("--prompt needs a value"), "{e}");
        // But a value that merely looks flag-ish is still a value: a prompt is
        // prose, and refusing one for its first character would be its own bug.
        let p = parse("new", &argv(&["--prompt", "--rebase first"])).expect("prose is a value");
        assert_eq!(p.value("--prompt"), Some("--rebase first"));
    }

    /// `--worktree` is the one optional-value flag, and the two spellings mean
    /// different things from each other.
    #[test]
    fn worktree_takes_a_name_or_no_name() {
        let named = parse("new", &argv(&["--worktree", "fixer-a"])).unwrap();
        assert!(named.has("--worktree"));
        assert_eq!(named.value("--worktree"), Some("fixer-a"));

        let unnamed = parse("new", &argv(&["--worktree", "--prompt", "go"])).unwrap();
        assert!(unnamed.has("--worktree"), "asked for one");
        assert_eq!(unnamed.value("--worktree"), Some(""), "did not name it");
        assert_eq!(unnamed.value("--prompt"), Some("go"));
    }

    /// A stray word is a misunderstanding, not a thing to drop. `orch run` used to
    /// scan for the first non-`--` argument and find the word `run` itself.
    #[test]
    fn bare_words_are_counted() {
        let e = parse("new", &argv(&["main"])).expect_err("new takes no words");
        assert!(e.contains("does not take `main`"), "{e}");
        let e = parse("run", &argv(&[])).expect_err("run needs a name");
        assert!(e.contains("needs the name of a process"), "{e}");
        let e = parse("kill", &argv(&[])).expect_err("kill needs an id");
        assert!(e.contains("needs the id"), "{e}");
        // A name left unquoted arrives as several words, and must not be cut
        // to the first one.
        let e = parse("rename", &argv(&["abc", "story", "42"])).expect_err("unquoted");
        assert!(e.contains("does not take `42`"), "{e}");
        let e = parse("rename", &argv(&["abc"])).expect_err("no name");
        assert!(e.contains("quoted"), "{e}");
        assert_eq!(
            parse("rename", &argv(&["abc", "story 42"])).unwrap().words,
            vec!["abc", "story 42"]
        );
        assert_eq!(
            parse("run", &argv(&["docker"])).unwrap().words,
            vec!["docker"]
        );
    }

    /// Every command in the usage has help of its own, and that help names every
    /// flag it takes — otherwise a flag stays undocumented, which is how "the
    /// workspace must already exist" came to be learnable only by triggering it.
    /// A PR number in each way a person writes one, and the flags repeat.
    #[test]
    fn a_pr_number_is_read_the_ways_people_write_it() {
        assert_eq!(pr_number("123").unwrap(), 123);
        assert_eq!(pr_number("#123").unwrap(), 123);
        assert_eq!(pr_number("https://github.com/o/r/pull/123").unwrap(), 123);
        assert_eq!(
            pr_number("https://github.com/o/r/pull/123/files?x=1").unwrap(),
            123
        );
        for bad in ["", "0", "abc", "https://github.com/o/r/issues/5"] {
            assert!(pr_number(bad).is_err(), "{bad} was taken");
        }
        let a = parse("pr", &argv(&["--add", "5", "--add", "#6", "--clear"])).unwrap();
        assert_eq!(a.every("--add"), ["5", "#6"]);
        assert!(a.has("--clear"));
        // One optional word, the spawned session's id.
        assert_eq!(
            parse("pr", &argv(&["abc", "--clear"])).unwrap().words,
            ["abc"]
        );
        assert!(
            parse("pr", &argv(&["abc", "def"])).is_err(),
            "one session at a time"
        );
    }

    /// `refine capture` is a verb and one more word, which no other command shape had.
    #[test]
    fn refine_capture_takes_one_word_more_and_its_other_verbs_none() {
        assert!(parse("refine", &argv(&[])).is_err(), "no verb");
        assert_eq!(
            parse("refine", &argv(&["capture"])).unwrap().words,
            ["capture"]
        );
        let p = parse(
            "refine",
            &argv(&["capture", "http://x:1/a", "--width", "800"]),
        )
        .unwrap();
        assert_eq!(p.words, ["capture", "http://x:1/a"]);
        assert_eq!(p.value("--width"), Some("800"));
        assert!(
            parse("refine", &argv(&["new", "a.json"])).is_err(),
            "a file goes in --file"
        );
    }

    #[test]
    fn every_command_documents_its_own_flags() {
        for cmd in [
            "new", "kill", "rename", "teardown", "done", "ls", "ask", "run", "outside", "guard",
            "wait", "refine", "review",
        ] {
            let h = help_for(cmd).unwrap_or_else(|| panic!("{cmd} has no help"));
            let flags = spec(cmd).unwrap_or_else(|| panic!("{cmd} has no flag spec"));
            for (flag, _) in flags {
                assert!(
                    h.contains(flag),
                    "`orch {cmd} --help` does not mention {flag}"
                );
            }
            assert!(
                USAGE.contains(&format!("orch {cmd}")),
                "{cmd} is not in the usage"
            );
        }
    }

    /// The half-populated case names the variables. The old message said "only runs
    /// inside a session the daemon started" for every subset, which sent the reader
    /// looking at where they were instead of at what was absent.
    #[test]
    fn a_half_populated_environment_names_the_variable() {
        // Serial and restored, because these are process-wide.
        let keys = ["ORCH_URL", "ORCH_SESSION_ID", "ORCH_ASK_TOKEN"];
        let before: Vec<Option<String>> = keys.iter().map(|k| std::env::var(k).ok()).collect();
        for k in keys {
            std::env::remove_var(k);
        }

        let e = session_env().expect_err("nothing is set");
        assert!(e.contains("only runs inside a session"), "{e}");

        std::env::set_var("ORCH_SESSION_ID", "abc");
        let e = session_env().expect_err("two are missing");
        assert!(e.contains("ORCH_URL and ORCH_ASK_TOKEN"), "{e}");
        assert!(
            !e.contains("only runs inside a session"),
            "wrong diagnosis: {e}"
        );

        std::env::set_var("ORCH_URL", "http://127.0.0.1:7777");
        std::env::set_var("ORCH_ASK_TOKEN", "tok");
        let (url, me, token) = session_env().expect("all three");
        assert_eq!(
            (url.as_str(), me.as_str(), token.as_str()),
            ("http://127.0.0.1:7777", "abc", "tok")
        );

        for (k, v) in keys.iter().zip(before) {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }

    /// `--state` is checked against the states that exist. A typo used to filter
    /// everything out, and an empty list reads as "no sessions".
    #[test]
    fn the_state_filter_is_checked_against_the_wire_spellings() {
        let a = parse("ls", &argv(&["--state", "workingg"])).unwrap();
        assert_eq!(a.value("--state"), Some("workingg"));
        assert!(!STATES.contains(&"workingg"), "run() refuses this");
        assert!(
            STATES.contains(&"your_turn"),
            "snake_case is what the snapshot sends"
        );
        assert!(HELP_LS.contains("your_turn"), "and what --help offers");
    }

    /// What the agent reads: every item, oldest first, with its source and ref, and
    /// a text of several lines kept as several lines.
    #[test]
    fn a_released_batch_prints_every_item_in_order() {
        let v: Value = serde_json::from_str(
            r##"{"released":true,"items":[
                {"source":"refine","ref":"q1","text":"In the daemon"},
                {"source":"refine-note","ref":"q2","text":"say what\nit saves"},
                {"source":"start","ref":"","text":"/orchd:refine the settings page"}]}"##,
        )
        .unwrap();
        assert_eq!(
            released_items(&v),
            "sent: 3\n\nrefine · q1\n  In the daemon\n\nrefine-note · q2\n  say what\n  it saves\n\n\
             start\n  /orchd:refine the settings page"
        );
    }

    /// The daemon's refusals are the error, not `curl`'s exit code.
    #[test]
    fn an_error_body_becomes_an_error() {
        let e = reply(r#"{"error":"unknown workspace foo — known: main"}"#).expect_err("refusal");
        assert!(e.to_string().contains("known: main"), "{e}");
        let v = reply(r#"{"session":"abc","workspace":"main","path":"/tmp/x"}"#).unwrap();
        assert_eq!(str_at(&v, "path"), "/tmp/x");
        // An unknown route answers `{}`, which must not read as a successful spawn.
        assert_eq!(str_at(&reply("{}").unwrap(), "session"), "-");
    }

    /// The exit code is the *kind* of refusal, so a script does not read English.
    ///
    /// `http` puts the status on the first line, which is the half the body cannot
    /// carry: a session that is gone and an agent that is mid-turn are the same
    /// sentence shape and want opposite answers from a caller — one is final, the
    /// other means "later".
    #[test]
    fn a_refusals_kind_reaches_the_exit_code() {
        let gone = reply("404\n{\"error\":\"no such session abc\"}").expect_err("refusal");
        assert_eq!(gone.code, 4, "a missing thing is not a retry");
        assert_eq!(
            gone.to_string(),
            "no such session abc",
            "the sentence is unchanged"
        );

        let held = reply("409\n{\"error\":\"abc is working here\"}").expect_err("refusal");
        assert_eq!(held.code, 9, "held is worth trying again");

        let other = reply("400\n{\"error\":\"no path given\"}").expect_err("refusal");
        assert_eq!(other.code, 1, "everything else is what it always was");

        // And a body with no status line at all — a test, or an older daemon —
        // still reads as an ordinary failure rather than as nothing.
        let bare = reply(r#"{"error":"whatever"}"#).expect_err("refusal");
        assert_eq!(bare.code, 1);
        // A success with a status line is still a success.
        assert_eq!(
            str_at(&reply("200\n{\"path\":\"/tmp/x\"}").unwrap(), "path"),
            "/tmp/x"
        );
    }
}

/// How the daemon starts an agent on macOS, so a permission prompt names the
/// agent and not the app (`orchd::spawn::agent_argv`).
///
/// **macOS asks on behalf of the "responsible process"**, the app at the top of
/// the tree, so every file `claude` reached for read "Orchestrator wants access".
/// Terminal, iTerm2 and VS Code have the same tree and answer it the same way:
/// the child is started with responsibility disclaimed, and becomes its own.
/// `responsibility_spawnattrs_setdisclaim` is not in a public header; it has been
/// in libSystem since 10.14 and those three depend on it.
///
/// **An exec, not a child.** `POSIX_SPAWN_SETEXEC` makes the spawn replace this
/// process, so the pty's child is still the agent under the same pid: its
/// signals, its exit code and the daemon's kill all land where they did.
/// `portable-pty` starts processes with fork and exec, which has no way to carry
/// the attribute, and that is why this step exists at all.
///
/// The workspace denies `unsafe_code`; this module opts out for the four libSystem
/// calls below and nothing else.
#[allow(unsafe_code)]
mod disclaim {
    use std::process::ExitCode;

    /// `orch exec-disclaimed -- <program> <args>…`: become the program, its own
    /// responsible process where the platform has the notion. A disclaim that
    /// fails still starts the agent, as a plain exec, rather than leaving a
    /// session that never starts.
    pub fn exec(rest: &[String]) -> ExitCode {
        let argv: Vec<&String> = match rest.first().map(String::as_str) {
            Some("--") => rest[1..].iter().collect(),
            _ => rest.iter().collect(),
        };
        let Some(program) = argv.first() else {
            eprintln!("orch: exec-disclaimed needs a program after --");
            return ExitCode::FAILURE;
        };
        #[cfg(target_os = "macos")]
        if let Err(e) = mac::spawn_exec(&argv) {
            eprintln!("orch: could not start {program} as its own process ({e}); starting it under the app");
        }
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(program).args(&argv[1..]).exec();
        eprintln!("orch: could not start {program}: {err}");
        ExitCode::from(127)
    }

    /// `orch responsible-pid <pid>`: which process macOS holds responsible for
    /// `pid`. For `tools/app-check.mjs`, which asserts a session is its own.
    pub fn responsible(rest: &[String]) -> ExitCode {
        let Some(pid) = rest.first().and_then(|p| p.parse::<i32>().ok()) else {
            eprintln!("orch: responsible-pid needs a pid");
            return ExitCode::FAILURE;
        };
        #[cfg(target_os = "macos")]
        {
            println!("{}", mac::responsible_for(pid));
            ExitCode::SUCCESS
        }
        #[cfg(not(target_os = "macos"))]
        {
            // No such notion elsewhere: every process answers for itself.
            println!("{pid}");
            ExitCode::SUCCESS
        }
    }

    #[cfg(target_os = "macos")]
    mod mac {
        use std::ffi::{c_char, c_int, CString};

        extern "C" {
            fn responsibility_spawnattrs_setdisclaim(
                attrs: *mut libc::posix_spawnattr_t,
                disclaim: c_int,
            ) -> c_int;
            fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
        }

        pub fn responsible_for(pid: i32) -> i32 {
            // SAFETY: a lookup by pid; an unknown pid answers -1.
            unsafe { responsibility_get_pid_responsible_for_pid(pid) }
        }

        fn cstr(s: &str) -> std::io::Result<CString> {
            CString::new(s).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
        }

        /// Only returns on failure: on success this process is the program.
        pub fn spawn_exec(argv: &[&String]) -> std::io::Result<()> {
            let args: Vec<CString> = argv.iter().map(|a| cstr(a)).collect::<Result<_, _>>()?;
            let env: Vec<CString> = std::env::vars_os()
                .filter_map(|(k, v)| {
                    let mut kv = k.into_encoded_bytes();
                    kv.push(b'=');
                    kv.extend(v.into_encoded_bytes());
                    CString::new(kv).ok()
                })
                .collect();
            let mut arg_ptrs: Vec<*mut c_char> =
                args.iter().map(|a| a.as_ptr().cast_mut()).collect();
            arg_ptrs.push(std::ptr::null_mut());
            let mut env_ptrs: Vec<*mut c_char> =
                env.iter().map(|e| e.as_ptr().cast_mut()).collect();
            env_ptrs.push(std::ptr::null_mut());
            let check = |r: c_int| {
                if r == 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::from_raw_os_error(r))
                }
            };
            // SAFETY: every pointer is into a vector that outlives the call, both
            // lists are null-terminated, and the attribute is initialised before
            // use and destroyed on the failure path (success never returns).
            unsafe {
                let mut attr: libc::posix_spawnattr_t = std::mem::zeroed();
                check(libc::posix_spawnattr_init(&mut attr))?;
                let set = check(libc::posix_spawnattr_setflags(
                    &mut attr,
                    libc::POSIX_SPAWN_SETEXEC as libc::c_short,
                ))
                .and_then(|()| check(responsibility_spawnattrs_setdisclaim(&mut attr, 1)));
                if let Err(e) = set {
                    libc::posix_spawnattr_destroy(&mut attr);
                    return Err(e);
                }
                let mut pid: libc::pid_t = 0;
                let r = libc::posix_spawnp(
                    &mut pid,
                    arg_ptrs[0],
                    std::ptr::null(),
                    &attr,
                    arg_ptrs.as_ptr(),
                    env_ptrs.as_ptr(),
                );
                libc::posix_spawnattr_destroy(&mut attr);
                check(r)
            }
        }
    }
}
