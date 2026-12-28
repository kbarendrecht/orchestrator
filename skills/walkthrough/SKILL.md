---
name: walkthrough
description: Walk somebody through a pull request in chapters, core change first, then run the review this checkout uses and put each finding in its chapter. Use when somebody asks for a walkthrough of a PR, or when the orchestrator hands you one.
---

# Walk through a pull request

The arguments are the PR number, then `language=<language>,` when one is set, then the
line that starts this checkout's review: `$ARGUMENTS`. Without a number, use `$ORCH_PR`. Without a line, use `/orchd:review`
with the number.

You explain the change so a person can read it in order. **You do not judge it**: the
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
- **Then the core of the change**, and after it what follows from it. A chapter builds
  only on chapters before it.
- **A chapter is one step somebody would recognise**, not a file. A file can be in two
  chapters, and a test goes with the code it covers.
- **Two to six chapters** after the intent. A change of a few hunks gets one.

A title says what the step does, as a sentence. The text is a few sentences: what
changes, and what it causes elsewhere. `places` names the lines, new side unless they
were removed; the app shows the code itself, so do not quote it.

### Pick the visual

Code shows what a step is, a drawing shows what it does. Decide per chapter, and give it
at most one:

| The step is about | Give it |
|---|---|
| what calls what, the order things happen in, states, who waits for whom | `show`: a diagram |
| the same moment going differently, on chapter 0 | `before` and `now` |
| an amount: time, size, how often | `chart`, only from numbers the PR or you measured |
| a few cases with their outcome | a table in `text` |
| a few lines that speak for themselves | nothing, the code is the visual |

The core chapter nearly always has a flow or an order worth drawing; look there first.
Chapter 0 takes a diagram instead of `before` and `now` when the PR adds something new.
A diagram that repeats the text's sentence is noise.

A diagram has at most about seven boxes. Name the real functions and files, use `mark`
for what this PR adds or changes and `bad` for where it went wrong, and keep it in the
tab's language apart from the code. Write it to `.plan/review/<n>/<name>.html`; `orch
refine --help` has the page to start from, its classes, and the chart's JSON.

### Send them

Send chapter 0 as soon as you have it, with `"more": true`, so the person can start:

```bash
orch review chapters --file "$TMPDIR/chapters.json"
```

Then send the whole list. The answer to the last call names the files with changes in no
chapter. Put what matters there in the chapter where it belongs and send the list again.
What stays is folded on the last page, for who wants it: imports, generated files,
renames, formatting, lock files. Say in `rest` what they are, in one sentence.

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
One that touches no chapter gets none. Do not add, merge, reword or drop a finding here; putting it in the tab's language is
not rewording.
Nothing found is an empty list, and still has to be sent.

```bash
orch review findings --file "$TMPDIR/findings.json"
```

## 6. Stay with them

Run `orch wait`, and after everything it brings back, run it again:

- `review-chat`: a question about a chapter or a finding. Answer it from the code with
  `orch review say`. When it shows a finding is wrong, say so, and send the findings
  again with that one corrected.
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
  with `orch review posted --url <the address>`. When GitHub refuses, say what it said
  and show a new draft.

Pressing Post is the go. The review's own steps for asking which findings go, for the
verdict and for the go are answered by these two messages, so do not ask them again.

When the person says they are finished with this PR, run `orch done`. The orchestrator
prepares the next one on that, so never run it while they are still reading.
