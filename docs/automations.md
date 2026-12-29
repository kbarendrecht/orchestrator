# Automations

A page beside the gear with rules. A rule has triggers ("When", one is enough),
conditions ("And if", all must be true) and exactly one action ("Then do", a skill or
a prompt). A rule listens to pull requests and reviews, to the clock, or to stories.

This file holds what was decided and what was proven. What is open is in
[TODO.md](../TODO.md).

## Where the code is

| Part | File |
| --- | --- |
| Rules, changes between polls, conditions, runs | `crates/orchd/src/trigger.rs`, and the days of the clock in `crates/orchd/src/trigger_date.rs` |
| The minute ticker | `start_clock` in `crates/orchd-serve/src/lib.rs` |
| The look at the tracker each minute | `start_tracker_poller` there, and `crates/orchd/src/trigger_look.rs` |
| The tracker seam, and Shortcut behind it | `crates/orchd-repo/src/tracker/` |
| Which review is next, and keeping a few open | `next_review` in `trigger.rs`, and `crates/orchd/src/trigger_reviews.rs` |
| Facts for the conditions, the start, and the turns of what waits | `crates/orchd/src/trigger_run.rs` |
| Routes | `crates/orchd/src/trigger_api.rs` |
| Claude and Codex usage | `crates/orchd-repo/src/usage.rs` |
| The status line that delivers the Claude usage | `orch status-line`, in `crates/orchd-serve/src/bin/orch.rs` |
| What an agent can do | `orch automations`, and `agent_save`, `agent_delete` and `agent_run` in `trigger_api.rs` |
| The page | `web/js/automations.js`, `#autopage` in `web/index.html`, "automations" in `web/app.css` |
| The flows | `tools/e2e/flows/61-automations.mjs`, `tools/e2e/flows/62-automation-sessions.mjs`, `tools/e2e/flows/63-automation-clock.mjs`, `tools/e2e/flows/64-automation-stories.mjs`, `tools/e2e/flows/65-orch-automations.mjs`, `tools/e2e/flows/66-automation-labels.mjs`, `tools/e2e/flows/67-keep-reviews-ready.mjs`, `tools/e2e/flows/70-reviews-from-a-command.mjs`, and a section in `tools/e2e/page.mjs` |

## Decided by the user

- A page of its own, a grouped table, an editor in the style of Home Assistant.
- No proposals, no shell commands, no sharing, no filters, no separate page for runs. The runs are in the rule's own right panel.
- A condition that is not true means that the rule does not start, always. For "Reviews
  wait on me" the review stays in the queue and is asked about again at the next look.
- A way back from the editor to the table, and from a run's session to its rule.

## Projects, approved by the user on 2026-12-28

- The page has every open project on it, each with its own rules and its own "New rule".
  With one project open there is no heading for it.
- A rule belongs to one project and is saved by that project's daemon. The project of the
  selected session does not matter to the page.

## Templates, decided by the user on 2026-12-29

- "New rule" offers whole rules to start from: fix my pull requests, prepare a
  walkthrough, and attack scan. A template fills the editor and nothing runs before you
  save it, so a project never has a rule nobody made.
- One that needs something is offered only where it is there: the walkthrough where it is
  on in Settings, and attack scan where the project or you have a skill `attack-scan`.
- A rule can start a walkthrough. It takes the language and the review from Settings, and
  while a review of that pull request is open the run is "skipped".
- The walkthrough template keeps two ready, always.

## Reviews that wait, decided by the user on 2026-12-29

- "Reviews wait on me" looks at the queue as it is, so it also starts for what was there
  before the rule. It has a number, 3 unless you choose another: it starts when more wait
  than that and goes on until none does. 0 is always. A time of day as a condition makes it
  a review hour.
- What counts follows the settings of the review pane, and there is nothing to set apart
  for the rule. With `reviews_source` on `custom` or `command`, every review in the pane
  counts, also one that nobody asked you for. With `default`, which is every open pull
  request, only one that asks for you or a team of yours counts.
- With `custom` and `command` a review that waits on its author counts too, so the number
  is the one in the pane. It does not start. When only such reviews are left, the rule
  waits for its number again.
- `walkthrough_count` reviews are open at once, 2 unless you choose another. Every open
  review that counts takes a place, also one you started yourself. When you finish one,
  the queue is read again and the next starts.
- One that is requested again goes first and does not wait for the number. Then come the
  ones that ask for you, and then the others.
- One you close without posting does not come back until it is requested again, and
  neither does one you reviewed, also when new commits put it back in the queue. They do
  not count as waiting. A command says that you reviewed one in `pr.reviews`.
- A condition about one review passes that one over, and it does not count as waiting.
- The runs have one line that says why the rule holds back, and no "skipped" for each look.
- It is the only way to work through the queue. The review pane has no button for it.

## Agents, decided by the user on 2026-12-28

- An agent lists the rules, and reads them and their runs, with `orch automations`, and adds, changes, runs or
  deletes one only after a yes in its ask box. The page itself asks nobody.
- The question shows the rule as JSON, and a change as a diff. A yes covers that rule
  exactly: the same id with another prompt is a new question.
- The daemon checks a rule before it asks, so a rule the page would refuse is never put
  to you.
- An agent reaches the rules of its own project only: the daemon it runs in.

## Decided while building, confirmed by the user on 2026-12-26

- There is no config flag. The page is always there, and does nothing without a rule.
- A session that the rule started itself gets the next line at its prompt. From the
  moment you type in that session, it is yours and the rule leaves it alone.
- A rule never types into a session that you have open. The run is "skipped".
- "Checks turn red" gives up after a number of failed tries in a row, 3 unless you choose
  another. Green checks start that count again.
- No other trigger has a limit to choose. Each starts again only after its problem was
  gone. 10 starts in a day for one pull request or story is the most, against a loop.
- "Has the label" can be asked of your own pull requests and of reviews.
- A review rule starts only for a review that asks for you or for a team of yours. A
  configured review command that does not say so gives every row it lists.
- `fix-pr` and `handle-review` run only on your own open PR, in its own worktree.
- Your own skills run only on Claude.
- An action can name a model and an effort, for the sessions the rule starts. A session
  that is already there keeps its own.
- "Run now" ignores the conditions and asks which PR or review.
- "I am away" is measured from touches on the page.
- Claude Code gives its usage only to a status line, so every session here gets
  `orch status-line`. That command then runs the status line you configured yourself.

## Stacks and labels, approved by the user on 2026-12-28

- "The pull request under it merges" is about yours, the one on top. It starts for every
  pull request above the one that merged, directly or further down.
- The app knows a stack from git and from the base branch. A stack whose pull requests
  all want to merge into the same branch is known only from the description, so the
  trigger can name the text that stands before the pull request there.
- What had merged before the app saw it open is not news. What merged while the app was
  closed is, if it was seen open before.
- "Change labels" starts no agent. It is the one thing the app itself writes to GitHub,
  through `gh` and so with your own login.
- With a label to remove and one to add, it does nothing without the first. A label the
  repo does not have is an error, because GitHub would make it.

## The clock, approved by the user on 2026-12-26

- Two triggers: "At a time" and "Every few hours", each on chosen days. At least one hour
  between two starts.
- Weekdays can be every 1 to 4 weeks, counted from the week of a date you choose. Once a
  month is on a day of the month, the last day when the month is shorter, or on the last
  day from Monday to Friday; holidays are not known. A date starts once.
- "The Claude limit starts again" follows what a session here last said. The session the
  rule starts begins the next limit, so it comes back every few hours.
- A rule listens to the clock or to pull requests, not to both. So `{pr}`, the skills that
  need a pull request, and the conditions about one are refused on the clock.
- A time that passed while the app was closed does not start later. The run is "skipped"
  and says the time.
- A new session each time, in a new worktree or in main. Never the last one again.
- It does not start while its last session works or waits on you. The run is "skipped".
- A new or changed rule starts from now.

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

## Proven, on 2026-12-26

- **With a real Claude (2.1.355) and a real Codex (0.166.0):** a prompt and the skill
  `orchd:review`, and the clock, with a missed time and a last session that still works.
- **With a real Claude:** the usage from the status line and a condition on it, the second
  try, the wake for the third, and stories: two new ones, one after the other, each in
  its own worktree and branch, and one run for an epic.
- **With a real Shortcut and a fake agent:** the epics and states to choose from, the
  baseline of every state, one run for a new story, for one of yours and for an epic over
  its number. A list comes whole, also one of 615 stories, and that one is 1 MB for each
  look. The new story was one held back from the first look; none was made.
- **In the real app window on Linux (WebKitGTK):** the picker, the editor, the native
  lists, a save, the queue, and "Run now" for a story.
- In a repo the agent does not trust yet, the run stays on "Works on it" until you answer
  the agent's question in its session.
