# The UI's contracts

Every entry here cost something. `CLAUDE.md` indexes them by their first
line; this file is the rest — what happened, what was measured, and why the
code is the shape it is.

## The keyboard map has a contract, and it is the reason the next binding is obvious.
Above the keydown handler in `web/app.js`: **bare keys belong to the
open overlay, `Ctrl` is the whole app, `Esc` dismisses the topmost thing.** The
whole `Alt` layer was deleted to get here — every action it held already had a
`Ctrl` spelling, and two vocabularies for one set of verbs is what made the map
unpredictable. Do not reintroduce `Alt` to dodge a collision; `Ctrl+Shift` is the
escape hatch. Plain `Ctrl+<letter>` shadows the pty, so `Ctrl+Shift+…` is the
default and a plain letter is taken only where the idiom earns it. The legend
(`Ctrl+Shift+?`) is hand-written HTML and is the one thing here that can silently
drift from the code.
**And a binding is its exact modifiers, never a subset.** The diff overlay's
`Ctrl+←/→` tested `e.ctrlKey` alone, so it matched every chord that merely
*contains* Ctrl — including `Ctrl+Option+Cmd+←`, which is how macOS moves a window
to the next display. The app claimed it, defaulted it and stopped its propagation,
while implementing nothing of the kind (#20). The `j`/`k` alias three lines above
had `!altKey && !metaKey` from the start, so the file already carried its own
answer. `mise run page-check` holds both sides now, and the pair is the gate: the
branch lives under `if (Diff.state.open)`, so the first version of the assertion
passed on a board with no diff up and proved nothing. `Ctrl+Left still steps the
changeset` is what makes the refusal beside it mean something.

## `page-check --mac` ran the Linux branch for its whole life, because of one letter.
The daemon sends `platform: "mac"` (`host.rs`) and the page reads
`IS_MAC = platform === 'mac'` (`web/js/core.js`). `tools/e2e/page.mjs`'s `--mac`
mode set `macos`, so `IS_MAC` stayed **false**: every assertion under that flag
was running the Linux branch while claiming to be the macOS one.
`tools/e2e/renderer.mjs` sets `mac` and is unaffected, which is exactly why
nobody noticed — the two simulations disagreed and only one of them was ever
wrong.

Found by asking a plainer question: **do the tests that press keys ever run on a
Mac?** They do not. The matrix is a Linux and a macOS runner, but every
keyboard-driving step is `if: runner.os == 'Linux'`; what runs on the Mac is the
30 e2e flows, which drive the HTTP API and press nothing, and `app-check`, which
presses nothing either. So `appMod`'s ⌘ branch — the keyboard map, the
modifier-click, the window chrome — had no gate at all.

It has one now: the Linux job runs `page.mjs` twice, plain and `--mac`, the way it
already runs the renderers. Three things had to be fixed to make the second run
mean anything. The platform string above. The modifier the test presses, which
read `process.platform` — the *runner's* OS — rather than the platform being
simulated, so it pressed `Control` at a page waiting for `Meta`. And every app
chord was written `Control+Shift+…`, which is one of the two spellings `appMod`
accepts; they go through a `chord()` helper now. `Ctrl+←/→` deliberately does
**not**: that binding is literally `ctrlKey` on both platforms.

**What it still cannot answer** is what only a Mac can: whether ⌘ reaches
WKWebView, and that `Ctrl`-click there is a right-click rather than a modifier
click. That would need `page.mjs` on the macOS runner with a browser, which the job does
not set up today.

## The ask box folds, and never dismisses, because the agent is still blocked.
The way out of a question over the terminal is a **fold**: the header stays as a
one-line strip (`.oq.min`, the `×`, or `Esc`). Hiding it outright would be this
box disagreeing with the rail and the waitbar, which read `wants_attention` off
the daemon and are right — the agent really is still stopped until somebody
answers. Folded per ask rather than with one flag (`askFolded`), so the next
question opens by itself.

**A digit gives that answer, from the terminal under the box too**, which is where the
keyboard usually is. A question can open in the middle of a sentence, so a digit within a
second of the last character typed goes to the agent instead (`digitAnswers` in
`web/app.js`).

This was recorded inside the overlay review's entry about the same box, and went
with it; the behaviour did not.

## Shift-Shift is the one gesture that costs no chord, and the guard is the whole of it.
A double tap of Shift opens the file search (`web/app.js`, below the keymap).
It fits the map without bending a rule, which is why it was taken: `Shift` alone
is neither a binding nor a character, so nothing had to move aside, and a bare
Shift is never written to a pty — nothing is taken from an agent and nothing
needs `preventDefault`.

**The naive detector fires while you type.** "Two Shift keydowns inside the
window" is also the shape of `Shift A Shift B` — two taps with a release between
them — so an interval check alone opens the overlay in the middle of a sentence.
The fix is `dirty`: any other key pressed while Shift is held disqualifies that
tap, so a Shift used *as a modifier* can never arm the next one. What survives is
a Shift pressed and released with nothing between, twice.

**The window is 170ms, and it was 300, then 220.** `dirty` cannot refuse two bare
Shifts, so the interval is the only thing left guarding the taps nobody meant —
and at 300ms, and still at 220, the overlay was opening on people who had not
asked for it. A deliberate double
tap is quicker: it is a borrowed gesture, performed at the speed of the double
click it looks like.

**And at 170 it still opened, because the window was never the only gap.** Three
shapes went past `dirty`. It fired on the second Shift's *press*, before anyone
knew what that Shift was for, so a clean tap and then `Shift B` opened it; fast
typing leaves a clean tap whenever Shift lifts a hair before the letter. The
mouse was not "something else", so Shift with the wheel (the terminal's
scrollback) or Shift-click, twice, read as two clean taps. And a tap had no
length, so a Shift held for a second still armed. It opens on the second
*release* now, only when both taps were clean; a pointer press or a wheel spoils
a tap and disarms a pending one; and a press held past `HOLD` (300ms) is a hold.
Each of the three has its own refusal in `page-check`, and each fails against
the old detector.

`mise run page-check` holds both halves, and **the refusal is the half with
power**: `Shift Shift opens the file search` passes on a broken detector too, and
`typing two capitals does not open it` is what fails when the guard goes. Checked
against deliberate breakage — dropping `!dirty` from the keyup fails exactly that
one. Driven with real `down`/`up`, because the guard turns on the keyup between
the presses and a synthetic keydown would pass while the feature was broken.

## The find viewer draws a band of the file, and the spacers are what make it scroll.
`web/js/find.js` renders 320 rows around the cursor, not the file. A row per line
is a DOM node per line — `core.js` is 2,002 of them — and this app paints into
WebKitGTK with xterm's DOM renderer already on the same page.

**The two spacers are not padding, they are the scrollbar.** Without them the
document is as tall as the band and scrolling stops after 320 lines, which looks
like a truncated file rather than a broken viewer. Their height is the *measured*
height of a real row, taken once per file: a height derived from the CSS goes
wrong the moment the font-size setting moves, and that setting is a slider in this
app.

**The index row above it is a flex line with a priority, and getting that wrong
clipped a column of paths.** The matched line takes the space and is cut with an ellipsis; the
path is capped at 45% of the row and does not shrink with it. The first cut made
both shrinkable, and flex then took the slack out of *both* — squeezing the path's
box while the basename and line number inside it kept their size and ran off the
pane's edge. Inside the path the directory gives way first, and its shrink factor
is 99999 rather than 2 for a reason: flex shares the deficit in proportion to the
factor, so a merely larger number still left the basename a pixel short of its own
text, which is a whole character of ellipsis on 43 of 400 rows. `page-check` holds
both halves, and it took two fixture files to do it — a deep path has a directory
to absorb the squeeze and looks fine, so the row that actually spilled is a file
at the *root*, where nothing in the path can shrink.

Two smaller rules travel with it. The gutter number is generated content
(`i::before { content: attr(data-n) }`) for the reason the diff's is — WebKit
takes an unselectable element's text when a selection *crosses* it, so a copied
snippet would carry a column of digits. And a refusal — binary, too large, deleted
underneath you — is a sentence in the pane (`.fnsay`), because an empty viewer is
indistinguishable from a broken one.

## The mouse's back button undoes a jump, and no gate here can prove the webview delivers it.
A modifier-click replaces what the overlay was showing, so `find.js` keeps a
`trail`: the mode, the query, the hits and the cursor as they were, pushed on
every jump and popped by button 3 (4 is forward). **Only a jump pushes.** Typing a
new query is a place you went rather than one you were sent to, and a back button
that undid your own typing would be a different feature.

Three rules hold it up. The answers are **restored, not asked for again**, so a
step back is instant and cannot come back different because a file changed
underneath; setting the query box's `value` raises no `input` event, which is what
keeps it from re-running. A jump made while the overlay was **closed** pushes a
closed snapshot, so the way out of the first jump is the same gesture as the way
back through the rest. And the buffer answers first, exactly as closing does: a
"keep editing" puts the step back on the trail rather than losing it.

**What is not measured is the delivery.** `mise run page-check` dispatches the
`mousedown` itself, because this playwright's mouse has left, right and middle
only — so the handler and the trail are asserted and the question of whether
WebKitGTK and WKWebView hand button 3 to the page at all is not. Nothing
available here answers it; the app on a real machine is where it gets answered,
and the binding degrades to nothing if the answer is no.

**Outside the overlay the same buttons walk the sessions you were on.** The trail
is `walkSessions` in `core.js`, fed by `setSelected`, and the listener is on the
window in `app.js`. Two rules hold it. Every move pushes, the app's own `auto`
picks included, because a session you just created arrives as one and back from
it should be where you were. And the overlay answers first: its listener is on a
descendant, so its `preventDefault` reaches the window's before that one acts,
and a back inside the overlay never also changes the session.

## A path an agent printed is clickable, and three modules each own one third of that.
Click a path in any terminal and the file pane opens on it, at that line. The work is split where the knowledge is: `web/js/term.js` finds the
text in the buffer, `web/js/pathlink.js` decides what is a path, `web/app.js`
turns it into a workspace and a relative path, and `find.js` shows it. None of
them could hold another's half — a terminal does not know what a workspace is,
and the matcher must be drivable without a browser, which is why it is a module
of its own with `tools/check-pathlink.mjs` over it.

**A plain click opens it, and the matcher is the only thing holding that up.**
It was behind the app's modifier first, on the argument that xterm underlines
whatever a provider returns and a terminal full of prose should not underline
itself. The argument lost: the whole point is to click what an agent just
printed, and a key you have to hold is the part you forget. So the refusals in
`web/js/pathlink.js` are now load-bearing rather than tidy — a matcher that is merely
generous turns every word in the scrollback into a link. The modifier still
works, because it is the same link either way.

**A slash is a question, and the file list answers it.** `chore/bump-deps` and
`/implement` passed every rule in the matcher and answered "no such file" on a
click, and no rule over the text tells them from `bin/orchd`. So `term.js` asks
`onPathCheck` before it underlines, and `FileView.known` answers from a list kept
**two seconds for a hit and half a second for a miss**, shared while a request is
in progress. A miss is short because the file an agent just wrote is the one
clicked, and `page-check` caught a single two-second list leaving exactly that
file without an underline. Either way one sweep of the mouse is a walk or two,
not one per line. **A superseded ask never calls back**: xterm
makes a fresh reply map per line, and a late answer lands in the new one and
replaces its links. **The right-click reads that answer rather than asking
again**, because it has to decide in the event whether to take the menu from the
drawer's: the path menu opens where an underline is, and nowhere else.

**A path with a space in it is offered whole and in pieces, and the disk picks.**
Every file under the macOS config dir has one (`Application Support`), so a voice
transcript's path was two halves that were not there and no underline at all.
Nothing in `/tmp/a web/b.js` says whether it is one path or two, so
`spacedPathsIn` adds the joined candidates, `onPathCheck` answers for all of them,
and `settle` keeps the longest that exists. Absolute paths only, and a bare space
is crossed only into a piece with a slash, so `/tmp/my notes.md` needs quotes or a
backslash. A top folder with a space (`/My Files/x`) reads as a slash command in
an agent pane, quoted or not. A path whose first half ends within a cell of
the edge loses its space in the join (`continues`) and is not found.

**A `! command` in the middle of a sentence ends where its colour does.** Claude
Code draws the backticks away, so "To watch it, type ! open a.mp4." says nowhere
that the command starts at the bang, and the path in it was the link instead. The
click runs it, so taking the rest of the line is not a guess to make: of the
commands agents wrote mid-line, about half had prose behind them. Recorded in a
pty, inline code is one foreground colour from the bang to its last character, so
`logicalLine` keeps each character's colour and `commandsIn` takes the run. Agent
panes only, and a bang with no colour of its own falls back to the line form.

**A click on a link is kept from the program, because xterm would send it to both.**
With mouse reporting on, xterm reports a click to whatever asked for `?1000h` *and*
opens the link; only Shift (Option on macOS) withholds the report, and on macOS
Shift extends a selection. Claude Code acts on that report: it opens a clicked
path in a file pane of its own, beside the conversation, over the file this app
just opened. So `term.js` takes the press in a capture listener on `term.element`,
above both xterm listeners (the report and the linkifier), and runs the link's
action from the release itself. Only while reporting is on. A drag that starts
on a held press is not given back to Claude Code, which would hand it a press on
a path: past `DRAG_PX` the pane draws an xterm selection of its own and copies it
on release. It used to select nothing at all, which on the rows an agent writes
paths on is most of what people want to copy. An attempt to measure what Claude
Code 2.1.351 does with a drag release failed: in a pty it opened no pane even for
a plain click, so the safe answer is to give it no press at all.
`page-check` holds it with a shell in SGR mouse mode: the word beside the path
must be reported, the path must not. SGR because the drawer forwards `onData`
only, and the older encoding arrives on `onBinary`.
**In an agent pane the whole row is ours, and the press decides without the
underline.** Keyed on the link alone, two clicks still reached Claude Code: one
beside the path, and one on the path before the file list had answered, since the
underline waits on that fetch. So the press runs the matcher itself, which is
synchronous, takes any row with a path on it, and the release asks the file list.
Measured on Claude Code 2.1.341 by driving it in a pty with SGR clicks: it opens
its pane on a path in its own prose, on the path's cells only, and does nothing
for a tool header, a diff row or a path in your prompt. The row is wider than
that on purpose, because a click beside a path was seen reaching it on a row this
measurement never drew. The cost: a click on such a row no longer expands
anything in Claude Code. A drawer shell keeps the link's cells, because there the
program asking for the mouse is vim. `page-check` holds both halves with the
fake agent's `mouse` line: beside the path is not reported, and a press
dispatched in the same task as the move, so before any answer, opens the file and
is not reported either.
**A drag is not a click, and xterm thinks it is**: it activates a link when the
press and the release land on the same one, however far the pointer went. So
`term.js` records the press and refuses a release more than `DRAG_PX` away, by
distance rather than `hasSelection()`, because an agent pane's drag goes to Claude
Code's mouse reporting and leaves no selection to ask about.

**An agent names a file, not a path, and that is what the first cut got wrong.**
A component's file name with no directory in front of it, joined onto the pty's
own directory, named a file that was not there — and the viewer
then said so, correctly and uselessly. The workspace's own file list is the
answer: match on the tail, which handles a bare name and a partial path with one
rule. Several matches are not an error either, because two components with one
name in different folders is the normal shape of a large repo — they become the
index and you pick, the branch a symbol defined twice already takes. **The list
is walked fresh on every click**, not read from the cache: a stale list does not
fail visibly, it returns *one* match where there are now two. Measured against the
monorepo this is developed on, that walk is 19,029 files in 100-130ms, against a
click somebody makes a few times a minute. The same measurement is what put a
30-second life on the cached copy the `find files` mode reads, which until then
could not see a file an agent had written since the overlay first opened.

**A line range lights every row in it.** `overlay.service.ts:124-129` is what
Claude Code writes when it means a block, and marking only the first line would
answer a question nobody asked.

**A relative path is relative to the pty, not to the workspace.** A shell started
elsewhere prints paths from there, so the resolver uses the session's or the
process's own `cwd` and only then makes the result workspace-relative. A path that
resolves outside the workspace is refused with a sentence rather than opened and
failed — `/etc/hosts` is a real file and not this workspace's, and a viewer saying
"no such file" would name the wrong fault. The `..` segments are resolved *before*
that comparison, because `src/../../../etc/passwd` starts with the root as a
string and leaves it as a path. **Outside the pty's workspace is not yet outside
the checkout**, though: a worktree that links a directory back to main (the monorepo's
`.plan`) gets main's absolute path printed by an agent writing through the link,
so the other workspaces are tried next and the file opens in main. That was a
colleague's refusal of a file the finder could see. **A link out of the checkout
is the last try**: a `.plan` that leads to a plans folder outside the repo gets
that folder's path printed, so `/api/paths` names the root's links that leave it
and the page reads the path back as `.plan/…`.

**The right-click menu is the app's, and it has to stop the event.** A path is the
one thing in a terminal with more than one obvious answer, so "open the folder"
and "hand it to the machine" live in a menu rather than being guessed at by a
click. Two things it cost. The cell under the pointer is found by arithmetic over
the **screen** box rather than the host's — a whole number of cells rarely fills
the pane, and the leftover pixels drift every column past the first. And the
handler must `stopPropagation` as well as `preventDefault`: the drawer hangs its
own menu off the pane, it is an ancestor, and without that the pane's menu
replaces this one a moment after it opens.

**The finder hands a file to it, on `Enter` and on a button.** The index is for
finding and the pane is for reading: under an index the file gets two thirds of
the height and no markdown mode. `Enter` is the spelling because a bare key
belongs to the open overlay and the search already runs as you type, so it had
nothing else to mean — and the legend carries a line for it, being the one thing
here that can silently drift.

**The file it opens is its own pane, not the finder.** Clicking a path used to
open the search overlay on a synthetic one-row result: it threw away whatever
search was in it, and answered a question about one file with the machine built
to list many. So the band renderer moved down into `web/js/viewer.js` and
`web/js/fileview.js` is the second thing standing on it. Both mount `.fnsrc` with
`.fnrow`s in it, so one stylesheet and one renderer serve both, and a fix to how
a line is drawn is not a copy that drifts. A name that matches two files is a
picker on the pointer — the same `openMenu` the right-click uses — rather than a
third piece of UI.

**A markdown file opens rendered, and the renderer is two modules for a reason.**
`web/js/markdown.js` imports nothing at all, so `tools/check-markdown.mjs` can
drive it in node where there is no `window` for `core.js` to read — the same
split `web/js/pathlink.js` has. It answers with plain blocks and `web/js/viewer.js` paints
them, which is also where the app's other text-into-nodes work lives. **Nodes,
never markup**: ESLint refuses `innerHTML`, so a note an agent wrote cannot carry
markup into the page, and every link goes through `safeHref`.

**The band is rebuilt on scroll, and it does not know what is mounted.** That is
what made a long note flip back to source as you read it: the scroll handler
re-draws the rows whenever the viewport passes the band's margins, and it did so
straight over the rendered page. The viewer carries the mode now and the handler
answers to it. It took a *long* fixture to gate — a short note never reaches the
margins, so the first version of the assertion passed against the bug.

Two rules inside it worth knowing. A **line number turns the mode off** —
`notes.md:42` means that line and a rendered page cannot point at it, so the
source is what opens and the button is right there. And the six heading classes
are **written out as literals** rather than built from the level, because a
computed class is one `check-dead-css` cannot see and it refuses the rule for it
as dead. The subset is listed at the top of the module: no reference links, no
footnotes, no HTML blocks, no setext headings.

**The two OS items are the daemon's to carry out**, through
`POST /api/open/reveal`, and the containment check is `resolve_in_workspace`'s —
the same one the editor writes through, symlinks included. That is the whole
reason it is a route: the input is text an agent printed, and it must not become
a way to hand `/etc/shadow` to the desktop's default handler. `page-check` stops
at the menu on purpose. Pressing those items would open a file manager on
whatever machine is running the suite.

**Gating it took a reload, and the reason is the renderer.** A browser tab gets
xterm's WebGL renderer (`webglWanted` is `CHROME === 'none'`), and a canvas has no
text for a test to measure or click; the app's window draws into the DOM. So
`page-check` ends by telling the page it has the app's chrome, reloading, opening
a real shell and typing into it. Both halves are asserted and the refusal is the
one with the power: making the matcher accept anything fails "a click on an
ordinary word does nothing" — and fails the jump too, because the word it lands
on is then a link of its own. **What it does not hold is the wrap join** — the
fixture line is short, so a path broken across two rows is covered by reading the
code and by nothing else.

## A dialog borrows the keyboard, and every way out of it has to hand the keyboard back.
`borrowFocus` and `returnFocus` in `core.js`, called by the finder, the file
viewer, the diff, the settings panel, the keyboard legend and
the app's own `confirm`.

**What it cost was every keystroke after `Escape`** (#27). The finder takes focus
for its query box; hiding it leaves focus on `document.body`, which is not a pane,
not a field and not anywhere — so typing went nowhere and the pane had to be
clicked before work could go on. Reported against 2026.9.23 on macOS, and true of
every dialog in the list, not only the one in the report.

**A map keyed by the dialog, not a stack.** These nest in more than one order: the
finder opens the file viewer, the viewer opens the editor, and any of them can
raise a confirm on the way out. A stack is right only while they close in the
order they opened.

Two refusals carry it. A **second borrow is ignored** while a dialog already holds
a record — the finder's `open` is also its mode switch, so Shift-Shift while it is
up would otherwise record the finder's own input box and close the dialog into
itself. And **focus is handed back only when the dialog still holds it, or when
nothing does**, which is what hiding leaves behind: a close that has already put
the keyboard somewhere on purpose keeps it.

The legend was four `hidden = !hidden` lines in `app.js` and is one
`toggleLegend` and one `closeLegend` now, because a toggle written in four places
is a toggle where one of them forgets to give the keyboard back.

`mise run page-check` drives the report's own steps: focus the pane, Shift-Shift,
Escape, and the helper textarea has it again. **Checked against deliberate
breakage** — dropping the `returnFocus` call from `find.js` fails exactly that
line, with focus on the body.

## The add row holds three labels, and a narrow rail drops the archive's word rather than clip it.
`+ worktree`, `+ main` and `archived` share one line under each checkout's list
(`addRow`, `.ws-add`). The rail defaults to 320px and drags down to 210px —
`COLS.rail.min` in `app.js` — and at that end the three labels are about 20px
wider than the column. The overflow is silent: `.rail` is `overflow:hidden`, so
the archive simply is not there.

The archive's word goes first: below a 285px row it shows its box only, which fits
down to 210px. With the chips all three labels are about 302px, so before that the
archive took a second line even at the 320px default. `flex-wrap` stays as the
fallback for a font size that outgrows even that, so it wraps rather than clips.
`mise run page-check` measures both ends with a conversation archived first,
because `archivedToggle` draws nothing when there is nothing behind it and a row
measured without it is the easy case.

**Two other answers were tried, in the product, and both were worse.** Moving the
three controls onto the project header cost no row at all — and then the *header*
was 52px short at 210px, with the project's own name as the only elastic thing on
it, so the same clip arrived one element along. Replacing `archived` with a
magnifying glass fits at any width and says "search", which is what the box does
now; but the caret is what says the rows are *behind* it, and this control is a
fold before it is a search.

**The count did go, and it is not coming back.** `archived 24` was the widest
label of the three, and the number is better said inside the box — as `3 of 24`,
against the query it is answering. `co-count` on the project header is untouched:
it turns amber for a session that needs you, and a folded checkout draws no rows
to say that otherwise.

## A pane header may shorten at its floor width, and may not grow.
The two bottom panes — your PRs bottom-left, the review queue bottom-right —
each draw a head of caret, label, count and refresh. Neither head said anything
about wrapping, so at the width its own splitter drags to, each broke (#37):
`PRs · 3 · 2 failing · 7s ago` over three lines at `COLS.rail.min`, and
`REVIEW QUEUE` over two at `COLS.files.min`. The rows underneath were already
right — they ellipsize — which is what made it read as a fault rather than as a
narrow pane.

Three parts, in the order they have to be applied. The **label** may not wrap and
may not shrink: it is the word that says which pane this is, so it is
`flex:0 0 auto` and `white-space:nowrap`. The **count** may not wrap and may
shrink, so a phrase too long ends in an ellipsis rather than on a second line —
and `prHead` now carries the same phrase in a `title`, because a hover is
otherwise the only way back to a clipped word. The **poll age** leaves entirely
below 265px: every row carries its own age and the head's is about the *poll*, so
`7s a…` is worse than nothing.

**A container query, not a media query**, because what has run out of room is the
pane and the pane's width is dragged independently of the window's. Supported in
the WebKitGTK port the app ships — measured, not assumed — and an engine too old
for it simply ignores the block and takes the ellipsis instead. That is the order
the two rules are written in: the floor first, the improvement second.

**And the label is one word now.** `REVIEW QUEUE` is uppercase and tracked at
.16em, which made it the widest fixed thing in a pane that drags to 230px, while
`PRs` in the mirroring pane was already one word. The pane is still the review
queue everywhere else.

**The gate is in `mise run page-check`, and it is two halves because this sandbox
is deliberately forgeless.** The live half measures the review head's height at
its floor **against its own height at the default width** — a wrapped head here
is 51px and an unwrapped one 48px, three pixels, because the caret's line box
hides most of the second line, and a literal threshold between those two numbers
is one `--fs` change from being wrong in the direction that passes. The PR head
cannot be measured at all here: `#prpane` is empty without a forge, and the
assertion two screens up is the reason this sandbox has none. What is left for
that half is read out of the *served* sheet — that the three rules are still
written — which is the regression that actually happens. **Checked against
deliberate breakage**: restoring the two-word label and dropping the `nowrap`
fails both halves.

## The rail's dot is two facts: the fill is the state, the ring is a PR.
`dotClass` used to answer both at once. It returned `pr` — a hollow ring in
`--work` — whenever `handedToPr` answered, and that function requires the session
to be `your_turn` and not asking. So the ring was a *state*: it appeared only
while the session was parked and vanished the moment the agent started working,
asked a question or failed a build. **A PR was invisible on every row that was
doing anything**, which is most of them, and you could not scan the rail for "what
do I have open" at all.

`hasPr` is a separate class on the same element now. The fill says what the
session is doing; the ring says it has a PR; they stack. A PR session that is
working is a grey ring, one that is asking is an amber ring, and one that is
parked takes its colour from the PR itself. Written through a `--d` custom
property rather than `background`, so the ring borrows the same colour without a
second rule per state.

**And on a class, not on an ancestor — which is a bug this already caused once.**
The rules were scoped to `.sess` so the PR pane's own dots (`prDot`) and the review
queue's — same class names, different vocabulary — kept the fills they have. But
`#ctxdot`, the dot in the context bar above the pane, is painted by the *same*
`dotClass` and sits in no row, so every one of those colours missed it: a session
parked on a failing PR went grey there while its rail row went red. `sessionDot`
is the one spelling now, `.sdot` says which vocabulary a dot speaks, and both
callers ask for it.

**And the words stopped being teal.** `.sess-state.pr` was `--work`, the colour a
*working* session wears, so `#30 conflicted` read exactly as calm as `#41 open`
and the colour was spent saying "this is a PR" — which the `#` already says and
the ring now says properly. `prSeverity` maps the PR's own state onto the meanings
this palette already carries: red for `conflicted` and `checks failing`, green for
`open`, grey for `draft`, `checks running` and `closed`. **Merged is GitHub's
purple**, `--merged`, and it is the one place this palette spends it — `--auto`
carries a comment saying azure is "still NOT purple: purple reads as merged on
GitHub", which is exactly why it is right here and nowhere else.

**Three things left the row with it.** The thread count: `prState` returned
`N waiting on you` ahead of every other answer, so a row stopped saying the PR was
conflicted or red the moment somebody commented — and a count of threads is not a
state. It has two homes that can act on it, the PR pane and the review queue. The
creation age: two clocks sat at opposite ends of one row, three characters apart,
and only the waiting one is a number you act on; it is in the row's `title` now,
and it was taking the width the name was being clipped for. And the waiting clock
itself, on a parked PR row — the number means "how long it has been waiting for
*you*", and the next move on that row is the PR's.

**The attention bar went at the same time**, for the same reason: it spent a row
on a count the amber dots already carry, and they say *which*. What it uniquely
owned was the cross-checkout jump, which `MOD Space` already does, and *continue
every paused session*, which is in the checkout header's menu now — **and is one
checkout's business there, not every checkout's**. The bar spanned them all, which
is right for a bar at the top of the rail and wrong for an item under a project
name: the menu says which project it is about, so acting on another one is the
menu lying.

**One more thing the PR lookups had wrong, and it predates this.** `prOf` read
`snap` — the checkout you are *looking at* — while the rail draws rows for every
open checkout, so a workspace id that exists in two of them (`main` always does)
took the other checkout's PR. `snapshotFor(s.id)` is the session's own, which is
what `railName` had been using for its pass all along. Inherited rather than
introduced, but the ring draws on far more rows than the old one did, so it is
fixed here.

`mise run page-check` holds the half this sandbox can see — no bar in the page, no
creation age on a live row, the tooltip that replaced it — and calls `prState` and
`prSeverity` directly for the half it cannot, since a forgeless checkout has no PR
row to look at. `tools/e2e/flows/43-pr-merges.mjs` is the daemon's half.

## A row's paint signature has to name what the row *draws*, not what it is built from.
`rowSig` listed the session, the workspace, the selection and the checkout — and
every one of those is an *input*. A session row's words and its dot come from
`stateLabel`, `stateClass` and `dotClass`, and all three read that session's PR out
of the snapshot. So a PR that merged while its session sat still changed
everything on the row and nothing in the signature: the row kept saying
`#41 open`, in green, against a snapshot that already knew it was merged. Measured
in the real page — the daemon's state said `merged`, `core.stateLabel` said
`merged`, and the pixels said `open`.

The signature names the three derived values now, plus `hasPr`. That is
deliberately not "the PR object": the derived values are exactly what is on
screen, so the guard cannot drift from the drawing the next time one of them
learns to read something new. It is the same lesson as the entry on paint
signatures in `docs/traps/spa.md`, arriving from the other direction.
