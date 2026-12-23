# Refine

A bundled skill and a tab. The agent puts questions on the Refine tab in rounds, each
with a recommendation and its evidence; you answer a round as a batch, one Send
delivers it, and the agent receives it from `orch wait`.

The protocol comes from [grill-with-ui](https://github.com/jasonku09/grill-with-ui).
orchd's own transport replaces its server.

## Decided

| Area | Decision |
|---|---|
| Layout | A tab in the context bar, dimmed until the skill runs. Until then it asks what to refine, and Start types `/orchd:refine <topic>` into the session. While the agent waits, the start goes through the queue instead, because `tell_session` refuses to type mid-turn. |
| Queue | One store per session (`queue.rs`), a file per session, written on every change. An item is `{source, ref, text}`. The snapshot carries counts, not items. |
| Wait | The agent calls `orch wait`. Nothing reaches the agent before Send. On Claude Code the call blocks until Send; on Codex it answers "not yet" within 25 seconds and the agent calls again. An agent that is not in it two seconds after a Send, for instance after a restart, is typed one line telling it to run `orch wait`; a busy one gets that line when it comes to rest. |
| Answers | One of the options, or your own words. Own words that end in a question mark are a question back (`refine-note`): the question stays open and the agent replies to it. |
| Checks | A patch is checked whole before the first write, as grill-with-ui's `validate` does (`refine.rs`). |
| Documents | Agent memory only: Markdown in the repo's plan directory, never opened for the user. Finish writes one plan. |
| Phases | orchd knows nothing of research, plan or implement. Those are a repo's own convention; a repo's planning commands may send their decision tables through `orch refine`. |

## What the wait costs, measured

Claude Code 2.1.318 and Codex 0.166.0, with a script standing in for `orch wait`.

- **Claude Code moves a long call to the background, it does not kill it.** At 120
  seconds the turn ends, and the agent is woken when the call finishes. So `orch wait`
  can block until Send, at one turn at 120 seconds and one at release.
- **A poll costs the whole context, read from the cache**: about 41k cached tokens and
  $0.006 on a small context, 89k and $0.011 on a larger one. A fixed-interval loop is
  the expensive shape, and Claude Code does not need one.
- **Codex hands a long call back to the model after about 30 seconds**, and whether it
  keeps polling is the model's choice. So `orch wait` answers within 25 seconds there.
- **Claude Code refuses a bare `sleep N`**, so the waiting is inside the binary.

## Visuals on a question

A question about how something looks shows it. Each option names a page (`show`), and
the card draws the page of the answer that is marked, in one spot, so a difference is
seen as a change rather than looked for across two small pictures
(`web/js/picture.js`). `focus` zooms in on one element, since a screen scaled to a
card is too small to judge a detail by.

The page is the agent's, so `preview.rs` serves it to a frame with
`sandbox="allow-scripts"` and no same-origin, and adds one script
(`web/frame/picture.js`) that answers where an element is over `postMessage`. The
file on disk stays as the agent wrote it. The app checks `event.source` against its
own frames.

A diagram is a page too, one whose body carries `data-orch-figure`: SVG the agent
draws, in the app's colours and at the card's width. `code` is a fenced block per
answer. A chart is numbers the app draws (`web/js/chart.js`), never a drawing,
because a bar placed by hand can be the wrong length and look right. No chart
library: a card holds a few bars or a line, and that is little code.

The daemon holds a question to one visual, whole on every answer, and a chart to a
named source.

## The capture

`orch refine capture` saves a real screen of the project: the DOM after its scripts
ran, with the stylesheets, fonts and images it links. Then it screenshots the live page
and the copy and compares them. By hand these are five fiddly steps, and an agent that
skips one gets a page that looks almost right.

It needs only Chrome, no Node and no MCP server, and it runs in `orch` rather than in
the daemon: a default may depend only on what the daemon already needs (CLAUDE.md, "One
repo is the test").

Measured on two stacks. The Vite + React template, `vite` and a production build:
0.13% and 0.04% of the pixels differ, all in the box of the spinning logo. A real
Next.js app: 1.00%, all in the dev server's error badge, which the capture is right to
leave out. A share of pixels cannot tell a badge from a lost stylesheet, so the check
also names the box the differences fall in, and the skill says how to read it.

## Later, each only with a reason

- The ask box as a refinement with one question. Decided as the direction; the merge
  waits until the duplicate code costs something.
- Notes on the diff as a second source for the queue.
