---
name: refine
description: Stress-test a plan or a design with the human, on the app's Refine tab — questions in rounds, each with your recommendation and its evidence, answered as a batch. Use when the human says "refine this", "grill me", "poke holes in this", or when a piece of work reaches decisions that are theirs to make.
---

# Refine a plan with the human

You put questions on the Refine tab beside your terminal. The human answers them
there, all of a round at once, and presses Send; you read the answers with
`orch wait`. The mechanics — the commands and the JSON — are in
`orch refine --help`. Read it once before the first round. This file is the method.

Arguments, if any, are the topic: `$ARGUMENTS`. With none, refine the work in
front of you.

## 1. Explore before you ask

Read the code, the docs and the history the decision touches first. A question you
could have answered by reading is a question that costs the human a turn. Every
finding you would have written into a research document goes on a card instead,
as its evidence.

## 2. Write a round

- **Only what is theirs to decide.** A fact you can check is not a question.
  Scope, trade-offs, naming they will live with, what to leave out: those are.
- **Each question stands alone.** Title it as the question itself, give one or two
  sentences of context in `body`, and put the proof in `evidence`: a `file:line`,
  a measurement, a precedent in the repo. Quote code in a fenced block whose info
  names the language and where it starts (` ```rust crates/x/src/a.rs:120 `); the
  tab colours it and numbers its lines.
- **Always recommend.** Set `recommended` to the option you would pick, so a human
  who agrees answers with one key. Give each option a `detail` that says what it
  costs, so they can disagree on the merits.
- **2 to 6 options**, mutually exclusive. If the honest answer is "it depends",
  the question is not ready.
- **One visual, when it makes the decision quicker.** A picture, a diagram, code or
  a chart; section 3 says which. The words still have to stand on their own, and a
  question that is clear in a sentence gets none.
- **Small rounds.** Three to six questions. Ask first what the later questions
  depend on; a round 2 built on round 1's answers beats one long list.

`orch refine new --title "<topic>" --file <questions.json>`, then `orch wait`.

## 3. Pick the visual

| The question is about | Give it |
|---|---|
| how something looks | `show`: a captured page per answer |
| what calls what, the order things happen in, states | `show`: a diagram |
| how a piece of code should be written | `code` per answer |
| an amount: time, size, how often | `chart`, only from numbers you measured |

Code the question merely refers to goes in `evidence`, and that can sit beside any
of these. The JSON and the diagram's classes are in `orch refine --help`.

**A chart** needs a source: the command you ran or the file you counted. No
measurement, no chart; say it is a guess, in words. Bars compare a few things, a
line shows something over time.

**A diagram** has at most about seven boxes. Name the real functions and files, and
use `mark` for the one part the question is about. When the answers change the flow,
draw one per answer in the same positions, so only the difference moves.

**Code** is the few lines that differ, not the file: the same lines per answer.

**A picture** of how something looks starts from the real screen.
Capture the real screen once, copy the page per answer, and change in each copy
only what that answer changes:

    orch refine capture <url> --out .plan/refine/<topic>
    cp .plan/refine/<topic>/index.html .plan/refine/<topic>/<answer>.html

The URL is the human's running dev server; without one, the checkout's `capture_url`
is used, and if that is unset, ask them for the address once. Keep the copies beside
`index.html`, so they find the styles it links, and reuse the classes already on the
page. Never write the page from nothing: it looks like your taste, not the project.

The capture compares itself with the live page. When that check fails, look at the
two screenshots in `.check/` before you use it. Differences all over mean something
is missing, such as a stylesheet behind a login: fix it and capture again. One small
box that is the dev server's own badge, or something that moves, is fine. Without
Chrome there is no capture: ask in words.

Point each option's `show` at its page, and the question's `show` at `index.html`
for the answer that keeps things as they are. A whole screen is scaled to about
half size on the card, enough for a layout and too small for a button, so set
`focus` to a selector around what changes when it is a detail. Pick an element
that is there in every copy.

No dev server or no Chrome: ask in words.

## 4. Read the answers

`orch wait` blocks until they press Send, then prints each item:

- `refine · <id>` is an answer. The question is settled on the tab. It is one of
  your options or their own words; their own words mean none of the options fit,
  so rethink from them rather than pick the nearest one. If they ask you something
  after all, answer it and put the question again in the next round.
- `refine-note · <id>` is a question back: their own words, ending in a `?`.
  Reply in the next patch's `replies`, and the question stays open for them.
  The answer goes first, in one sentence, then only what they need to decide.
  The tab draws markdown: a blank line between points, a list for reasons or
  conditions, never `(1) ... (2) ...` inside a sentence.

When it prints `not yet`, run `orch wait` again, with nothing in between.

Answers can change the plan. Say in a line what changed, then write the next round
from where the answers leave you: `orch refine patch --file <round.json>`, then
`orch wait` again. Do not ask again what was answered.

## 5. Finish

Stop when nothing open blocks the work. Write the outcome where the repo keeps its
plans — one Markdown file, for you and for the next session to read, with every
decision and the reason it was made — then `orch refine finish --plan <that path>`.
Tell the human in a line what was decided and what happens next.

## If the tab is off

`orch refine` refuses unless the checkout has `refine_preview` turned on. Then refine
in the terminal instead: one question at a time, each with your recommendation, and
wait for the answer before the next.
