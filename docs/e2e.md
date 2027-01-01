# The end-to-end flows

`mise run e2e` drives the flows a person actually presses buttons for, against a
real daemon, offline and deterministically. Twenty-four of them, one file each
under `tools/e2e/flows/`, about a minute for the lot.

**The host is not one of them, deliberately.** `25-host.mjs` was written here as
the specification for multi-checkout hosting and held `pending` until the host
existed; it now lives as `tests/host_checkouts.rs`. The reason it moved rather than
grew a harness: this suite exists to put a fake `claude` on PATH, and **the host
owns no sessions**. Everything it asserts is one process pair speaking HTTP, which
an integration test already drives — so a headless host here would have been
machinery with nothing of its own to test.

It exists because of what unit tests kept missing. Two bugs found by hand-driving
a daemon in one afternoon — a resume that skipped its branch check because the
path happened to exist, and a swap that reported total failure after the branches
had already moved — were both fully covered by green unit tests. The state machine
is driven by hooks arriving over HTTP against a real git repository; a test that
does not involve either cannot see that class of fault.

## What is real, and what is not

Real: the daemon binary, its HTTP API, the hook wiring, `sessions.json`, git —
actual worktrees, actual branch moves, actual `stash create` carries, actual
locks.

Substituted, all three by PATH shim:

- **`claude`** → `tools/e2e/fake-claude.mjs`. The daemon spawns its agent as
  `CommandBuilder::new("claude")`, a PATH lookup, so this needs no product change.
  It honours only what the daemon reads: the argv contract (`--session-id`,
  `--resume`, `--fork-session`, `--worktree`), the hooks **as written in the
  settings file the daemon produced**, a transcript at Claude Code's own path, and
  staying alive on the pty until killed.
- **`curl`** → `tools/e2e/fake-curl.mjs`, and *only* for a flow that asks for a
  repo. `forge::github::graphql` is the daemon's read route out, and it goes through
  `curl`. The shim answers `api.github.com` from a JSON file in the sandbox and
  execs the real `curl` for everything else — which it must, because the
  `SessionStart` hook is also a `curl`. Three documents reach it: the poll
  (`search(query:)`), the review overlay's thread fetch (the only one selecting
  `headRefOid`), and the poll's own paging, which selects neither.
- **`gh`** → `tools/e2e/fake-gh.mjs`, installed under the same condition. GitHub's
  *write* side never touches `curl`: `forge::github_write` shells `gh` from the main
  checkout, so a sandbox with canned PRs and the machine's real `gh` would reach the
  network on its first reply. It asserts nothing — it appends each call's argv and
  stdin body to `gh.jsonl`, which `t.ghCalls()` reads, so a flow checks the REST path
  and the bytes that left rather than a seam above them.

Reading the hooks out of the settings file rather than hardcoding them is the part
worth keeping: change `hooks::write_settings` and these flows change with it,
instead of quietly testing a contract that no longer exists.

## The sandbox

Three relocations, each load-bearing (`tools/e2e/harness.mjs`):

- `ORCHD_CONFIG_DIR` moves every piece of durable state, so a flow's daemon does
  not fight the real one and the one-daemon lock is per-sandbox.
- `HOME` moves too. Normally that is the wrong thing to do — the real `claude`
  reads its credentials from there — but with a fake agent there is nothing to
  lose, and it keeps transcripts out of your `~/.claude/projects`.
- `PATH` is prefixed with the shim directory.

Each flow gets its own sandbox, its own port (asked of the kernel, not guessed)
and its own daemon. They run one at a time on purpose: the point is a readable
failure, and several daemons racing for CPU makes the timeouts the flaky part. A
failing flow keeps its sandbox and prints the path — the daemon log and the git
state in it are the whole account of what happened. An interrupted run deletes its
sandbox, unless `--keep`.

`core.fsmonitor` is off in the sandbox's repo, and `finish` fails a flow that leaves a
`git fsmonitor--daemon` watching a tree in its own sandbox. It looks nowhere else.

## Writing one

A flow is a module exporting `run(sandbox)`, optionally `name` and `options`:

```js
export const name = 'open a worktree (daemon-cut)'
export const options = { delegated: true, turns: 0 }

export async function run(t) {
  const { session } = await t.api('POST', '/api/worktree', { name: 'invoice' })
  await t.settled(session)
  // …
}
```

`options` picks the sandbox: `delegated` puts worktrees under
`.claude/worktrees`, Claude Code's own layout, which the daemon cuts like any
other now — so what it changes is the path; `turns` is how many turns the agent
takes unprompted, and `0` is the session that was never typed into — the one fork
and resume refuse. `repo` turns GitHub on and installs both GitHub shims. `autoResume`
brings live sessions back across `t.restart()`. `processes` declares
`main_processes`, which is empty everywhere else so that a flow with no interest in
the drawer has no process to reason about.

**`node tools/e2e/deflake.mjs` runs every flow N times in a row**, one flow at a
time, and names the ones that did not pass every time. A measurement rather than a
gate — it takes tens of minutes — so it is a `mise` task and a dispatch-only
workflow (`deflake.yml`) rather than anything `check.yml` runs. Use it after
touching the harness, after adding a flow, or when a run has failed once and nobody
can say whether that meant anything. `docs/traps/gates.md` has the bar it exists to
check: seven consecutive clean runs before the flows were allowed to gate at all.

`t.restart()` stops the daemon and brings it back on the same state. It is the only
way to reach the durable half — `restore`, `prune_ghosts`, `auto_resume`,
`first_per_workspace` — and the only honest test of `Session::resumable()`, which is
computed during `restore` from fields that exist only on the record.

**Wait, never sleep.** `t.settled(id)` and `until(...)` exist because a POST
returning is not the same as the state having changed: hooks arrive over HTTP
afterwards. Two of the three flakes found while writing these were a read taken
one step too early — including `occupant` being read before `claim_main` had run
at the far end of a relocation.

`t.settled` waits for `your_turn`, not `working`, deliberately: a session mid-turn
is the one thing a swap refuses, so a looser wait makes a flow race its own setup.
It also refuses `your_turn`/`ready` while the agent still has turns to take:
`SessionStart` parks a fresh session there before its first prompt, and taking
that for settled once failed five flows at once — a swap refused an agent
"mid-turn", a kill landed "before its first turn" and the daemon forgot the
session, and `has_transcript` read false. Only a turnless agent (`turns: 0`)
settles at `ready`.

## What it does not cover

- **The SPA.** These flows open no page. `mise run check-web` and `mise run shot`
  are that side — and `mise run term-e2e` is the one exception: it reuses this
  sandbox but opens a browser on a session's pane to drive the terminal (attach,
  the pty echo round-trip, a dropped socket reconnecting, and input banked while it
  is down). It needs Chrome, which is why it is a separate task rather than a flow
  here. See `tools/e2e/term.mjs`.
- **A real relay.** `mise run relay-check` uses this sandbox too: it pairs a phone with the
  host, and then the phone's app in Chrome, over the published `happy-server-self-host`, which is 400 packages to install, so it
  is not in CI. What CI has is a small relay in `crates/orchd-serve/src/relay/tests.rs`.
- **The phone's app.** `mise run phone-check` drives it against a desktop that
  `tools/e2e/phone.mjs` plays, in Chrome and with `-- --webkit` in the engine of iOS.
- **What a fix run does.** The rebase, the force-push, `fix_pr::settle` — the fake
  agent takes turns and never touches git or the forge. Only the *start* of fix-pr
  is covered: the guards, the worktree, the automation record.
- **A real round trip to GitHub.** `mise run fixture` is that, and it needs
  credentials. These flows are the offline half — what they pin is the request the
  daemon *built*, not what GitHub does with it.
- **A real agent running the review skill.** Flow 15 starts `handle-review` in a
  pane, but the fake agent does not read the skill; it posts through its own `gh`,
  which the daemon never sees.
- **`claude --resume` semantics.** The fake agent replays a transcript; it does not
  prove Claude Code resolves a conversation by id wherever the file sits. That was
  measured separately against 2.1.240.
- **A real agent's timing.** The fake agent awaits its hooks, so `Stop` never
  overtakes `UserPromptSubmit`. Production tolerates that overtake; these flows do
  not exercise it.
