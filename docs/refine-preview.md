# Refine and Preview

Two bundled skills, Refine and Preview, share one queue of things you want to tell
the agent. You stage answers and comments on two tabs in the context bar, one Send
delivers them, and the agent receives them from `orch wait`. Nothing is built yet;
this is the design and the order to build it in.

The ideas come from two projects. [grill-with-ui](https://github.com/jasonku09/grill-with-ui)
gives the protocol: questions in rounds, each with a recommendation, answered as a
batch. [lavish-axi](https://github.com/kunchenguid/lavish-axi) gives the review of
a page: point at an element or select text, queue the comment, and see what the
next revision changed. orchd's own transport replaces their servers.

## Decided

| Area | Decision |
|---|---|
| Layout | Tabs in the context bar: Agent · Refine · Preview, drawn with the segmented control of Changes \| Files. |
| Start | Both are bundled skills. A tab is dimmed until its skill runs. Until then it asks what to start with, and Start types `/orchd:refine <topic>` into the session. While the agent waits, the start goes through the queue instead, because `tell_session` refuses to type mid-turn. |
| Queue | One store per session. An item is `{source, ref, text}`. Refine answers and preview comments are two sources, and one Send delivers everything that is staged. |
| Wait | The agent calls `orch wait`. Nothing reaches the agent before Send. On Claude Code the call blocks until Send; on Codex it answers "not yet" within 25 seconds and the agent calls again (phase 0). An agent that is not in it two seconds after a Send, for instance after a restart, is typed one line telling it to run `orch wait`; a busy one gets that line when it comes to rest. |
| Flag | One checkout config field, `refine_preview`, off by default and read from the config file only; the settings panel does not carry it. The work lands on `main` in small steps behind it rather than on a long branch. |
| Documents | Agent memory only: Markdown in the repo's plan directory, never opened for the user. Finish writes one plan. |
| Phases | orchd knows nothing of research, plan or implement. Those are a repo's own convention; a repo's planning commands may send their decision tables through `orch refine`. |
| Preview | Capture a real screen first, with a screenshot check. Fallback: a page that links the project's built CSS. Else no preview. The dev server's address is a per-repo setting with no default. |

## Two corrections found while planning

**The wait is mostly a solved problem.** `orch ask` already waits for 60 seconds
and lets the agent call again (`WAIT_SECS` in `crates/orchd/src/api.rs`), and its
comment records a session held for 150 seconds that resumed. `orch wait` copies
that pattern, so phase 0 measures only what the loop costs.

**The daemon cannot capture a page.** A capture needs a headless browser, and a
default may depend only on what the daemon already needs (CLAUDE.md, "One repo is
the test"). So the capture is a step of the preview skill, not an `orch` command.
Phase 0 found that it needs nothing but the system Chrome.

## Phases

### 0. Measure before building — done 2026-12-04

Measured with Claude Code 2.1.318 (Sonnet 5.5), Codex 0.166.0 and Chrome 157, in a
scratch directory. A shell script stood in for `orch wait`: it slept inside the
script, then printed "not yet" until its Nth call and "released" on that call.
Each agent ran headless (`claude -p … --output-format json`, `codex exec --json`)
with the inherited `CLAUDE*` variables removed, so the run was not a child session.

**A long call on Claude Code is moved to the background, not killed.** A 110-second
call returned normally. At 120 seconds the Bash tool moves the call to the
background, the turn ends, and the agent is woken when the call finishes; it then
reads the output. This held for 130 and for 300 seconds. So `orch wait` can block
until Send, and the waiting costs one turn at 120 seconds and one at release.

**A poll costs the whole context, read from the cache.** Three calls against eight
calls of the same loop: each extra call added about 41k cached input tokens and
$0.006 on a small context, and about 89k tokens and $0.011 on a context padded with
a 32k-word file. The cost grows with the context, so a fixed-interval loop is the
expensive shape. Claude Code does not need one.

**Codex returns a long call to the model after about 30 seconds.** Calls of 20
seconds in a loop of three worked. A 60-second call came back still running after
30 seconds and the model ended the turn; a 100-second call came back the same way,
but that model kept polling until it finished. Since the outcome is the model's
choice, `orch wait` on Codex answers within 25 seconds and the agent loops.

**The capture needs only Chrome.** `google-chrome --headless=new --dump-dom <url>`
returned a page after its script had rendered into it, and `--screenshot` produced
the image the check compares. No Node and no MCP server. Every Claude session on the
machine also has a Playwright MCP, configured at user level (orchd does not pass
`--strict-mcp-config`); Codex had none. So the skill uses Chrome and works for both.

**Claude Code refuses a bare `sleep N`.** It points to Monitor or to
`run_in_background` instead. `orch wait` must wait inside the binary, never as a
`sleep` in the command line.

A capture of a real project's screen was left to phase 3, and measured there on
two stacks.

### 1. The queue and `orch wait` — built 2026-12-04

The daemon holds staged items per session and releases them to a waiting agent. No UI.

- The `refine_preview` flag in the checkout config. Off, the snapshot says so, the
  skills are not written to the plugin dir, and the agent routes refuse with a
  sentence that names the flag.

- A new queue.rs in crates/orchd/src: the store, in the checkout's config dir.
  Every change writes the file itself, per the trap on mutating a durable store.
- An agent route ending in `/inbox` for `orch wait`, listed in `is_ask_route`.
  `/wait` is taken by the ask box.
- Routes for the page: read the queue, add an item, remove an item, send.
- The snapshot carries counts, not items. Then `mise run types`.
- `orch wait` in `crates/orchd-serve/src/bin/orch.rs`, with its help text. The help
  is the instruction the skills point to. It knows which agent runs it: on Claude
  Code it blocks until Send, on Codex it answers "not yet" within 25 seconds.

Tests: the store survives a restart; Send releases a waiter; a wait with nothing
staged answers "not yet" at its deadline; the agent route refuses the page's
origin and the page's routes refuse the ask token; a start queued while the agent
waits is released without Send.

### 2. Refine: the skill and the tab — built 2026-12-04

Two differences from the mock-up, both on purpose. The start box is on the tab
itself (`web/js/startbox.js`) rather than in a popover under it: the question is
the agent's first bubble, and the bar where you answer later takes the topic.
And the tabs are Agent and Refine until
phase 4 adds Preview. Not done yet: a real session through three rounds from a
phone, and `mise run paint-check`, which needs the running app.


- A new refinement.rs in crates/orchd/src: rounds, questions, options, the
  recommendation, evidence, source and answers. A patch is checked whole before
  the first write, as grill-with-ui's `validate` does.
- `orch refine new | patch | finish`. A staged answer is a queue item with source
  `refine`.
- A new skills/refine/SKILL.md: a short stub that points to `orch refine --help`, as
  Lavish does, plus one line in `skills::VENDORED`.
- The tabs in the context bar, and a new web/js/refine.js for the board and its
  keys. The module needs its line in `module()` in `host.rs` and a place in the
  dependency graph.
- The start box, and the rail's "refine · N open" in the colour that already means
  "needs you".

Tests: patch validation (an unknown question, a duplicate id, an answer for a
closed round); an e2e flow with the fake agent from start to finish; a page-check
that an unstarted tab is dimmed and the Send count matches what is staged. Done
when that flow passes and a real session completes three rounds from a phone.

### 3. Preview: the skill and the capture — built 2026-12-04

**The capture moved into `orch` after all, and the reason is the rule this repo
keeps.** Done by hand in the skill it is five fiddly steps — fetch every linked
file, rewrite their URLs, strip the scripts, screenshot twice, compare — and an
agent that skips one gets a page that looks almost right. `orch preview capture`
is those steps as a tool. It does not break the constraint above: that was about
the *daemon's* defaults, and `orch` runs in the agent's environment, where it finds
Chrome or says it cannot.

**Measured on two stacks.** The official Vite + React template, both `vite` (CSS
injected as `<style>`) and a production build (a hashed `<link>` with
`crossorigin`, `modulepreload` hints): 0.13% and 0.04% of the pixels differ, all in
the box of the spinning logo. A real Next.js app: 1.00%, all in the 167×73 box of
the dev server's error badge, which the capture is right to leave out. Two things
the measuring found and fixed: a `crossorigin` link opened from `file://` is a
refused CORS request, so the build's capture rendered unstyled at first (2.14% —
the check caught it), and a share of pixels cannot tell that case from the badge,
so the check reports the box the differences fall in and the skill says how to
read it. An Angular app was the plan's second stack; the one on hand was a library
with nothing to serve, so Next.js stood in.


- A new skills/preview/SKILL.md. Capture the screen with headless Chrome
  (`--dump-dom` for the DOM after scripts, `--screenshot` for the check), and fetch
  the stylesheets and fonts the DOM links as local files. Take a
  screenshot of the capture and of the live page, and stop if they differ. Then
  edit the capture, reusing the classes and components already on the page.
- The dev server's address as a repo setting, written the one way config fields
  are written. When it is unset, the skill asks once.
- `orch preview open <file>` sets the session's preview file, through an agent
  route listed in `is_ask_route`.

Done when an unchanged capture passes the screenshot check in a Vite app and in one
other stack, and a capture with a missing stylesheet fails it and names the file.

### 4. Preview: the tab with comments — built 2026-12-04

Built as below, with two additions the build found it needed. The shown page
carries an `opened` count, raised by every `orch preview open`: an agent edits its
page and opens the same path again, and without the count the snapshot would not
change and the tab would keep the old page. And the comment text the agent reads
starts with what it is about — `on button "Save changes"` — then the selected
words, then the comment, so `orch wait` needs no selector decoded.

Checked against deliberate breakage: with the `event.source` test removed, a
message posted from the app's own window opened a comment box. page-check asserts
that it does not. What no gate here covers is WebKitGTK and WKWebView: page-check
drives Chrome, so `mise run renderer-check` and a real machine come before a tag.


- `preview.rs` serves the session's preview file and, for this tab only, adds one
  script tag. The saved file stays unchanged; that is Lavish's rule.
- The frame keeps `sandbox="allow-scripts"` without same-origin, so the added
  script cannot call the API. It sends the target to the page with `postMessage`:
  a selector, a label and any quoted text. The page checks `event.source` against
  its own frame.
- A new web/js/annotate.js: Comment and Use modes, pins, the comment list, and queue
  items with source `preview`.
- The revision legend: the agent marks what it changed with a `data-orch-rev`
  attribute, and "Show" flashes those elements.

Tests: a message from any window other than the frame is ignored; an e2e flow with
a comment and an answer in one Send. `mise run renderer-check` before a tag,
because the frame and the selection run in WebKitGTK and WKWebView.

### 5. Visuals on a question

A question about how something looks shows it. Each option names a page (`show`),
made with `orch preview capture` and edited per answer, and the card draws the page
of the answer that is marked, in one spot, so a difference is seen as a change
rather than looked for across two small pictures (`web/js/picture.js`). `focus`
zooms in on one element, since a screen scaled to a card is too small to judge a
detail by. The pages are checked, served and sandboxed as the Preview tab's are.

A diagram is a page too, one whose body carries `data-orch-figure`: SVG the agent
draws, in the app's colours and at the card's width. `code` is a fenced block per
answer. A chart is numbers the app draws (`web/js/chart.js`), never a drawing,
because a bar placed by hand can be the wrong length and look right. No chart
library: a card holds a few bars or a line, and that is little code.

The daemon holds a question to one visual, whole on every answer, and a chart to a
named source.

## Later, each only with a reason

- The live dev server through `preview.rs`, so a comment lands on the running app.
  Hot reload and its websockets are the hard half.
- The ask box as a refinement with one question. Decided as the direction; the merge
  waits until the duplicate code costs something.
- Pointing at an element inside a card's picture. A note on the question says most
  of it, and the Preview tab has the pointing.
- Notes on the diff as a third source for the queue.

## Risks

| Risk | What happens | Answer |
|---|---|---|
| Wait cost | On Codex, a refinement that waits an hour is about 140 polls, each costing the whole context. | Measured in phase 0. Claude Code blocks instead and pays two turns; on Codex the cost stands, and the skill says so. |
| No Chrome | A machine without Chrome cannot capture. | The fallback page with the project's CSS, and the skill says why. |
| Skill reach | A session started before the skills existed lacks them until it resumes. | `orch refine --help` works in every session; the start box says when a resume is needed. |
| Selection in WebKit | Selecting text in a sandboxed frame can differ on WebKitGTK. | `mise run renderer-check`, and a real machine before the tag. |
| One repo as the test | The capture works where it was tried and nowhere else. | Phase 3 requires two stacks, and the address has no default. |
