---
name: walkthrough
description: Walk somebody through a pull request in chapters, core change first, then run the review this checkout uses and put each finding in its chapter. Use when somebody asks for a walkthrough of a PR, or when the orchestrator hands you one.
---

# Walk through a pull request

The arguments are the PR number, then the line that starts this checkout's review:
`$ARGUMENTS`. Without a number, use `$ORCH_PR`. Without a line, use `/orchd:review`
with the number.

You explain the change so a person can read it in order. **You do not judge it**: the
review named in the arguments has the rules, and this file adds none.

You are on a detached worktree at the PR's head. Never commit, push, reset it or
check out another ref, and never post anything yourself.

## 1. Check it is still open

`gh pr view <n> --json state,title,body,baseRefName,headRefOid,url`. Merged or closed:
say so in one line, run `orch done`, and stop. Remember `headRefOid`; the walkthrough
is about that commit.

## 2. Read

Read the PR body, the story it links when this repo has a way to read it, and
`gh pr diff <n>`. Read enough around each hunk to say what the change causes, not only
what it is.

## 3. Write the chapters

- **Chapter 0 is the intent**: what problem this solves, how, and the choices in it that
  somebody could disagree with. Say when the PR gives no reason. A reader who finds the
  approach wrong stops here, so it comes before any code.
- **Then the core of the change**, and after it what follows from it. A chapter builds
  only on chapters before it.
- **A chapter is one step somebody would recognise**, not a file. A file can be in two
  chapters, and a test goes with the code it covers.
- **Two to six chapters** after the intent. A change of a few hunks gets one.
- **Rest comes last**: generated files, renames, formatting, lock files, each with a
  word on what it is.

Each chapter:

```markdown
## 2. <what this step does, as a sentence>
**What**: <the change, one or two sentences>
**So**: <what it causes elsewhere, or what now behaves differently>
- `path/to/file.rs:120-148` <what to look at here>
```

Name lines on the new side; for removed code, name the old file's lines and say
"removed". Quote a few lines only when the text needs them.

**Every hunk is in a chapter or in Rest.** Go through the diff's `@@` headers one by one
before you print, and put each one you missed where it belongs. Never leave one out in
silence.

Print the chapters now, before the review, so the person can start reading.

## 4. Run the review

Run the line from the arguments in this session, with your skill tool when it names a
skill. When the tool will not start it, read that skill's own file and follow it. When
it is not a command, follow it as an instruction.

Follow that review as it is written, its questions included. Do not hand it your
chapters as evidence: it reads the diff itself.

## 5. Put the findings in their chapters

Leave the review's own output as it is. Under it, print the chapters again as a list of
titles, each with the numbers of its findings and a few words per finding. A finding
that touches no chapter goes under Rest. Then the count: it must equal the review's own.
Do not add, merge, reword or drop a finding here.

End by saying which chapter to read first and why, in one line.

## 6. Afterwards

The person keeps, drops or questions findings and asks about chapters. Answer from the
code. Posting goes the way the review that ran says, and only on an explicit go.

Before anything is posted, read the PR's state and `headRefOid` again. Merged or closed:
say so and post nothing. Moved: say which chapters are out of date first.

When the person is finished with this PR, posted or not, run `orch done`. The
orchestrator prepares the next one on that, so never run it while they are still
reading.
