# Handover: automations

Written 2026-12-25. Remove this file, and the pointer in `CLAUDE.md` and `TODO.md`,
when the list under *Open* is empty.

## What it is

A page beside the gear with rules. A rule has triggers ("When", one is enough),
conditions ("And if", all must be true) and exactly one action ("Then do", a skill or
a prompt). Built: pull requests, reviews, the clock and stories.

- Approved proposal: https://claude.ai/artifact/MUTk2rARaZ3wNCnksPLUin
- Clickable mock-up: https://claude.ai/artifact/7fHbX6ec7YytEFsp9dPRZm
- Approved proposal for the clock: https://claude.ai/artifact/4UNeVXKKe6a5NeWQYF3Mg6
- Approved proposal for stories: https://claude.ai/artifact/Wmy4uM3ER6TiXkdvTGNByD

The links are private to the owner of the account.

## Where the code is

| Part | File |
| --- | --- |
| Rules, changes between polls, conditions, runs | `crates/orchd/src/trigger.rs` |
| The minute ticker | `start_clock` in `crates/orchd-serve/src/lib.rs` |
| The look at the tracker each minute | `start_tracker_poller` there, and `crates/orchd/src/trigger_look.rs` |
| The tracker seam, and Shortcut behind it | `crates/orchd-repo/src/tracker/` |
| Facts for the conditions, the start, and the turns of what waits | `crates/orchd/src/trigger_run.rs` |
| Routes | `crates/orchd/src/trigger_api.rs` |
| Claude and Codex usage | `crates/orchd-repo/src/usage.rs` |
| The status line that delivers the Claude usage | `orch status-line`, in `crates/orchd-serve/src/bin/orch.rs` |
| The page | `web/js/automations.js`, `#autopage` in `web/index.html`, "automations" in `web/app.css` |
| The flows | `tools/e2e/flows/61-automations.mjs`, `tools/e2e/flows/62-automation-sessions.mjs`, `tools/e2e/flows/63-automation-clock.mjs`, `tools/e2e/flows/64-automation-stories.mjs`, and a section in `tools/e2e/page.mjs` |

## Decided by the user

- A page of its own, a grouped table, an editor in the style of Home Assistant.
- No proposals, no shell commands, no sharing, no examples, no filters, no separate
  page for runs. The runs are in the rule's own right panel.
- A condition that is not true means that the rule does not start, always.
- A way back from the editor to the table, and from a run's session to its rule.

## Decided while building, confirmed by the user on 2026-12-26

- There is no config flag. The page is always there, and does nothing without a rule.
- A session that the rule started itself gets the next line at its prompt. From the
  moment you type in that session, it is yours and the rule leaves it alone.
- A rule never types into a session that you have open. The run is "skipped".
- Checks that go from red to green start the count of "Run at most" again.
- `fix-pr` and `handle-review` run only on your own open PR, in its own worktree.
- Your own skills run only on Claude.
- "Run now" ignores the conditions and asks which PR or review.
- "I am away" is measured from touches on the page.
- Claude Code gives its usage only to a status line, so every session here gets
  `orch status-line`. That command then runs the status line you configured yourself.

## The clock, approved by the user on 2026-12-26

- Two triggers: "At a time" and "Every few hours", each on chosen days. At least one hour
  between two starts.
- A rule listens to the clock or to pull requests, not to both. So `{pr}`, the skills that
  need a pull request, and the conditions about one are refused on the clock.
- A time that passed while the app was closed does not start later. The run is "skipped"
  and says the time.
- A new session each time, in a new worktree or in main. Never the last one again.
- It does not start while its last session works or waits on you. The run is "skipped".
- "Run at most" does not count here. A new or changed rule starts from now.

## Stories, approved by the user on 2026-12-26

- Four triggers: a story is added to an epic, is assigned to you, moves to a state, or an
  epic holds more than a number of open stories.
- The first three start one run for each story. A rule works on one at a time and the
  others wait for their turn, also through a restart.
- The epic trigger is the batch: one run, with `{epic}` and `{stories}`. It starts again
  only after the epic was at or under the number.
- What came while the app was closed does not start later. The run is "skipped" and has a
  "Run now". An added story is not reported: who wants that uses the epic trigger.
- A story gets a worktree with its own name, `sc-4312`, so the branch names it.
- The app knows only "a tracker". Shortcut is the one it can read now.
- It looks once a minute, asks each epic or state once for all rules together, and asks
  nothing without such a rule. It never writes to the tracker, and the title of a story
  never goes into a prompt.

## Running the gates on the development machine

- `app-check` starts the real `claude` when mise provides one, and then times out on
  "a conversation". Run it with an empty `HOME`, under `xvfb-run`.
- `hover-check` needs a WebKit that starts, which this machine did not have on
  2026-12-25. `paint-check` needs a running daemon (`--port`).

## Open

1. Proven with a real Claude session (2.1.355) on 2026-12-26: the start, the usage from
   the status line, a condition on it, the second attempt, and the wake for the third.
   Also the skill `orchd:review` on Claude and on Codex 0.166.0, and a prompt on Codex.
   In a repo the agent does not trust yet, the run stays on "Works on it" until you
   answer the agent's question in its session.
2. The page was driven in the real app window on Linux (WebKitGTK) on 2026-12-26: open,
   edit, save, and the picker. Not on macOS.
3. The clock was proven with a real Claude session (2.1.355) on 2026-12-26: the start at
   the minute, a new session the next time, the skip while the last one works, and a
   missed time. The same with a real Codex (0.166.0).
4. Stories were read from a real Shortcut on 2026-12-26, with a fake agent: the epics and
   states to choose from, the baseline of every state, one run for a new story, for one of
   yours and for an epic over its number. A list comes whole, also one of 615 stories, and
   that one is 1 MB for each look. The new story was one held back from the first look; none
   was made. A real Claude session (2.1.355) ran on stories from the stand-in: two new
   ones, one after the other, each in its own worktree and branch, and one for an epic.
   Not yet seen: a real story that moves to a state.
