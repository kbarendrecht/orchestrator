# The SPA, the webview, and the two module graphs

Every entry here cost something. `CLAUDE.md` indexes them by their first
line; this file is the rest — what happened, what was measured, and why the
code is the shape it is.

## ES modules work in the real webview — measured, not assumed.
WebKitGTK
**2.50.4** ships here, and a spike drove the actual desktop window (not Chrome,
not playwright's WebKit): a `type="module"` script imported a second module over
a `/js/:file` route, the relative import resolved, strict mode was on, and the
vendored classic globals (`window.__ORCH__`, `Terminal`, `Prism`) were all
present by the time the module ran — module deferral happens *after* the classic
scripts, so the ordering is safe. Two things the spike settled that matter for
the migration: the content type must be a JavaScript one (`text/plain` loads and
then refuses to execute), and modules come from `include_str!` like everything
else, so **each new module needs an entry in the route's match and a rebuild** —
adding a JS file stops being a JS-only change.

## The page holds one snapshot and one socket per checkout, and `snap` is the active one.
`core.snapshotOf(path)` is any checkout's; `snap` is whichever
checkout you are in, and **the checkout is derived from the selection** —
`activeCheckout()`, never written. A second variable saying which checkout you
are in is a second source of truth, and the one that goes stale is whichever the
next reader forgets. The one exception is a remembered path used *only* when
nothing is selected, so activating an empty checkout does not put you back in the
first one.
Three consequences. **`call` and `get` aim at the active checkout**, so anything
acting on a row in another one uses `callFor(sessionId, …)`, which derives the
target the same way. **Every per-target key carries its checkout** (`termKey`,
`wsKey`): `main` names a workspace in every daemon and `proc:main:ng-watch` a
process, so an unqualified map hands you the other checkout's live terminal — and
`orch.procOrder` is *persisted* under that key, which no amount of disposing
terminals undoes. And **attention is global**: the waitbar, `MOD+Space`,
`Ctrl+Tab` and the screen-reader announcement read every checkout, because a bar
saying "2 need you" while its own chord answers "nothing waiting on you" is the
two disagreeing about one fact.

## A page served by a host is cross-origin to every child daemon.
Every call
carries `x-orch-token`, which makes it a non-simple request, so the browser sends
`OPTIONS` first and drops any answer that does not name its origin.
`api::guard` answers that for the one origin `host_origin` names — never `*`,
which would let any page in the browser drive the daemon. This shipped missing
and the symptom was a board that drew from its websockets (CORS does not cover
those) and could then do nothing at all.
**One port per daemon, and the host proxies nothing.** The cost of not proxying
is one extra origin per daemon — the same string for every one, handed in at
spawn, so it is one rule instantiated N times rather than N rules that have to
agree. The cost of proxying would be a second loopback hop on the keystroke
path, and the pty socket is nothing but small frames in both directions: this
repo already had to set `TCP_NODELAY` because Nagle plus a delayed ACK is ~40 ms
per round trip on exactly that traffic.

## `orchd --host <checkout>…` is how the multi-checkout page gets driven without a screen.
The app is the only other host and it needs a window. It is a *real*
host: each checkout gets its state directory under `ORCHD_CONFIG_DIR` and lands in
`recent.json`, so point that variable at a scratch dir or it writes into your own
config. `mise run shot` then works against it.

## The SPA is a module graph, not a file.
`web/js/core.js` is the shared layer
— the fetch wrappers, the DOM shorthands, the snapshot, the selection, the UI
scale, and the vocabulary every pane needs to describe a session (`stateLabel`,
`dotClass`, `isArchived`, `pending`, …). The features beside it are `term`,
`rail`, `diff`, `review` (+ `review-diff`), `queue`, `settings`, `theme`,
`drawer` and `open`. `app.js` is what is left over: boot order, the websocket,
the keyboard map, the window chrome.
**`core` is a floor, and what makes it one is that nothing feature-shaped lives
there.** Two things did and are out: the theme — 400 lines of palette solving,
font detection and `localStorage` reading that two modules use — and the
drawer, whose *state* was already in `core` (per-checkout keyed) while its
400-line render sat in `app.js`, one feature across two files. `core` now imports
nothing of the SPA's, which is the rule stated as a property rather than as an
intention.
`mise run check-web` prints the current module and dependency count, and the
count is printed rather than written down here: a number a file states and no
tool verifies is one that rots, which this entry proved by saying `app.js` was
"under a thousand lines" long enough to be wrong by a factor of two.

## The daemon's module graph is a DAG now, and `mise run check-modules` refuses a cycle.
It was a ratchet for a long time and its own header carries the three
passes that got it here: 17 mutual pairs and a 16-module strongly connected
component at the start, seven broken by moving a *shape* into the module that
owns shapes, six more when `state::Inner`'s four feature types followed them
into `model`, and the last two by the inversion below.
**The swap from ratchet to rule is the point, not the count.** A pair list
cannot see a three-module cycle, so what it counted was never quite what hurt —
measured by deliberate breakage, one added edge in `model.rs` now reports
`git -> model -> state -> store -> git`, which the old check would have called
no worse. And a ratchet sitting on an empty baseline is a rule with nothing left
to negotiate, so the baseline file is gone.
Two things about the reader are worth carrying. **A number a tool reports is a
claim the tool has to earn**: the SCC was once reported as 23 modules, which was
this script's own pattern failing to cut `pty.rs`'s `pub(crate) mod tests`, and
the figure reached a commit message and a review before anybody checked it. And
**it cuts every `#[cfg(test)]` module rather than slicing the file at the first
one** — the old cut kept the head of the file on the written assumption that the
test module is last, and `api.rs` carried 858 lines of handlers below its tests,
two of whose edges were read nowhere.

## A run's end is published, not dispatched by name.
`spawn` owns the only
`pty.wait()`, so it is where a run ending is learned — and it used to settle the
run itself, calling `fix_pr::settle`, `fix_pr::start` and `triage`'s predicates,
which is exactly why it imported the two modules that call `spawn_run` to start
a run. `watch_session_exit` now fills a `state::RunExit` and calls
`app.run_ended`; `orchd_serve::settle_run` is the one subscriber, installed by
`start` beside the pollers.
**A hook on `RunSpec` is the obvious shape and is wrong.** `RunSpec` is neither
persisted nor in `spawn::Carried`, and `auto_resume` rebuilds a run's session
from its `Pass` alone — so a fix run resumed after a restart would have no hook
left and would never settle, silently. The observer is installed once per
process, so a resume finds it exactly as the first spawn did.
Two details that are load-bearing. It is a plain `fn` returning a boxed future
rather than a channel, so the call keeps its place in the exit sequence; and it
is called **after** `release_main`, because `fix_pr::start` refuses while a live
session holds the branch. An unobserved `AppState` — every unit test — drops the
news, which is why `spawn` asserts only that the exit is published with the
right pass (`a_runs_exit_is_published`). The review's hand-off to `fix-pr`, the
other half this used to test, went with the overlay review.
The vocabulary moved with it: the six `Pass` commands are associated constants
on `model::Pass` (`FIX_PR`, `REVIEW`, `TRIAGE`, `RESOLVE_RUN`, `HANDLE_REVIEW`,
`STORY`) with `posts_proposals` and `is_triage_of` beside them, because "which
command is this" is asked by the spawn that records it, the route that finds it,
the rail that colours it and the watcher that settles it.

## The module graph is a DAG, and it was made one on purpose.
`app.js` → the
six; `rail` → `term`, `review`; `review` → `diff`; everything → `core`. Three
cycles had to be broken first, and each inversion is the reason a boundary is
real rather than decorative:
- zoom used to resize the terminals directly while they read the scale back.
  `core.setZoom` now announces through `onScaleChange`, and `term` registers.
- the rail called `select()` which called `render()` which redrew the rail.
  `core` owns `selected`/`setSelected` and announces through `onSelection`;
  `app.js` registers what picking a session *means*.
- the changed-files pane and the diff called each other, so the pane moved
  *inside* `diff` — two modules that call each other are one module with a line
  drawn through it.
Adding a cycle back would work (ESM allows it) and would quietly undo this.

## Each module needs a line in `module()` in `host.rs` and a rebuild.
`include_str!` again: adding a JS file is a Rust change, and
`tools/check-module-routes.mjs` is what says so, from both sides of the hook —
its header has why `dependency-cruiser` cannot. That cost is why the modules
track features rather than being cut finer.

## A pane's paint signature is the one guard with no check over half of it.
`core.unchanged(box, value, drop)` decides whether a pane rebuilds. The `drop`
half is checked — `tools/check-drop-lists.mjs` holds those strings to names the
four generated `.d.ts` files still carry, because a rename in Rust leaves the
old spelling dropping nothing and the pane churns again in silence. The other
half cannot be checked cheaply: whether a signature that *lists* its inputs
listed them all is a question about the whole function body, and getting it
wrong freezes a pane rather than churning it. The rail has been missing an
input twice, each found by pressing something. Prefer the
whole-snapshot-plus-`drop` shape wherever stale is worse than an extra rebuild;
`paintSig` says all of this where the idiom is defined.

## `snap` is a live binding, and only `receive()` may replace it.
It is
`export let` in `core.js`, so a hundred readers keep saying `snap.x` and see the
new snapshot without re-importing. `receive` sets the snapshot and the clock it
is measured against together — those drifting apart is what froze durations.

## Never rewrite an identifier across an SPA file with a regex.
Three of the
four apparent uses of `resize` were the *string* `'resize'` — an event name and a
URL path — and a blind substitution would have broken window resizing with
nothing failing. Rewrite by line number, asserting each line really is a call.
`mise run check-web` catches a *renamed* identifier; it cannot catch a string
that changed meaning.

## The app is WebKitGTK, not Chrome.
`mise run shot` drives Chrome and is fine
for layout and copy, but the two engines disagree often enough to matter.
`tools/` pins `playwright-core` to the version whose WebKit build is on disk so
an engine-specific fault can be reproduced; stub `/vendor/addon-webgl.js` in
such a test, because headless WebKit dies on xterm's WebGL renderer.

## WebKitGTK can take the whole process down, and the log used to say nothing at all.
Twice, on 2026-09-09 and 2026-09-21, the app died on Linux as this pair:
`gdk_wayland_window_get_wl_surface: assertion 'GDK_IS_WAYLAND_WINDOW (window)'
failed`, then `Error 22 (Invalid argument) dispatching to Wayland display`. GDK
raises the second from `g_error`, which aborts without unwinding, so the panic
hook never runs and `orchd.log` simply stops. Both lines went to journald and
nowhere else.
**The caller is WebKitGTK, and `nm` is what says so**: `libwebkit2gtk-4.1` is the
only library in the process with an undefined reference to that symbol and
`libgtk-3` has none, so this is not the window code and not the drag guard below.
WebKit asks for the `wl_surface` of a window GDK will not accept, gets NULL, and
sends NULL as a non-nullable Wayland argument, which is the `EINVAL`. What
triggers it is still open: neither death was near a start, and the second had been
running 13 minutes of CPU time.
**The second one took GNOME Shell with it**, which is the part worth knowing
before reading a bug report. The window vanished mid-drag, Tiling Assistant then
tiled a window that no longer existed, and mutter aborted on
`meta_window_get_workspaces`. The session restarted and every app on the desktop
went with it, so "orchd crashed my desktop" is a true sentence with two bugs
behind it and only one of them ours.
`desktop/src/glib_log.rs` is the answer to the silence, not to the crash: every
GLib warning and fault now lands in `orchd.log` with a backtrace, and the
backtrace symbolises C frames, so the next one names the WebKit frame this one
needed `nm` to guess at. Checked against deliberate breakage, which is what says
it has any power: a `g_warning` and a `g_critical` planted at startup both
arrived, at the right level, with the stack, and still reached stderr afterwards.

## The DOM renderer is a WebKitGTK workaround, and only WebKitGTK's.
WebGL
garbles glyphs there: text arrives as noise and only comes back when a scroll or
a selection forces a redraw. Clearing the texture atlas after every refit and
disposing the addon on context loss both failed, so the canvas is gone under
that engine.
**WKWebView garbles too, and the experiment is settled** (#8): on a Retina Mac
the agent pane turns to noise cell by cell, and worse than on Linux — a scroll
does not clean it up, because the repaint comes from the same corrupted atlas.
The trigger is a *second* terminal writing while the pane repaints; a drawer
shell running `git status` was enough, and a single terminal never garbled.
So the rule is now **one live WebGL context per window on macOS**: the agent
pane keeps the canvas, every drawer terminal takes the DOM renderer. Dropping
`IS_MAC` outright was the other candidate and is worse — it brings back the
typing lag the flag exists for (a Retina panel composites four times the pixels
while Claude Code repaints its whole TUI per keystroke) on the one pane you type
into. **A browser tab keeps WebGL everywhere**, deliberately: Chromium and
Firefox have no such fault, and a shell streaming a build log is where the canvas
earns its keep.
Which renderer a terminal opened with now reaches `orchd.log` (`page:
<target> renderer=… engine=…`, plus a line on context loss), because the report
needed a screen recording to answer "which renderer were you on".

**Is the DOM renderer too slow?**

Short answer: no, and here is the reasoning rather than a shrug.

The cost of xterm's DOM renderer scales with visible cells times update rate.
Terminals here are 40x140, so 5,600 cells, and xterm coalesces writes internally
so paints are capped at roughly one per frame no matter how fast the pty streams.
It was VS Code's default for years at larger sizes than this and is still its
fallback.

The thing that would have made it expensive does not happen: hidden terminals do
not paint. `.termhost[hidden]` is `display:none`, so a parked xterm has no
dimensions and its renderer stops. However many sessions are open, at most the
centre pane and one drawer terminal are actually rendering.

Where you would notice it is a sustained multi-megabyte burst, a `cargo build`
or a test log dumping faster than 60fps of DOM updates can keep up, which shows
as scroll lag rather than lost output. If that ever bites, the fix is not to turn
WebGL back on globally: give a context to the *visible* terminal only and dispose
hidden ones, which is nearly free here because the daemon's ring buffer replays
the scrollback on reattach.

## Slow trackpad scroll in an agent pane is xterm's wheel maths, not the renderer.
With mouse reporting on, `consumeWheelEvent` cuts any event under
50px to 30% and passes only whole lines, and it sends one report per event
whatever the delta. A mouse never enters that branch; a macOS trackpad always
does. Measured against the vendored build: at 1px per event 5 of 300 reached the
agent; a real slow drag has a 13px median, so ~4.6 events per line. `term.js`
takes the wheel over through `attachCustomWheelEventHandler` and emits one
undamped SGR report per line. Three things that matter if you touch it:
**agent panes only** (it writes the SGR encoding, which is right because the
agent asked for `?1006h` and wrong for a program that did not), `scrollSensitivity`
is a dead end (it multiplies before the threshold test, which reads the raw
delta, so fixing a trackpad breaks a mouse), and **Shift+wheel** bypasses the
whole path into xterm's own scrollback, which is in the legend now.

**And the reports are paced, one per frame, because a burst is the worst way to
spend them.** That was the second report (#42, "scrolling slowly does not scroll
the chat"), and the handler's own `repeat(count)` was the cause. Measured against
Claude Code itself, driving it in a real pty over a loaded transcript and reading
the screen back with a terminal emulator: **two reports in one write move 4 rows,
the same two a frame apart move 10, and 100ms apart they move 6.** So the agent
coalesces what arrives together, and rewards reports that arrive like a real
wheel's. A macOS notch is a ~180px delta, which is ~9 lines, which went out as
nine reports in one `send` and arrived as about eleven rows rather than forty-five
— the "at least 50% too slow" the report describes. `drainWheel` owes the lines
instead, sends the first immediately so one notch keeps its latency, and releases
one per `requestAnimationFrame`. A direction change drops what is still owed,
because a reversal is a correction and not a queue to finish.

Two things this does **not** fix, and both were checked: a line-mode device
(`deltaMode !== 0`) still takes xterm's path, which sends one report per event
whatever the delta; and the default `wheelScale` is unchanged, because the
slowness was the burst rather than the multiplier. **It was lowered later**, the
other way: the old 30% is the new 100%, and `loadWheel` moves a speed somebody
picked onto the new scale so it stays the speed it was. **And it scales a wheel
only**, events of 50px and up: scaling a trackpad's 1 to 13px events by 0.3 made
a slow drag on macOS look like it did not scroll at all.

## A window drag is the one call in this app that can abort the process, and it is guarded in two places.
tao's `drag_window` hands AppKit's *current* event to
`performWindowDragWithEvent:`, which accepts nothing but a mouse event — a keyDown
is type 10, and the Objective-C exception takes the process, the daemon and every
session with it. Press a titlebar, then press a key, and the queued request is
handed that keyDown.
**tao's own guard does not fire.** `tao-0.35.3` substitutes a synthetic mouse-down
when the event type is `0x15` — which is 21, while `NSEventTypeApplicationDefined`
is 15. So nearly every call reaches AppKit with whatever event is current. Read
from the vendored source; do not conclude from tao's code that ours is redundant.
**The shell refuses the call** when AppKit is not on a mouse event
(`desktop/src/main.rs`'s `start_dragging` → `on_a_mouse_event`), on the main
thread, with no queue between the check and the call — `[NSApp currentEvent]` is
meaningless anywhere else, and `dispatch` runs on an axum worker. No `unsafe`:
`sharedApplication`, `currentEvent` and `type` are all safe in `objc2-app-kit`, so
the crate keeps `unsafe_code = deny`.
**And the page drawing the titlebar arms on mousedown and asks on mousemove**,
which keeps the request inside a gesture in the first place. **There used to be
two such pages and they paid for this separately** — the board in `2990237`, the
first-run page four days later, because it drew its own chrome rather than
sharing `app.js`. That split also put two sets of window buttons on macOS. There
is one page now: first run is `web/js/open.js` over the board, so a fix to the
chrome is a fix everywhere it is drawn.
The resize strips fire on mousedown and are *not* guarded — they are
`display:none` on macOS, so the AppKit call is unreachable there. That is safety
by platform rather than by design: showing them on a Mac would reopen this.
**Both guards are sound, and the report that said otherwise was a different
defect.** This entry spent five days saying #14 was still open: the reporter came
back on 2026-09-15 saying it still aborted on the open-project screen, on
v2026.9.15, a build carrying `9048384` and `8fb2d0c` both. Everything readable
from Linux said the guards held — one `start-drag` request in the whole SPA, no
`data-tauri-drag-region` and no `-webkit-app-region`, and `tauri-runtime-wry`'s
`send_user_message` running the message *synchronously* when it is already on the
main thread, so the check and the AppKit call really are the same turn. That
reading was right. The conclusion drawn from it — a path nobody had read, or a
second abort on that screen — was the wrong pair of options, because **there was
no abort at all.** What the reporter was seeing is the entry below: a back
navigation onto the splash, which says `starting daemon…` and is therefore
indistinguishable from a dead daemon. #14 closed on `a3355e5`, in v2026.9.19.
`desktop/src/appkit_abort.rs` stays, and it is insurance rather than an open
investigation. An uncaught Objective-C exception aborts without unwinding, so the
Rust panic hook never runs and `orchd.log` simply stops — a crash that says
nothing is what made the first round take two passes over vendored source. The
handler cannot prevent the abort and does not try; it writes the exception's name,
reason and `callStackSymbols` into the log first, so the next one names itself.

## A pane with nothing on it says so in the middle, and a reconnecting one does not.
The pty badge is one pill in three states — `connecting…`, `starting…`,
`reconnecting…` — and where it sits is the difference between an answer and a
decoration. It lived in the top right corner, which is not where anybody looks at
a blank pane; the first two states are centred now, the same place `.connbar`
puts the same pill for the same kind of news.

**A reconnect keeps the corner, and that is the rule rather than an exception.**
That pane is full of the scrollback you are trying to read, so a pill over the
middle of it would take away the thing it is talking about. `setBadge` decides,
because the state is the only thing that knows which of the two it is.

Gating it took two assertions and neither is enough alone: which state a pane is
in during `page-check` depends on what its socket did a moment before, so the
first can only ever prove one branch. It asserts the *contract* —
centred exactly when the text is not "reconnecting", which fails if a change
centres everything — and the second applies the class by hand and measures the
box, which is what proves the rule does what it is named for. `tools/e2e/term.mjs`
holds the reconnect side against a real dropped socket.

## `window.confirm`, `window.prompt` and `window.alert` do nothing in this app on macOS.
WKWebView shows a script dialog only if the host implements the
matching `WKUIDelegate` method, and wry implements exactly three — the file-open
panel, media-capture permission and `window.open`. None of the dialogs. So
`confirm()` returns **false**, `prompt()` returns **null**, `alert()` is a
no-op, and eight guarded actions silently did nothing on a Mac: two naming
flows took the cancel branch, and six destructive guards refused. WebKitGTK
ships default dialogs, which is why Linux never showed it. `core.js` draws its
own (`confirmBox`, `promptBox`) and they are async — the callers had to become
`async` with them. **Never reach for the native three again.** Two properties of
the replacement worth knowing: the same question asked while it is still open
returns the promise already outstanding, because one of these guards is reached
from `render` and a refusing guard would otherwise re-ask every frame; and it is
first in the `Esc` chain, since a confirm over an overlay must not close the
overlay underneath it.

## A socket may freeze which checkout it serves, never where that checkout is.
`app.js`'s `connect` learned this once: a checkout's daemon can die and start again
at the same path, and the new process **binds a fresh port and mints a fresh
token** — so a retry built from the row captured when the socket opened dials a
port nothing is listening on, every backoff, for the life of the page. It re-reads
`CHECKOUTS` by path now.
**`term.js` was missed, and the pty socket had the same defect** with the same
symptom: the pane said `reconnecting…` for ever while the rail drew that checkout
as live, and only clicking a different session healed it — because that opens a
fresh entry with the current row. Its comment even defended the freeze, and the
first half of that defence is right: freezing *which* checkout is what stops a
reconnect re-aiming at whichever checkout you were looking at when the socket
blipped. Freezing the **address** is the part that is wrong, and the two were one
object. `address(entry)` splits them — identity from `entry.checkout.path`, port
and token from `CHECKOUTS` at the moment of the dial.
**Found by recording a GIF**, which is the part worth keeping: `mise run demo --
--revive` kills a checkout's daemon and waits for the board to come back, and no
test had ever done that. `tests/host_and_child.rs` drives the protocol between two
processes and never the page; `mise run app-check` restarts a session, not a
daemon. The proof is a probe rather than a screenshot — after the kill the socket
URL carried the new token while `entry.checkout` still held the old one, and
`readyState` was 1.
One trap inside the trap: `#connbar` is in `index.html` permanently, `hidden`, with
`reconnecting…` as its text. `document.body.textContent` reads hidden nodes, so
"has the page stopped reconnecting?" asked that way is false before anything has
been killed. Ask the element for its `hidden` attribute.
**It is two gates now, and the second one nearly missed.** `mise run term-e2e`
step 4 moves the address under a live pane — `setCheckouts` with a decoy token,
which is the one writer the host's own push calls — and asserts the reconnect
dials the *decoy*, then that it heals when the real address comes back. Reverting
`address()` fails it by name. The ESLint rule beside it denies reading `token`,
`port`, `wsBase` or `base` off a captured `.checkout`, at **zero sites today**;
its first form only matched `x.checkout.token` and the real defect was
`const { wsBase, token } = entry.checkout` — an ObjectPattern, which that selector
does not see, so the revert linted clean. Both forms are denied now, and the check
that says so is reverting the fix and watching each gate fail.
**A moved checkout keeps its terminals.** `connectHost` used to close them when the
port changed, from before a terminal looked its address up, and nothing opened one
again: the selection had not moved, so the pane stayed black until you clicked away
and back. Step 5 of `term-e2e` kills a real child under an open pane. Its sandbox
holds the configured port, because a child back on the same one hides the bug.
**And its selection.** The new daemon resumes one session at a time and shows the rest
as archived, which the page read as an ending and moved you to another. `returning`
holds the one you were in while the snapshot says `resuming`. A resume that fails keeps
that flag up, so its pane says `reconnecting…` until you pick another.

## HTML5 drag-and-drop and the native drag destination cannot both be live on one webview.
The rail reorders by `draggable` rows and `dataTransfer` (`web/js/rail.js`), and
on macOS the drop never arrived: the ghost followed the pointer and the release
did nothing. Not the rail's code — wry registers an `NSDraggingDestination` on the
webview whenever tauri's drag-drop handler is left on, and it answers
`draggingEntered` and `draggingUpdated` before the page does, so `dragover` and
`drop` never reach JS. `dragstart` still fires, because that half is page-side,
which is why the gesture *looks* alive.
**The tell was the cursor.** `effectAllowed = 'move'` with a `dragover` that
prevents default draws a plain move cursor and no badge. The green copy badge on
screen is `NSDragOperationCopy`, which is what that destination returns — so
something other than the page was answering. That is what named the mechanism from
a recording, without a Mac.
`build_window` calls `disable_drag_drop_handler()` (#19), and there is no
configuration in which both work. **A file drop is the page's now, as an HTML5
drop** (`app.js`), and that is the only shape that keeps the rail's drag alive.
With the native handler off, a file nobody took was the webview's, and its
default was to navigate to it: the app vanished behind an image until a restart.
So every file drag is prevented on the window, and one on a session's terminal
types its path there. The path comes from `text/uri-list` where the drop carries
one; a Mac webview hands over the bytes alone, which `POST /api/session/drop`
saves to the session's scratchpad, the one folder outside the workspace the agent
may read without asking.
**No gate, and this is the measured refusal rather than a shrug.** Observing it
needs a native drag gesture on a real macOS webview, which is the one thing
`mise run app-check` established a runner cannot drive — the entry in
`docs/traps/macos.md` has those measurements. A source-level grep for the call
would assert the fix is spelled, not that the drop lands, and the failure it
guards is already loud: the rail simply stops reordering.
**Linux takes file drops natively, but not through wry.** WebKitGTK handed the
page a file manager's PDF with neither the path nor the bytes, so the HTML5 drop
typed nothing. wry's own GTK handler took no file drop either on WebKitGTK 2.52:
it only counts a drag whose GTK target id is 2, and that id is WebKitGTK's
private numbering. So it stays disabled everywhere, and `wire_file_drops` hangs
on the webview widget's `drag-data-received` and `drag-drop` itself. It takes a
drop only when that same drag carried file URIs, and returns `false` for
everything else, so the rail's own drags still go to WebKit. `hand_drop` evals
`window.orchDrop` with the paths; the page types them into the session the last
`dragover` was on.

## The splash is replaced, never pushed, and `Backspace` is refused outside a text field.
Two halves of one defect (#14), and they are separate because only one of them can
be proven from Linux.
**It was chased as an AppKit abort for five days first**, and the entry above
carries what that cost: two guards shipped against a crash that was not happening,
then a fortnight of reading vendored source when the reporter said it still
occurred. **What separated the two was free the whole time** — a crash takes the
process, so the pid changes and `orchd.log` stops mid-line. Neither happened. The
report that closed this led with exactly that: the daemon ran 29 minutes across
the event on one pid, with `reconciled 14 workspace(s)` logged two seconds before
and ordinary git timings after. Check the pid and the log before the symptom: a
window that looks dead is not a dead daemon until those say so.
The window opens on a `data:` URL splash and `boot_daemon` used to `navigate` to
the board, which is an ordinary load — so the board went **on top of** the splash
and the splash became the back item. One back navigation then landed on a static
page reading `starting daemon…`, with no forward item and a reload that reloads
the splash. Terminal, and **reported as a daemon crash**: the daemon was up and
serving its port the whole time, and from the window the two are identical.
`location.replace` overwrites the entry instead, so there is nothing to go back to.
**That entry is WKWebView's and only WKWebView's.** Measured here with a probe
build: on WebKitGTK `history.length` is already 1 with the old `navigate`, and
`history.back()` on the board does nothing. So Linux can neither reproduce the bug
nor prove the fix, and the reporter's machine is the only gate that half will ever
have. What *is* verified here is that a `data:` document may replace itself with
`http://127.0.0.1` at all — the one step that could have failed outright.
**So the trigger is removed as well as the destination**, and that half is gated.
`keymap` refuses a bare `Backspace` unless the event target is a text field, first
in the chain because it is a refusal rather than a binding. The guard is a
`closest` over `textarea, input, [contenteditable]` rather than `typingElsewhere`,
because xterm's helper textarea **is** a textarea and a terminal that cannot
delete a character would be a worse bug than the one being fixed.
Three lines in `mise run page-check` hold it, and they were **checked against
deliberate breakage in both directions**: dropping the branch fails
`Backspace outside a text field is refused`, and dropping the `closest` guard fails
the other two, including the one asserted on the real `.xterm-helper-textarea`.
The question is asked as `dispatchEvent`'s return value, not with a second
listener — the app's own handler calls `stopPropagation` on a key it took, so a
probe listening after it would never run and the gate would pass by never firing.
`HANDOFF_REPLACE_GRACE` is the other half of the Rust side: a hand-off that
silently does not happen is a window stuck on the splash for ever, which is worse
than the entry being removed, so the scheme is re-read after four seconds and
`navigate` is still there as the answer.

## The editable buffer is `web/js/editor.js`, and it writes to the workspace it read from.
It was the diff's right-hand pane and read `diffState` directly — which workspace,
which path, which base — so the search viewer could not open it without pretending
to be a diff. `web/js/editor.js` takes a `host` instead: where to mount, which
file, and whether there is a base revision to sit beside. The diff passes one; the
search viewer passes `null`, because a result is usually a file nobody changed and
there is nothing to compare it to.

**The move corrected a real defect, and it is the kind that comes back.** The load
asked about `diffState.ws` — pinned when the overlay opened — and the save posted
`currentWorkspaceId()`, which follows the *selection* and answers `main` when
nothing is selected. Two workspaces for one file, and the write is the half that
lands on disk. `syncDiffToSession` closed the diff on a switch, which is what kept
it from biting; nothing enforced it. One `host` holds the workspace now, so a
write can only ever reach the tree the read came from. Reach for
`currentWorkspaceId()` in a writer and this is the bug you are rebuilding.

`mise run page-check` holds both shapes, because the risk in lifting it was the
half that already worked: the diff's editor still draws its base pane, the search
viewer's still does not, and a save from the search viewer is asserted by reading
the file back off disk.

## A modifier-click is a guess, so it may only jump when there is exactly one answer.
`crates/orchd-repo/src/symbols.rs` builds a regular expression out of the shapes a
definition is written in — `fn NAME`, `class NAME`, `func (r *T) NAME` — and runs
it through the search engine. There is no type information anywhere in it.

**What makes a heuristic usable is the branch, not the accuracy.** One hit is a
jump; two or more is a list you pick from; none falls back to an ordinary search
for the word, which is what you wanted anyway. A jump on the *first* of several is
the version to refuse: a trait with five `impl`s would send you somewhere
plausible and wrong, and being quietly wrong is worse than not answering.
`mise run page-check` drives both branches, and returning one hit out of several
fails it.

Three smaller rules hold it up. The language comes from the **clicked file's**
extension, because a symbol has none of its own — asking about a Python `def` in
a `.rs` file finds nothing, which is correct. Case is exact here and ignored
everywhere else unless asked for (`Query::exact_case`): a typed query wants `run_blocking` to find
`RUN_BLOCKING`, a jump must not move on it. And the word is rejected before it
becomes a pattern unless it is an identifier, because the page sends whatever was
under the pointer and that is punctuation as often as a name.

**The table is in Rust so it can have a test per language**; the same table in the
page would have had none. The affordance stops at the cursor for a reason too:
underlining the word under the pointer would need a span per word, which is the
DOM cost the viewer's banding exists to avoid.

**Not a language server, deliberately.** One process per language per workspace, a
JSON-RPC client, minutes of indexing and rust-analyzer's memory on every worktree,
against the rule that a default may only depend on what the daemon already needs.
Revisit if the guessing proves annoying.


## A closed pty socket says nothing, so the daemon now says why it closed.
`term.js` reconnects a dropped pty socket with backoff, and that is not optional:
a socket that closed and stayed closed sent every keystroke into a false branch
while the cursor kept blinking on xterm's own buffer (#7). But a socket the
*process* closed looks exactly the same from a browser — so typing `exit` in a
drawer shell left the pane retrying for the life of the page, every attempt
against a pty the daemon had already reaped (#32).

The daemon is the only side that can tell them apart, and it already did: `ws.rs`
computes `reason` for its detach line, and now sends `PTY_EXITED` — a close code
in the 4000-4999 application range — before it breaks. Every standard code
describes the *connection*; the page's question is whether there is still a
process to reattach to, which is not a connection fact. `term.js` stops its
backoff on that one code and keeps retrying on all the others, so a blip, a sleep
and a daemon restart still heal themselves.

**The scrollback stays and the pane says `exited`.** A dead pane is not an empty
one: the last thing a process printed is usually why you are looking at it, and
the drawer keeps the tab with its exit code beside it. That put a second state
into the badge rule — the pill is centred only when there is nothing underneath
it, and `exited` is the other case with text under it.

Two gates, because the number lives on both sides.
`tools/e2e/flows/22-drawer-processes.mjs` drives a real shell to `exit` over a
real socket and asserts the code, and it fails when the close frame is taken out.
`mise run page-check` asserts the page still carries the same constant, which the
flow cannot see. **What neither holds is the badge itself**: driving it needs a
pane attached at the moment its pty dies, and by the end of a run the board has
moved on — every attempt read whichever pane the drawer or the centre pane had
fallen back to. That is left to the two halves above, deliberately.

## A press that rebuilds its own row delivers no `mousedown` in WebKit.
The context menu is dismissed by a captured listener on `document`, and for the
life of that listener the event was `mousedown` alone. It worked everywhere but
the one place the menu is opened most: a session row in the rail (#39). Open a
menu on one session, click another, and the menu stayed up over the pane while
the click selected the other session.

The row is what makes it different. A session row picks on `pointerdown` rather
than on `click`, because selecting rebuilds the rail and a click whose press and
release land on different nodes is never dispatched — the entry above on
`picked` is that story. So the pick runs `renderRail` synchronously inside the
`pointerdown` handler, and the node the press landed on is detached before the
compatibility `mousedown` is sent.

**Measured, because the two engines disagree.** A page with one button that
replaces itself on `pointerdown`, clicked once, with both events logged on
`document` in the capture phase:

    chromium  [ 'pointerdown', 'mousedown' ]
    webkit    [ 'pointerdown' ]

Chrome re-targets the compatibility event onto the replacement and the document
sees it. WebKit dispatches it to the detached node, where no listener on
`document` is in the path. The app is WebKitGTK and WKWebView, so the app had
the fault and every gate here — all of them Chrome — had the pass.

`core.js` listens for both events now. `pointerdown` runs first and cannot be
outrun that way; `mousedown` stays for a press that arrives without one.

**The gate is in `mise run page-check`, and it dispatches a bare `pointerdown`.**
A real click there passes either way, because page-check drives Chrome — so the
line would hold nothing. Dispatching the press the page must actually listen for
is what gives it power: it fails when the `pointerdown` listener is taken out.
