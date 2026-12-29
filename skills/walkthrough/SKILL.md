---
name: walkthrough
description: Walk somebody through a pull request in chapters, core change first, then run the review this checkout uses and put each finding in its chapter. Use when somebody asks for a walkthrough of a PR, or when the orchestrator hands you one.
---

# Walk through a pull request

The arguments are the PR number, then `language=<language>,` when one is set, then the
line that starts this checkout's review: `$ARGUMENTS`. Without a number, use `$ORCH_PR`. Without a line, use `/orchd:review`
with the number.

You explain the change so a person can decide on it quickly: they have many to
read, and their attention goes to what only they can judge. **You do not judge it**: the
review named in the arguments has the rules, and this file adds none.

Everything you have for the person goes on the app's **Review tab**, which covers this
terminal: they do not see what you print here. `orch review --help` has the files each
command takes; write them under `$TMPDIR`.

**With a language set, everything on the tab is in that language**: chapters, questions
and their options, findings and your replies. Write it correctly and plainly, the way a
colleague would say it. Code, identifiers, paths and the technical words developers use
in English stay as they are. Only the comments of the draft are not for the tab: their
language is up to the review's own rules.

You are on a detached worktree at the PR's head. Never commit, push, reset it or
check out another ref, and never post anything yourself.

## 1. Check it is still open

`gh pr view <n> --json state,title,body,baseRefName,headRefOid,url`. Merged or closed:
say so with `orch review say`, run `orch done`, and stop. Remember `headRefOid`; the
walkthrough is about that commit.

**Then look whether the person reviewed this PR before**: a submitted review by
`gh api user --jq .login` among
`gh api repos/<owner>/<repo>/pulls/<n>/reviews --paginate`. There is one: this is a second
round, and they know the PR. Read as in [Read](#2-read), skip
[Write the chapters](#3-write-the-chapters) and do [A second round](#a-second-round)
instead.

## 2. Read

Read the PR body, the story it links when this repo has a way to read it, and
`gh pr diff <n>`. Read enough around each hunk to say what the change causes, not only
what it is.

## 3. Write the chapters

- **Chapter 0 is the intent**, one page that is read in half a minute. A reader who finds
  the approach wrong stops here, so it comes before any code. Its title is what the PR
  does, without "the intent". It has only:
  - `text`: two or three sentences, what was wrong or missing and what the PR changes.
    No headings, no lists. Say when the PR gives no reason.
  - `before` and `now`: the change shown, one or two short sentences each, about the same
    moment, such as what a user or a request gets. Leave both out when there was nothing
    before.
  - `choices`: at most three, the ones that shape the approach. The label is the choice,
    the detail its reason or what it costs in one sentence. A choice about one line
    belongs in its chapter.

  A second subject in the PR gets its own chapter, and half a sentence here. What is not
  done, not proven or asked by the author comes up in the chapter it is about.
- **Then only what somebody has to judge**, one thing per chapter, the riskiest first. A
  chapter is a decision, a rule or a behaviour that could be wrong, not a file and not a
  stop on a tour. Ask of each one: what goes wrong when nobody looks at this? Nothing
  means it is no chapter.
- **One to four chapters** after the intent, and six at most. A small PR gets one. What is
  mechanical, such as renames, moves, wiring, tests that follow the code and generated
  files, stays out and is folded on the last page.

A chapter has:

- `title`: what it does, as a sentence.
- `text`: one or two sentences, 280 characters at most: only what they need to answer the
  check. What the diagram or the code already shows, how it works inside and what the PR
  measured stay out; they can ask.
- `check`: the one question to judge here, which they answer with looks good or not good.
  Make it about this code and answerable from what is on screen: "Is an hour long enough
  before another run's folders are deleted?", never "Is this correct?". Do not answer it.
- `places`: only the lines the check is judged by, at most 90 and best under 30. New side,
  unless they were removed. The app shows the code itself, so do not quote it.

### Pick the visual

They see **one visual at a time**, and it has to help answer the check. Decide per chapter:

| The check is about | Give it |
|---|---|
| what calls what, the order things happen in, states, who waits for whom | `show`: a diagram |
| the same moment going differently, on chapter 0 | `before` and `now` |
| an amount: time, size, how often | `chart`, only from numbers the PR or you measured |
| a few cases with their outcome | a table in `text` |
| something you can see on a screen | `shot`: a screenshot over the code |
| the exact condition, query or value | nothing, the code is the visual |

Beside a diagram or a chart the code waits behind "Show the code"; still give `places`.
Longer code is shown a block at a time, so every line you leave out is a press saved.
Chapter 0 takes a diagram instead of `before` and `now` when the PR adds something new.
A diagram that repeats the text's sentence is noise.

### A screenshot

For a chapter whose code draws or styles something the person can see, or decides what is
on a screen. Not for chapter 0, and not for code that is only near a screen. **The chapters
do not wait for it**: send them without, go on, and send the whole list again once you have
one. Take the first of these that shows the spot:

1. **An image in the PR's body or comments.** The rendered body has addresses that work
   without a login: `gh api repos/<owner>/<repo>/pulls/<n> -H "Accept: application/vnd.github.html+json" --jq .body_html`.
   An image that is a file in a repository comes through `gh api`.
2. **The way this repo has to run or picture itself**: a skill, a script, a story book or a
   screenshot test in its docs. Only when the PR's author is in the repo
   (`author_association` is `OWNER`, `MEMBER` or `COLLABORATOR`), because it runs their code.
   Do what the docs say and no more, never on the database or the ports of an app that is
   running, and stop what you started.
3. **The dev server that runs already**: `orch refine capture <address of the screen> --out .plan/review/<n>/<name>`,
   and then `.check/live.png` in that folder. It is about the project's `capture_url`; when
   that is unset there is no dev server for you. It most likely runs another branch, so
   this is how it looked before the change.

None of them: no screenshot. **Never ask the person for an address, a login or an image.**

Save it as `.plan/review/<n>/<name>.png` and **look at it before you send it**. A login page,
an error, an empty list or another screen is no screenshot of this. `caption` says what it is
and which side of the change, "the list, before this change", and `area` is the part the
code is about, in percent of the image. Read it off the image, a little wide rather than
narrow. When you cannot find the spot, leave the screenshot out.

A diagram has at most about seven boxes, and its words fit in them. Name the real
functions and files, use `mark` for what this PR adds or changes and `bad` for where it
went wrong, and keep it in the tab's language apart from the code. Write it to
`.plan/review/<n>/<name>.html`; `orch refine --help` has the page to start from, its
classes, and the chart's JSON.

### Send them

Send chapter 0 as soon as you have it, with `"more": true`, so the person can start:

```bash
orch review chapters --file "$TMPDIR/chapters.json"
```

Then send the whole list. The answer to the last call names the files with changes in no
chapter. Look once whether something there has to be judged, and add only that. The rest is
folded on the last page. Say in `rest` what it is, in one sentence.

### A second round

They come back for what is still open, so **there is no intent, no overview and nothing
they saw last time**. Read their last review with its `commit_id`, every review thread
with its replies and whether it is resolved, and the comments on the PR since then. The
review from the arguments says how to judge an earlier thread; `/orchd:review` does under
"Re-review". A thread that is only outdated, or a commit that says "fixed", proves
nothing: read the code as it is now.

Send the chapters with `"again": true`. Chapter 0 is then a chapter like the others:

- **First one chapter per open point**: every unresolved thread of theirs, and every
  question or reaction to them outside a thread. What the author contests or left undone
  goes first, what is fixed goes last. The fixed ones nobody can doubt share one chapter.
  - `title`: the point, as it stands now.
  - `text`: what they asked, what the author answered or changed, and how the code is now.
    450 characters at most.
  - `check`: whether that settles it, about this code: "Does the lock around `save` cover
    the second caller too?". Say in the text what you would do with the thread: resolve
    it, or reply that it stands.
  - `places`: the lines it is about as they are now. A fix that took the change out of the
    PR leaves no lines to show; give none.
- **Then what changed since their last review and has to be judged**, as in a first round.
  Nothing is a normal answer. After a rebase, compare what the PR changes and not the
  commits.
- **Leave out** what is resolved, and an open thread of a colleague unless their decision
  depends on it. Never draft a reply to a colleague's thread.
- No open points and nothing to judge: one chapter that says what changed since, with a
  check about it.

[Pick the visual](#pick-the-visual) and [Send them](#send-them) go for these too, without
`before` and `now`. When the review in the next step judges a point differently, send the
chapters again.

The points are not findings: `findings` has only what is new. What becomes of a point is a
reply in the draft, with `resolve` when it is settled. "Not good" on a point changes that
reply; say what it will be. GitHub takes no `Comment` of replies alone, so give such a
draft one sentence in `body`.

## 4. Run the review

Run the line from the arguments in this session, with your skill tool when it names a
skill. When the tool will not start it, read that skill's own file and follow it. When
it is not a command, follow it as an instruction. Do not hand it your chapters as
evidence: it reads the diff itself.

**Follow it as it is written, except for where it speaks to the person.** Its questions,
such as how deep to go, are asked on the tab. Never use `AskUserQuestion` or a question
in the terminal here, also where the review says to:

```bash
orch review ask --file "$TMPDIR/question.json"
orch wait
```

What `orch wait` brings back can be a message instead of the answer (`review-chat`).
**A message is never the answer**, even when it reads like one: reply with
`orch review say --text "..."` and run `orch wait` again. The question stays open until
`review · <id>` comes back.

## 5. Put the findings in their chapters

Send every finding the review made, with its own number, and the chapter it belongs to.
One that touches no chapter gets none. Give each its `at`: the tab shows those lines beside
it. Do not merge, reword or drop a finding here; putting it in the tab's language is not
rewording. The only ones you add are the person's own, from "not good" in a chapter.
Nothing found is an empty list, and still has to be sent.

```bash
orch review findings --file "$TMPDIR/findings.json"
```

## 6. Stay with them

Run `orch wait`, and after everything it brings back, run it again:

- `review-chat`: a message about a chapter or a finding. Answer from the code with
  `orch review say`, in a few sentences. **Show it when that is quicker to read**: a
  diagram or a chart with `--file`, or the lines themselves in a fence. A question about
  how something flows, why it is so, or what happens when, nearly always is.
  When it shows a finding is wrong, say so, and send the findings again with that one
  corrected.
- `review-chat` saying a chapter or the approach **is not good**: they want a comment on it.
  Check it against the code. Holds: add it to the findings with the next free number, in
  their point and your precise words, send the findings again, and say in one sentence
  that it is in. Does not hold: say why, and add it only when they still want it. When the
  review is not done yet, send it along with its findings.
- `review-finish`: the verdict and the findings that go in. Write exactly what would
  post, by the review's own rules for comments, and show it:
  `orch review draft --file "$TMPDIR/draft.json"`. **Post nothing.** A message about the
  draft means a new draft.
- `review-post`: they read it and pressed Post. Read the PR's state and `headRefOid`
  again. Merged or closed: say so and post nothing. Moved: say so, and start again at
  [Read](#2-read), since the chapters are about another commit. Otherwise post what the
  app hands you, unchanged:

```bash
orch review payload > "$TMPDIR/review.json"
gh api -X POST repos/<owner>/<repo>/pulls/<n>/reviews --input "$TMPDIR/review.json" --jq .html_url
```

  Then each reply of the draft, word for word, the way the review posts replies. Close
  with `orch review posted --url <the address>`: **that closes this session, so it is the
last thing you do**, after every reply and resolve. When GitHub refuses, say what it said
  and show a new draft.

Pressing Post is the go. The review's own steps for asking which findings go, for the
verdict and for the go are answered by these two messages, so do not ask them again.

When the person says they are finished with this PR without posting, run `orch done`. The orchestrator
prepares the next one on that, so never run it while they are still reading.
