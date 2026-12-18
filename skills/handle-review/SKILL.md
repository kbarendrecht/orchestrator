---
name: handle-review
description: Work through a pull request's review threads in a pane — judge each one, apply what is right, ask about the rest, draft replies and post only on an explicit go. Use when somebody asks you to resolve, handle or answer the review feedback on a PR.
---

# Handle review feedback

`/orchd:handle-review <pr>`. Working through the feedback, not GitHub's
resolve-conversation button — marking threads resolved stays the reviewer's
([After posting](#after-posting)).

**Nothing is posted without a separate go.** Pushing code is fine (your own branch,
`--force-with-lease`); posting a comment, filing a story, resolving a thread and
re-requesting a review are not.

You are in a pane somebody is watching, so ask them things directly with
`AskUserQuestion`. `$ORCH_PR` is the PR and `$ORCH_LANGUAGE` is the language to
write replies in when a thread does not settle it. `gh` runs inside the PR's own
worktree, so it infers the repo; `gh api user --jq .login` is you.

## Fetch

```bash
gh api graphql -f query='
query($owner:String!,$repo:String!,$num:Int!){
  repository(owner:$owner,name:$repo){ pullRequest(number:$num){
    headRefName headRepository{name} headRepositoryOwner{login}
    reviewThreads(first:100){ nodes{ isResolved isOutdated
      comments(first:20){ nodes{ databaseId author{login} body path line url
        reactionGroups{ content viewerHasReacted } } } } }
    reviews(first:100){ nodes{ id author{login} body url submittedAt
      reactionGroups{ content viewerHasReacted } } } } } }
' -F owner=<owner> -F repo=<repo> -F num=$ORCH_PR
```

`gh repo view --json owner,name` gives the two you need. `reviews` are the
review-level bodies that are not anchored to a line; skip the empty ones. Plus
`gh pr view $ORCH_PR --json comments` for the PR's own conversation.

**`$ORCH_MAY_PUSH` is not `yes` → stop, it is a branch you may not force-push.**
Say whose it is. Reading the threads is welcome on anybody's PR; the Apply step
below amends commits and pushes `--force-with-lease`, which is not, and there is no
way to do half of this pass. `fix-pr` stops on the same answer.

It is the daemon's answer, and it asked about **push access** to the head repo —
not whether the repo's owner is you, which refused every org PR, whose owner is the
org. When the daemon started this pane it already refused a PR you cannot push to,
so you will see `yes`. Unset means you were typed by hand: ask the same question,
`gh api repos/<headRepositoryOwner>/<headRepository> --jq .permissions.push`, and
stop unless it says `true`. Never treat an unset variable as a yes.

Skip `isResolved`. **Keep `isOutdated`**: the code moved, the point may still stand.

**A thread is already answered when its last comment is yours *or* you have 👍'd
its last comment.** Both halves, because a reaction is how this pass answers
"applied as asked, nothing to add" — the Replies step below posts one — so a rule
that reads only comments offers you back every thread you settled that way, and
the ones you thumbed by hand on GitHub besides. **The last comment, not any**: a 👍
on the opening comment says nothing about a reviewer's follow-up under it, and that
thread is asking again. That is `reactionGroups` on the last node in the query
above, and it is the same rule the daemon keeps in `forge::model::answered` — the
rail's count reads it, so a thread you settle any other way keeps showing as
waiting there. Do not re-answer an answered thread; say it was
already settled and move on.

**A review body is feedback too, and it is sorted with the threads.** It is
already answered when you have 👍'd it, or a PR comment of yours after its
`submittedAt` links its `url`. That link is what makes the second half readable,
so the reply below always carries it.

**A note `orchd: new review feedback on PR #…` means a reviewer wrote while you
worked.** Fetch again, sort only what is new and continue the numbering, then go on
where you were. A draft you already showed is shown again with the new replies in
it before you ask for the go: a go on the old draft did not cover them.

## Sort

Read the code at each thread before judging it, not just the diff. Then a numbered
list, one line each: `<n>. <path>:<line>, <what they want> → apply | discuss |
reject | story`. The numbering is how the user steers ("fix 1, respond to 2"), so
keep it stable for the rest of the turn.

- **apply**: concrete and correct, no behaviour decision in it.
- **discuss**: a real question, a design call, or you think they are wrong.
- **reject**: factually wrong about the code, and you can prove it with the code.
- **story**: fair, and belongs in other work — filed now, not promised (below).

A reviewer's `suggestion` block is still a claim, not an instruction. It is `apply`
only when it is right.

## Apply

Apply the `apply` set, amend into the commit that owns each change,
run this repo's checks, push `--force-with-lease`.
The daemon's push guard denies plain `--force` and any push to the base branch;
those denials are correct.

Then verify each one landed **by the reviewer's own claim, not by your edit**:

- "this is called twice" → grep the call, show it is called once.
- "move this out of the entity" → show the entity no longer references it.
- "these tests do not cover X" → run the test, show it fails without the fix.

A claim you cannot re-prove moves to `discuss`. Do not report an item applied on
the strength of having made the edit.

Proof decides how you report an item. It does not hold back a reply or a reaction
after the go.

## Ask about the rest

One `AskUserQuestion` per remaining finding, batched four at a time. Each question
carries the full context so the PR never has to be opened:

- The reviewer's comment verbatim, in their language.
- The code as it stands, with the path and line.
- Your read: is it right, what breaks if applied, what breaks if not.
- Options as real positions ("apply as suggested", "counter with X", "reject, the
  type already guarantees it"), not "yes / no".

## Replies

Draft, show, then ask for the go with one `AskUserQuestion`, not a prose "say go":
options `Approve` (post all of it) and `Hold` (post nothing). A change comes back
through the tool's own Other field; apply it, show the new draft and ask again.

**A thread you applied as asked, with nothing to add, gets a 👍 and no reply.**
Reply only where the reviewer learns something: you deviated, you pushed back, you
applied it somewhere they did not name, or you are asking them something.

```bash
gh api -X POST repos/<owner>/<repo>/pulls/comments/<id>/reactions -f content=+1
```

- `<id>` is the `databaseId` of the thread's **last** comment, the one the rule above
  reads — not the opening comment's, which is where a reply goes.
- Reactions take no footer line, and wait for the same go as a reply.
- List them separately from the written replies in the draft.

Written replies:

- Match the thread's language; `$ORCH_LANGUAGE` where it does not settle it.
- Say what changed and why. Nothing about mechanics: no rebasing, no amending, no
  "good catch", no restating their comment back at them.
- One or two sentences. A reject states the fact that refutes it and where to see
  it.

Post a threaded reply with the comment id from the thread URL's
`#discussion_r<id>`:

```bash
gh api repos/<owner>/<repo>/pulls/$ORCH_PR/comments/<id>/replies -f body="$reply"
```

A review body has no thread to reply in and no REST reaction endpoint, so it
takes two other calls. The 👍 goes on the review's node `id`:

```bash
gh api graphql -f query='mutation($id:ID!){ addReaction(input:{subjectId:$id,content:THUMBS_UP}){ reaction{ content } } }' -F id=<review id>
```

A reply is a PR comment that opens with a link to the review's `url` and quotes
the question it answers, one comment per review:

```bash
gh pr comment $ORCH_PR --body "$reply"
```

A body that asks questions gets the reply, not the 👍: the 👍 says there was
nothing to answer.

## Out of scope: file the story, don't promise it

A thread that is fair but belongs in other work gets a story **now**, before the
reply is drafted, so the reply carries the id. "We'll pull this into a story" is a
promise nobody is holding, and the story is the only part the reviewer cannot check
for themselves.

Search first, with the thread's own URL as the query, so a retry cannot file a
second one; then create with a name, a description and whatever this repo calls its
backlog. Which tools those are depends on the tracker and this file does not name
them: the repo's own tracker skill does, and it holds the team, the story type, the
state and the epic too. No tracker configured means there is nowhere to file — say
so plainly in a reply rather than promising a story.

- The description ends with the dedup key, exactly: `Source: review of #$ORCH_PR —
  <thread url>`, where the thread URL is the `url` of its **first** comment. That is
  the line the search above finds, so a retry finds what an earlier pass filed
  instead of filing a second.
- Title and body in the thread's language, and about the work itself: nobody outside
  this session knows which thread this was.
- One story per thread. A refused create is retried as the *same* create once what
  it named is fixed, never worked around with a second story.

Then reply with the id, not with a plan to get one — and as a markdown link rather
than a bare id, since a naked id is a dead end to anyone outside the tracker. Both the
id and the URL come from the create response, never assembled by hand, and the URL is
on the tracker's own host. If the create fails twice, say so on the thread and leave it
open: an unfiled story with a reply promising one is the state this exists to prevent.

This pane files its own stories because it posts its own replies, with `gh`: the
daemon writes nothing to GitHub or to a tracker.

## After posting

Re-request each reviewer whose every thread is addressed, without asking:
`gh pr edit $ORCH_PR --add-reviewer <login>`.

- Per reviewer, not per PR: one reviewer's five handled while another's two are open
  re-requests the first alone.
- Only a reviewer with a thread in this pass. One whose threads were all settled
  before you started is not asked again by a pass that never touched them — the
  same rule the daemon's own re-request keeps.
- Addressed means applied, or replied to with a *posted* reply. An unposted draft is
  not addressed.
- Report who was skipped and which thread holds each one back.

Resolving the threads stays an offer; it is the reviewer's button.

CI still red, or the branch behind its base → that is `/orchd:fix-pr`, a run the
daemon drives. Not this pass.

## Done

When the pass ends, posted, held or stopped, run `orch done`. Until then the PR's
row in the app reads as being handled and offers no button.
