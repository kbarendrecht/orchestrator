# macOS, and the tooling around the build

Every entry here cost something. `CLAUDE.md` indexes them by their first
line; this file is the rest — what happened, what was measured, and why the
code is the shape it is.

## The app's modifier is ⌘ on macOS and Ctrl elsewhere
(`core.appMod`, from the
`__ORCH_PLATFORM__` the daemon substitutes into the page — told, not sniffed).
Worth knowing why rather than just that: on a Mac ⌘ never reaches the pty, so the
Ctrl-shadows-the-terminal trade-off the layer contract agonises over is
Linux-only. Two exceptions, both deliberate: session switching is `Ctrl+Tab`
everywhere because ⌘Tab is the macOS app switcher and never arrives, and the
legend's rows carry `MOD` placeholders resolved at boot — including in the
descriptions, not just the chords, which is a bug that shipped once.

## The config dir has a space in it on macOS
, and anything from it that reaches
a shell must be quoted. `config_dir` is `~/Library/Application Support/orchd`
there and `~/.config/orchd` elsewhere. The push guard's hook is a shell string
(`type: "command"` — that is how `SessionStart` gets a pipe and `|| true`), so an
unquoted path splits at the space and the hook runs nothing: the guard fails
open and silently stops existing. Use `hooks::sh_quote`. Prompt-file paths are
fine — they go into prose the agent reads, not a shell.

## A fresh checkout the daemon points at needs Claude Code's workspace trust accepted once.
Until then `claude --worktree` refuses ("Workspace trust not
yet accepted") and the spawned session exits instantly, leaving a workspace
record for a worktree that was never created. Accept it in the dialog or set
`hasTrustDialogAccepted` for that dir in `~/.claude.json`. The monorepo hides
this by having been trusted long ago; `docs/fixture-pr.md` has it.

## `claude --worktree` leaves a lock the daemon must clear at teardown.
Every
worktree it cuts is `git worktree lock`ed, and the lock outlives the session the
daemon kills — so a plain `git worktree remove` refuses it forever.
`git::worktree_remove` clears a lock whose owning pid is dead and retries, still
never `--force` and never a filesystem delete (preflight already proved the tree
clean, so a stale lock is the only thing left to trip on). Do not "simplify" the
retry away.

## `POST /api/pr/:n/fix-pr` starts a run immediately.
No confirmation: the
guard table refuses on authorship — *can you push to the head repo*, read from
`headRepository.viewerPermission`, not whose name is on it — a run already going,
a busy branch and the concurrency cap, and *nothing else*. "The PR looks fine" is not a refusal,
because a run is also how a PR that has fallen behind gets rebased. Easy to fire
by accident while poking at the API.

## Pushes are guarded, by two halves that must agree.
`crates/orchd-base/src/guard.rs` holds the rules and its module doc says what it
is and is not — a **mistake-catcher, not a control**, Bash only, so `gh` or a
script the agent writes goes around it. Do not write docs that claim otherwise;
the README did, and that is the kind of sentence that earns misplaced trust.
Three rules: no lease-less force push, no push that writes the base branch (from
`upstream_ref`, never a list of likely names, and only while `protect_base` is on)
or removes branches, and no git that changes main or another managed worktree.
**The base-branch push is a question in Claude Code, not a refusal**: its hook
carries `--ask-base`, and `orch guard push` then answers `permissionDecision:
"ask"`, which is Claude Code's own permission prompt. Codex's hook does not
carry it, because Codex trusts a hook by the hash of its command and an answer
it did not honour would let the push through unasked; there it is still refused. **Rebase, never `git merge`, is *this*
repo's convention** for its own branches,
not a rule the guard or the skills impose: `fix-pr` reads each repo's
own convention and merge the base in where that repo does.
**The two halves.** `orch guard push` runs them as a `PreToolUse` hook on the
agent's Bash, and `git::push_with_lease` re-states the base-branch rule because
a *daemon* push never passes through a hook. The hook cannot name two facts per
session, since one settings file serves them all: `--main` is baked in, and the
tree is read from the payload's own cwd. Its one exemption is the session's own
git dir, since a worktree's real one lives under the *main* checkout.
**And it is a question, not a wall.** The refusal names `orch outside <path>`,
which raises an *ordinary* `Interaction` — the same field, the same box, the
same `/ask/:id/wait` the agent already polls — and a yes appends that folder to
`Session::outside_grants`. **A yes is one folder, not the session**: it was a
`bool`, so the first grant let the session reach every checkout for the rest of
the conversation, and the question that named a folder had answered about all of
them. Two more things are deliberate: the grant keys on the **ask id**, because
an agent writes its own option values through `orch ask` and would otherwise be
asking itself; and it is **not** on `SessionRecord`, so a restart asks again
rather than assuming.
`tools/e2e/flows/14-outside-grant.mjs` drives the whole path. **`mise run e2e`
builds `orch` as well as `orchd`**, and did not: that flow runs `orch guard push`
directly, so a change to the guard's own half was measured against whatever
binary was on disk, and it read as the grant refusing every command it had just
allowed.

## A macOS runner can open the window, and it still cannot be clicked by name.
Measured rather than reasoned about, in a throwaway `workflow_dispatch` workflow
that has since been deleted — its findings are the whole of what it was for.

**The window opens and WKWebView renders.** GitHub's macOS images carry an active
Aqua session with Screen Recording pre-granted to the runner's shell, so the app
launches and `screencapture` proves it: a real frame, the menu bar reading
`Orchestrator`, the overlay traffic lights and the first-run screen fully painted.
The bundled binary opened its window in **128ms**; the bare tarball binary did the
same but with the menu bar reading `orchestrator-desktop`, because outside a bundle
there is no product name.

**`open` works, and #10329 does not reproduce.** The app is unsigned by choice, and
[actions/runner-images#10329](https://github.com/actions/runner-images/issues/10329)
reports an ad-hoc-signed app hanging on launch on macos-14 arm64 with no confirmed
fix. It does not happen here: `open "$PWD/$APP"` returned 0 and the app ran. The
first attempt *did* fail, and that was the experiment's own bug — `open -a` takes an
application **name** and hands a relative path to that same lookup, so it reported
"Unable to find application named target/release/…" and proved nothing. A probe that
fails for its own reasons reads exactly like the thing it was looking for.

**Accessibility is granted; the web content is still invisible.** `AXIsProcessTrusted`
is true on a runner, and System Events reads the window's frame straight out of the
tree (`Orchestrator, 700, 25, 1728, 970`) — which is the permission synthetic input
needs. But `entire contents of front window` is **empty**: WebKit builds the DOM's
accessibility tree lazily, exactly as Chrome, Firefox and Electron do. The switch
assistive technology throws is `AXManualAccessibility`, set from outside on another
process, and **wry does not implement it**: `AXManualAccessibility` answers `-25205`
(`attributeUnsupported`) and `AXEnhancedUserInterface` answers `-25208`
(`notImplemented`). Electron implements both, which is why the trick is documented
for it and does not carry over. So a click *by element name* is not available without
changing the app.

**A coordinate click drives the whole stack.** With Accessibility granted, `click at
{x, y}` reaches the webview: clicking `Choose a folder…` opened a real
`NSOpenPanel` titled "Choose the main checkout" — synthetic input → WKWebView → the
page's JS → Rust → `tauri-plugin-dialog`. It works, and it is a *coordinate*: a
layout change moves the target and the failure reads as "the click did nothing",
which is the same argument `page-check` already makes against pixel baselines.

**Which is why `tools/app-check.mjs` drives the API instead.** What clicking would
add is the window chrome and the native dialogs, and neither is what #16 or #17
broke. The remaining route to clicking by name is `tauri-plugin-wdio-webdriver`,
which embeds a W3C WebDriver server in the app — debug-build only, and it needs the
capabilities entry `main.rs` deliberately refuses ("this crate exposes no IPC
surface at all"), so it would drive a binary that is not the one that ships.

## A `rust-toolchain.toml` is a no-op here, and silently.
`mise env` exports
`RUSTUP_TOOLCHAIN=stable`, and that variable **outranks** the file in rustup's
precedence — so a pin written there is ignored on any machine with mise active
(which is every developer's) and honoured in CI, which has no mise. That is the
opposite of what a pin is for: it manufactures an invisible divergence instead of
removing one. Measured, not assumed — `rustup show` reports "overridden by
environment variable RUSTUP_TOOLCHAIN", and dropping the variable made rustup
start downloading the pinned toolchain.
So the Rust version is pinned **in the workflows** (`dtolnay/rust-toolchain@<v>`,
the same string in `check.yml` and `release.yml`, bumped together) and local stays
on mise's `rust = "latest"`. The drift that leaves runs the harmless way round: a
developer on a newer rustc meets a new clippy lint *before* CI does, rather than
CI failing on a commit that touched no Rust. Collapsing it to one source of truth
means provisioning Rust through mise in CI too.

## A spawned `sysctl` answers for the child, not for this process.
`sysctl.proc_translated` is a **per-process** sysctl, and the translation check
reads it by spawning `sysctl` — so the answer is the *child's*. That is the right
measurement and it had the wrong conclusion bolted to it: "a translated child" was
reported as "this app is running under Rosetta", and the remedy offered was Finder
▸ Get Info ▸ uncheck "Open using Rosetta".
Issue #18 is the case that separates them. All three binaries were arm64, `file`
said so, and `git` still failed with `unable to load libxcrun … need 'x86_64'`. An
arm64-only binary cannot be translated, so the app was native and the processes it
started were not: the x86_64 preference came from whatever launched it. The
reporter was sent to an app bundle that does not exist — it was a mise install,
three binaries under `~/.local/share/mise`.
The spawn stays, because the child is the process class that actually fails; what
was missing is `std::env::consts::ARCH`, which is the half a spawned `sysctl`
cannot report. `aarch64` with a translated child is `Translation::Children`;
`x86_64` with one is `Translation::App`.
**The remedy on the `Children` arm was wrong, and a test held it in place.** It
said the x86_64 preference was inherited from whatever launched the app and told
people to use `arch -arm64` — a guess, written as though it were the finding. The
reporter's launch record disproved it: the launching application was itself arm64,
and the preference came from our own bundle. See the entry below. The remedy is to
rewrite the bundle, and the test now refuses the old string by name.
**The wording is the deliverable, so the wording is what is asserted.** The defect
was never in the detection. `translation_warning` is its own function for no
reason other than that a sentence no test reads is a sentence that can say
anything.

## A shell-script `CFBundleExecutable` has no architecture, so the plist must declare one.
`--install-desktop-entry` writes `/bin/sh` as the bundle's executable — on purpose,
and the reasons are good: a copy goes stale at the next `mise up`, a symlink out of
a bundle is what code-signing rejects, and the binary should stay where its
installer put it. The cost was invisible and total.
**LaunchServices reads the architecture off the `CFBundleExecutable` Mach-O, and a
script is not one.** With no `LSArchitecturePriority` in `Info.plist` it built
`BinaryOrderPreference = {x86_64, arm64}`; `/bin/sh` is universal, so the app ran
**translated**, and every process it started inherited that. The symptom was
nowhere near the cause: `git` could not load `libxcrun`, and the daemon reported
that the checkout was not a git work tree.
This is #18, and it took a reporter reading `log show` on the machine to find —
the launch job, the two `CPUType` values in order, and `rosettaAnalyze` running
against `/bin/zsh` with our install as the responsible path. **Nothing in the app
can see it**: `sysctl.proc_translated` answers for the process that asks, the
binaries are all arm64, and `file` on every one of them says so.
`info_plist` declares `LSArchitecturePriority` now, and it names
`std::env::consts::ARCH` rather than a literal `arm64` — the bug reversed is just
as bad, and `--install-desktop-entry` runs on whatever machine installed the
binary rather than only on the one that released it.

**The script is gone, so the key is belt and braces rather than the only answer.**
The entry below is why: `CFBundleExecutable` is a copied Mach-O since #24, and
LaunchServices can read an architecture straight out of it. The key stays because
it is still true and costs nothing, and the CI step below still guards the
generator — but this bug cannot recur through the executable it was written for.
**The effect is reproducible on a macos-14 runner, and was measured.** A throwaway
`workflow_dispatch` probe — the same method as the entry above, deleted once it had
answered — built two bundles differing *only* in that key, each with a `/bin/sh`
script as its executable, and launched them through `open`:

| bundle | `sysctl.proc_translated` | `uname -m` |
|---|---|---|
| no `LSArchitecturePriority` | **1** | **x86_64** |
| `LSArchitecturePriority = arm64` | 0 | arm64 |

So the runner reproduces the bug exactly, which it can only do because **Rosetta is
installed there**: `oahd` is running and `arch -x86_64 /usr/bin/true` succeeds on
macos-14 (14.8.9). That was the open question — with no Rosetta an x86_64
preference cannot take effect, the bug would never appear on a runner, and a check
asserting its absence would guard nothing.
**So the step now asserts Rosetta first**, and fails without it. The measurement
above is macos-14's; GitHub retired that image on 2026-11-02, and the jobs moved
to macos-26. Its first run (`macos-26-arm64`, 2026-11-01) passed the assertion, so
Rosetta is installed there too, and the probe read `proc_translated = 0`. A runner
image is not a fact that stays true, and the step is what says so when it stops
being one.

The unit test `the_bundle_declares_the_architecture_its_binary_was_built_for`
asserts the key is present and names this build's own architecture, which is what
can be checked without a Mac. **The effect has its own gate now**, in `check.yml`
on the macOS runner: `--install-desktop-entry` writes the real bundle, its plist is paired
with a probe executable — LaunchServices reads the plist, and the executable is
`/bin/sh` either way, so the substitution changes nothing it looks at — and the
step fails unless `sysctl.proc_translated` comes back `0`. One `open`, no window,
and it is the assertion a unit test on generated text cannot make.

## A bundle the linker signed is not a signed bundle, and macOS refuses it as damaged.

`release.yml` built the `.dmg` with no signature at all, and the comment on the
macOS matrix leg said what that would cost: "Unsigned, so Gatekeeper asks the
first time." It does not ask. v2026.9.22 shipped a bundle macOS reports as
**damaged**, which is a refusal rather than a question, and the only way past it
was to re-sign the bundle by hand (#26).

The distinction the comment missed is that the binary is signed and the bundle is
not. arm64 cannot execute an unsigned Mach-O, so the linker writes an ad hoc
signature — `flags=0x20002(adhoc,linker-signed)` on `orchestrator-desktop`. That
covers the executable and nothing else. The bundle carries
`Resources/Orchestrator.icns`, so a strict check wants a `_CodeSignature`
directory of resource hashes, `Contents/` has none, and the verify fails:

```
$ codesign --verify --deep --strict Orchestrator.app
Orchestrator.app: code has no resources but signature indicates they must be present
```

`spctl --assess --type execute` fails the same way, and that is what the Finder
reports as damaged.

**The paid Developer ID was the reason given for signing nothing, and it answers a
different question.** An ad hoc bundle signature costs nothing, needs no secret and
no account, and is what moves this from "damaged" to the first-run warning the
comment had promised. Only notarization removes that warning. The two are separate
decisions, and conflating them is what left the release unopenable.

`"signingIdentity": "-"` in the `macOS` bundle block is the fix, so the bundler
signs `Orchestrator.app` before it packs the `.dmg` around it.

Two gates, because the key can be lost in two ways. `release.yml` runs the real
`codesign --verify --deep --strict` on the macOS runner, before the bundle is driven and
long before it is packed — that is the check the user's machine runs. And
`check-ship` asserts the key is declared at all, which is worth having separately
because it runs on Linux on every push rather than once per tag.

**The tarball is not affected, and that is why this was invisible.** `mise` and
`ubi` install three bare binaries, which carry their linker signatures and are
never assessed, so every machine that installs that way — including the one this
repo is developed on — sees nothing wrong.

**The release is Developer ID signed and notarized now, and the `-` stays.**
`signingIdentity: "-"` is what `bundle.yml` and a fork PR build with, since
neither has the secrets. `release.yml` overrides it with `APPLE_SIGNING_IDENTITY`,
and the bundler notarizes and staples the `.app` when the App Store Connect API
key is in its env. Three things it does not do, each read in the bundler's source
at `@tauri-apps/cli-v2.11.4`, and each a step of its own in the workflow:

- **It does not sign what `bundle.macOS.files` copies in.** It signs its own
  binary, `externalBin` sidecars and frameworks, then the `.app` without
  `--deep`. So `orchd` and `orch` kept the linker's ad hoc signature, which
  notarization refuses. They are signed with the hardened runtime before the
  bundler runs, and it copies them in as they are.
- **It deletes its keychain on the way out.** Given `APPLE_CERTIFICATE`, it imports
  into a keychain of its own and drops it when the `.app` is done. So the
  workflow imports the certificate once, into a keychain on the search list, and
  gives the bundler only the identity.
- **It does not notarize the dmg.** It signs it. Gatekeeper checks a downloaded
  dmg itself, so the dmg is submitted and stapled after the bundler, before the
  sums are taken.

`--verify --deep --strict` passes an ad hoc bundle too, so the gate also asks each
binary for its `Authority=Developer ID Application` and runs `spctl --assess`,
which is the question Gatekeeper asks. `verify` asks it again of the published
dmg. The secrets: `APPLE_CERTIFICATE` (the base64 `.p12`),
`APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_API_KEY` (the key
id), `APPLE_API_ISSUER` and `APPLE_API_KEY_P8` (the `.p8` itself).

## A process outside a bundle is a window macOS will not manage.

Rectangle moved and resized every window on the reporter's machine except this
one. Its chords reach the app through no keystroke at all: it holds the hotkey
itself and then sets the frontmost window's position and size over the
Accessibility API, so nothing the page does with a chord can be the cause — which
is what ruled out #20, where the diff overlay had claimed `ctrl`+arrow.

Two hypotheses were read off the source and both were wrong. The shell does not
re-apply its stored geometry: `remember_window` only *writes* `window.json`, and
`restore_state` runs once while the window is built. And a `maximized` record does
leave a zoomed `NSWindow` rather than one sized to the screen — tao takes
`ns_window.zoom` when the style mask carries `Resizable` and `Titled`, which this
window does — but un-maximizing first changed nothing.

**The cause was the launcher, and the second symptom is what names it.** A drag to
the top edge opened Mission Control instead of the macOS tiling preview. macOS was
not refusing a resize; it was not treating this as a manageable window at all. A
mise install ran through `~/Applications/Orchestrator.app`, whose
`CFBundleExecutable` was a four-line `sh` stub that `exec`d the binary out of the
mise install directory. A process started that way has no bundle and no bundle
identifier. The reporter settled it by swapping the `.dmg`'s bundle in, re-signed
ad hoc because the shipped one does not open (#26), and changing nothing else:
every chord worked and the tiling preview came back.

So `write_app_bundle` copies the binaries in. All three, because `daemon_binary`
resolves `orchd` beside `current_exe` and a session's `orch` the same way — a
bundle holding the app alone opens a window that can do nothing, which is #16
again by another route.

**The stub's reasons were good, and each one is paid for rather than dismissed.**
It cost no disk, and three copies do. It never went stale, and a copy would: the
marker at `Contents/Resources/source` records the install the copies came from,
and a stamp of the canonical directory plus each binary's length and mtime says
when they are behind. `canonicalize` is what makes `mise up` visible, because
mise installs each version beside the last and moves `latest` onto it. And it kept
mise the owner of the binary, which it still is — this only ever copies *from* the
install.

Three things the copy needs that the stub did not:

- **`packaged()` had to learn the difference.** It declined the refresh for
  anything under `/Contents/MacOS/`, which is now where an ordinary mise install
  starts. Left alone, every launch would have declined and the copies would have
  been pinned to whatever version wrote them, permanently. The marker is the
  discriminator, and a `.dmg` install has none.
- **The copy must not be written through.** `fs::copy` truncates in place, and the
  destination is the executable the person launched this process from. Write a
  neighbour and rename; the running process keeps its inode.
- **The old stub has to be removed, not written beside.** Every bundle written
  before this holds `MacOS/Orchestrator`, and `codesign` seals everything in that
  directory as code.

One behaviour genuinely changes, and it is the stub's last advantage: a launch
after `mise up` refreshes the copies and then goes on running the old ones,
because they are already mapped. The new version arrives at the launch after that.

**What is still a written rule.** Nothing on a Linux box can assert that a window
answers the Accessibility API, and `mise run app-check` drives the bare binary
rather than a bundle. The unit tests cover the file writing — the copies, the
marker, the rename, the stub's removal — and the thing they cannot reach is the
one the reporter measured by hand.

**The bundle outlives the install it was written for, and so does the Linux
entry.** Both carry the packages' id, and a later package install goes to its own
place rather than replacing them. A colleague who switched from mise to the cask
still had `~/Applications/Orchestrator.app` beside `/Applications`, with mise's
three versions under it. On Linux it is worse and deterministic: the user's
`.desktop` file outranks the `.deb`'s in `/usr/share/applications`. So
`refresh_launcher_entry` has two more answers. A cask, a `.dmg` or a `.deb` removes
the entry this app wrote when it is opened; an AppImage does not, because it has no
entry of its own and the old one may be the only way to start it. A mise or
tarball build stops writing its entry once `packages_present` finds a package, and
`machine::check` tells it there are two installs. **Only what `written_here` can
prove is ours goes**: the `source` marker, the pre-#24 stub's comment, or the
`.desktop` comment line. A `.dmg` dragged to `~/Applications` has the same name and
none of them. And never the bundle the process runs from, because that is what a
restart opens.


## An installer that exits 0 is not an upgrade, and for the app that was the only question asked.
`brew upgrade --cask` exits 0 when the tap is stale and it had nothing to do, and
`apt-get install --only-upgrade` does the same against stale package lists. The
apt plan already carried its `apt-get update` for exactly that reason; the brew
one did not, and Homebrew's auto-update is time-throttled — so the cask, which a
workflow publishes a minute or two after the release, was usually not there yet.

`run_upgrade` judged the app's outcome by the exit code alone. The comment saying
why was true and beside the point: this process's own version cannot change until
the restart, but the *installed* one can, and that is what a restart brings back.
So the bar reported success and offered a restart that came back on the same
build — reported twice, and read both times as "restart does not work" rather
than "the upgrade did nothing". The second report came with the answer in it:
*only a manual `brew upgrade --cask orchestrator` installed 2026.9.27.*

Two halves. `plan` refreshes first (`brew update && brew upgrade --cask …`), and
`run_upgrade` asks what a restart would actually start — `installed_version` runs
the installed `orchd --version`, which is the one thing every build answers and
touches no state. Running the binary rather than reading a package database is
deliberate: the question is what comes back when this process ends, and a build
macOS is holding in quarantine answers nothing, which `upgrade_landed` reports as
its own case rather than as success.

The decision is pure so the three answers have a test: the version moved, it did
not, and it could not be read.


## A restart the app does to itself is a different path from one a person does.
`app-check` closed the app and started it again, which is a person quitting. The
update bar's **Restart** is not that: it posts `/api/window/restart`, the shell
sets its flag and takes the window down, and `relaunch` spawns the binary
`stable_exe` resolves — with a handoff pair, so the successor waits for the process
being replaced to release the instance lock before taking it.

Nothing ran that path. `mise run e2e` has no window and no shell; the flows drive
the daemon's HTTP API, and this route is the *host's*. So a restart that spawned
the wrong binary, or one that started before the lock was free, would reach a user
as an app that does not come back — which is how it did reach one this week.

Stage 5 drives it, and the proof is the token rather than "does it serve": the
successor takes the same port, so a restart that answered from the same process
would pass a liveness check having done nothing. Every start mints its own token,
so a page carrying a different one was served by a different process. The
checkout's daemon pid is the second signal and the only pid file there is — the
host keeps none, which is worth knowing before writing a check that reads one.

**A Quit in the middle of one used to cancel it.** The successor starts once every
project has stopped, measured at 0.9 to 2.5 seconds with real sessions, and the
window is gone by then. A Quit that arrives in between goes through AppKit's
`terminate:`, which skips Tauri's `ExitRequested` and exits the process as soon as
`RunEvent::Exit` returns. It need not be a person: Vorssaint quits any app without a
window, 1.7 seconds in. `finish_restart` holds that Quit until the successor is
started. Stage 8 freezes the daemon, sends the Quit and expects the app back. The
system log names the sender of a Quit: `log show --info --predicate
'eventMessage CONTAINS "aevt,quit"'`.

Then the history, which is the half a restart loses quietly: `has_transcript`
rather than the row, because #17 came back with an empty rail and the records on
disk, and #33 came back with the records and not the flag that resumes them.

**Checked against deliberate breakage**: pointing `relaunch` at a path that does
not exist fails stage 5 with "timed out waiting for the app to come back on its
own", which is exactly the sentence the report used.

Two mechanics worth keeping. The successor is nobody's child but the app's, so
`stop()` cannot see it and nothing writes its pid down — it is closed through the
same `/api/window/close` the window's own ✕ posts, or it holds the sandbox's port
after the run. And locally the daemon resolves its agent through mise, which finds
a *real* `claude` rather than the stand-in: run it with mise off the PATH
(`PATH=~/.local/share/mise/shims:/usr/bin:/bin`) or stage 3 waits for a turn that
never comes. CI has no mise at all, which is why it never sees this.

## A permission prompt names the responsible process, so an agent is started as its own.
macOS asks for a protected folder on behalf of the **responsible process**, the
app at the top of the tree. The app starts the daemon and the daemon starts
`claude` in a pty, so a colleague's every prompt read "Orchestrator wants
access to …" for files the agent was reaching for. Terminal, iTerm2 and VS Code
have the same tree and answer it the same way: the child is spawned with
responsibility disclaimed (`responsibility_spawnattrs_setdisclaim`, in libSystem
since 10.14, in no public header) and becomes its own.

`portable-pty` starts a child with fork and exec, which cannot carry a spawn
attribute, so on macOS the agent's argv goes behind `orch exec-disclaimed --`
(`orchd::spawn::disclaimed`). `orch` then `posix_spawn`s the agent with
`POSIX_SPAWN_SETEXEC` and the disclaim set: the spawn *replaces* `orch`, so the
pty's child is still the agent under the same pid, and its signals, exit code
and kill land where they did. A disclaim that fails falls back to a plain exec
rather than a session that never starts. The agent is resolved before the
spawn, in `insert_and_spawn`, so a missing agent is refused in the old words and
`agent_exe` names the agent rather than `orch`.

**Only a Mac can say it took, and the runner does.** `app-check` finds the
stand-in agent by its session id and asks `orch responsible-pid <pid>`; the
answer must be the pid itself. **The cost:** a grant now belongs to the agent's
binary, so one given to Orchestrator does not carry over, and an agent whose
binary is not signed with a stable identity is asked again after each update.
Drawer shells and managed processes still start under the app.
