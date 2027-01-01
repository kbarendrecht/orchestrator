// The sandbox an end-to-end flow runs in: a real repo, a real daemon, a fake
// agent, and nothing shared with the machine it runs on.
//
// Three things make this safe to run anywhere, and each of them is load-bearing:
//
//   * `ORCHD_CONFIG_DIR` relocates every piece of durable state — config,
//     `sessions.json`, `automation.json`, the hook settings, the instance lock.
//     So a fixture daemon does not fight the real one, and the one-daemon lock is
//     per-sandbox rather than per-machine.
//   * `HOME` is relocated too, which is normally the wrong thing to do: the real
//     `claude` reads its credentials from there. With a fake agent there are no
//     credentials to lose, and it is what keeps transcripts out of the user's
//     `~/.claude/projects`.
//   * `PATH` is prefixed with a shim directory, which is how the fake agent takes
//     the place of `claude` without the daemon knowing.

import assert from 'node:assert/strict'
import { execFileSync, spawn, spawnSync } from 'node:child_process'
import fs from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const here = path.dirname(fileURLToPath(import.meta.url))
export const repoRoot = path.resolve(here, '../..')
const DAEMON = path.join(repoRoot, 'target/debug/orchd')

/** A port nobody is on, asked of the kernel rather than guessed, so flows can
 *  run beside each other and beside a real daemon. */
function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer()
    srv.once('error', reject)
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address()
      srv.close(() => resolve(port))
    })
  })
}

/** The environment with git's own variables stripped out.
 *
 *  Not defensive tidying — without it the suite cannot run inside a git hook at
 *  all. Git exports `GIT_INDEX_FILE=.git/index` to a hook, **relative**, so every
 *  git command these flows run from a sandbox resolves it against the sandbox
 *  instead, and `git worktree add` dies with
 *  `Unable to create '<newtree>/.git/index.lock': Not a directory` — the `.git` in
 *  a worktree being a file, not a directory. `GIT_AUTHOR_*` and `GIT_DIR` are the
 *  same class of hazard, so the rule is the simple one: this harness wants nothing
 *  from the caller's git environment.
 *
 *  Worth knowing beyond here. `git rebase --exec` sets these too, which is the
 *  likeliest explanation for this repo's long-standing note about a
 *  `rebase --exec 'cargo test'` that wrote commits into the repo and moved HEAD.
 *
 *  **Out of this process, and not only out of a copy of its environment.** A flow that
 *  ran `git init` past [`git`] made the real repository bare from the hook. */
for (const k of Object.keys(process.env)) if (k.startsWith('GIT_')) delete process.env[k]
const cleanEnv = { ...process.env }

/** Run git in a checkout the daemon is also using, and retry the one collision.
 *
 *  **`index.lock` is not a failure, it is a queue.** A flow sets up state by doing
 *  real git in the real checkout, while the daemon is reconciling that same
 *  checkout on its own clock — so the two meet in `.git/index.lock` and git, which
 *  has no wait-and-retry of its own, exits non-zero. `park main` failed **3 runs in
 *  8** on `git commit -qam work`, always with that line, and the whole suite never
 *  showed it: run in sequence the flow lands in a gap between reconciles, and run
 *  alone it lands on one.
 *
 *  Retried rather than prevented, because prevention would mean a flow coordinating
 *  with the daemon's internal schedule — which is both unavailable and a fiction no
 *  real user gets either. Bounded, and only for this message: anything else is a
 *  real failure and is raised at once, since a retry loop that swallows the actual
 *  fault is worse than the flake.
 *
 *  Found by `tools/e2e/deflake.mjs`. It is the reason that tool exists. */
export function git(cwd, args, { tries = 20 } = {}) {
  for (let attempt = 1; ; attempt++) {
    const r = spawnSync('git', args, { cwd, encoding: 'utf8', env: cleanEnv })
    if (r.status === 0) return r.stdout.trim()
    const said = `${r.stdout}${r.stderr}`
    const contended = said.includes('index.lock') && said.includes('File exists')
    if (!contended || attempt >= tries) {
      throw new Error(`git ${args.join(' ')} in ${cwd}\n${said}`)
    }
    // Busy-wait rather than async: every caller of this is synchronous, and a
    // lock the daemon holds for one `git status` is gone in milliseconds.
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 25)
  }
}

/** Run git where a non-zero exit is the *point*, and still wait out the lock.
 *
 *  [`git`] throws, which is right for setup and wrong for the one command whose
 *  failure is the fixture — a rebase that has to conflict, say. But the lock rule
 *  still applies, and forgetting it here is subtle: a `git rebase` that loses the
 *  race to the daemon fails **before it starts**, so the caller sees a non-zero exit
 *  and no rebase in progress, which looks exactly like git having finished cleanly.
 *  That is how `26-move-refusals` passed twelve times alone and failed in the suite.
 */
export function gitMayFail(cwd, args, { tries = 20 } = {}) {
  for (let attempt = 1; ; attempt++) {
    const r = spawnSync('git', args, { cwd, encoding: 'utf8', env: cleanEnv })
    const said = `${r.stdout}${r.stderr}`
    const contended = said.includes('index.lock') && said.includes('File exists')
    if (!contended || attempt >= tries) return r
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 25)
  }
}

export const branchOf = (cwd) => git(cwd, ['rev-parse', '--abbrev-ref', 'HEAD'])
export const isDirty = (cwd) => git(cwd, ['status', '--porcelain']) !== ''

/** The one child daemon this host runs for `checkout`: its own child, never a match
 *  on the command line alone, or it could be the daemon you are working in. */
function childOf(hostPid, checkout) {
  const kids = execFileSync('ps', ['-axo', 'pid=,ppid=,args='], { encoding: 'utf8' })
    .split('\n')
    .map((line) => line.match(/^\s*(\d+)\s+(\d+)\s+(.*)$/))
    .filter((m) => m && Number(m[2]) === hostPid && m[3].includes(`--main ${checkout}`))
  assert.equal(kids.length, 1, `the host has ${kids.length} daemons for ${checkout}`)
  return Number(kids[0][1])
}

/** Wait for something to become true, or say what it still was when time ran out.
 *
 *  Every wait in these flows is one of these: the daemon is a state machine
 *  driven by hooks arriving over HTTP, so "the POST returned" is never the same
 *  as "the state changed". A fixed sleep would trade flakiness for slowness and
 *  get both. */
export async function until(what, predicate, { timeout = 10_000, every = 50, context } = {}) {
  const deadline = Date.now() + timeout
  const began = Date.now()
  for (;;) {
    const last = await predicate()
    if (last) {
      /* `E2E_TIME=1` prints how long each wait took. It is here because the
         obvious reading of a flaky suite is "the timeout is too short", and the
         numbers said otherwise: every wait that *succeeds* lands in 3–7ms against
         a 10s deadline, so a failure is a condition that never becomes true rather
         than one that is slow. That reframed a swap flake from a timing problem
         into `spawn_worktree_session` never recording its session's branch. Cheap
         enough to leave in, and the next person to blame a timeout can check. */
      if (process.env.E2E_TIME) console.log(`      WAIT ${Date.now() - began}ms ${what}`)
      return last
    }
    if (Date.now() > deadline) {
      // A timeout that only says what it wanted is the least useful failure in a
      // suite like this: the daemon is gone by the time you read it. `context`
      // renders what was actually there on the last look.
      const seen = context ? `\nlast saw: ${await context()}` : ''
      throw new Error(`timed out waiting for ${what}${seen}`)
    }
    await new Promise((r) => setTimeout(r, every))
  }
}

/** A pid that is provably not alive, for a test that needs an orphaned owner.
 *
 *  **Not `/proc/sys/kernel/pid_max`**, which is what this was, inline in flow 02:
 *  Linux-only, so the read *threw* on macOS and took the flow down at a line it is
 *  not about. The same trap `CLAUDE.md` names for the daemon ("a /proc read is a
 *  portability bug that compiles"), except a `readFileSync` does not even get that
 *  far — and CI cannot catch it, because it compiles everywhere.
 *
 *  Spawn something that exits and reuse its pid: `spawnSync` returns only after the
 *  child has been reaped, so the pid is free. Proven with `kill(pid, 0)` rather than
 *  assumed, because a pid can be recycled — and retried rather than thrown on, since
 *  losing that race is not a reason to fail a flow.
 *
 *  Taken from `vdkolk/multi-repo` (`45a76f8`), which found it. Placed after `until`
 *  rather than above it: the original landed between `until`'s docblock and `until`,
 *  which left that function undocumented and this one carrying somebody else's
 *  prose — the same anchoring mistake `CLAUDE.md` records for `#[test]`.
 */
export function deadPid() {
  for (let tries = 0; tries < 10; tries++) {
    const { pid } = spawnSync('true')
    if (pid === undefined) continue
    try {
      process.kill(pid, 0)
    } catch {
      return pid // ESRCH: gone, which is the whole requirement
    }
  }
  throw new Error('could not find a pid that is not in use')
}

/** Stop every `git fsmonitor--daemon` watching a tree under `root`, and name the trees.
 *
 *  Found through the socket each one keeps in its git dir, never through a process
 *  list, so a daemon on a real repo is neither counted nor stopped. */
function stopFsmonitors(root) {
  const sockets = spawnSync('find', [root, '-name', 'fsmonitor--daemon.ipc'], { encoding: 'utf8' })
  return sockets.stdout.split('\n').filter(Boolean).flatMap((socket) => {
    const gitDir = path.dirname(socket)
    // A linked worktree's git dir names its tree in `gitdir`; main's sits inside its tree.
    const link = path.join(gitDir, 'gitdir')
    const tree = path.dirname(fs.existsSync(link) ? fs.readFileSync(link, 'utf8').trim() : gitDir)
    const ask = (verb) => spawnSync('git', ['fsmonitor--daemon', verb], { cwd: tree, env: cleanEnv })
    // A killed daemon leaves its socket behind, so the file alone proves nothing.
    if (ask('status').status !== 0) return []
    ask('stop')
    return [tree]
  })
}

/** The `finish` of every sandbox still open, for a run that is interrupted. */
const open = new Set()
let interrupted = false

/* `once`, so a second Ctrl-C still ends a teardown that hangs. A browser flow has to
   launch with `handleSIGINT: false`, or Playwright exits the process before this is done. */
for (const [signal, code] of /** @type {const} */ ([['SIGINT', 130], ['SIGTERM', 143], ['SIGHUP', 129]])) {
  process.once(signal, async () => {
    interrupted = true
    const keep = process.argv.includes('--keep')
    const ends = await Promise.allSettled([...open].map((finish) => finish({ keep })))
    for (const end of ends) if (end.status === 'rejected') console.error(end.reason.message)
    process.exit(code)
  })
}

/**
 * Build a sandbox and start a daemon in it.
 *
 * @param {object} [opts]
 * @param {boolean} [opts.delegated] Put worktrees under `.claude/worktrees`,
 *   Claude Code's own default. It used to decide who cut the tree; the daemon cuts
 *   it either way now (`spawn_worktree_session` says why), so what this changes is
 *   the path. The name is kept because the flow that pins the layout is still
 *   worth having.
 * @param {number} [opts.turns] Turns the agent takes unprompted. `0` is the
 *   session that was never typed into — the one fork and resume refuse.
 * @param {string} [opts.repo] `owner/name` to poll PRs for. Setting it is what
 *   turns GitHub on at all: without it the daemon derives the repo from the
 *   origin remote, which here is a local path, and switches polling off. It also
 *   installs the `curl` shim, so a flow that asks for PRs gets canned ones and
 *   every other flow keeps reaching whatever curl the machine has.
 * @param {string} [opts.githubToken] `ORCHD_GITHUB_TOKEN`. Non-empty short-circuits
 *   the token ladder before it reaches `gh`, which would be a real account.
 * @param {boolean} [opts.autoResume] Bring live sessions back on a restart. Off
 *   elsewhere, since nothing else restarts the daemon.
 * @param {object[]} [opts.processes] `main_processes`. Empty everywhere else, so a
 *   flow that does not ask for one has no drawer process to reason about and the
 *   daemon shells out for nothing.
 * @param {number} [opts.pollSeconds] The poll period. The daemon floors it at 30,
 *   and a flow drives `/api/prs/refresh` rather than waiting for it either way.
 * @param {boolean} [opts.codex] Put a `codex` beside the `claude`, so the board
 *   has two agents. Off elsewhere: with one agent the SPA offers no choice, and
 *   every other flow is about that board.
 * @param {boolean} [opts.noRemote] A repo nobody has pushed anywhere: no `origin`,
 *   and the base is the repo's own `main` (`git::local_base`). The one flow that
 *   asks is the only end-to-end proof that a checkout with no forge works.
 */
export async function sandbox({
  delegated = false,
  turns = 1,
  repo = undefined,
  githubToken = '',
  pollSeconds = 3600,
  autoResume = false,
  processes = [],
  codex = false,
  agy = false,
  noRemote = false,
  // A Shortcut tracker, answered by the `curl` shim from `setStories`.
  tracker = false,
  // Keys for the daemon's config.json that no other flow sets.
  config = {},
  // **The level a flow needs, asked for by the flow that needs it.** `warn` is
  // right for the suite — a flow asserts on the API and a chatty daemon is noise
  // in a failure — but `renderer.mjs` reads its answer *out of the log*, and at
  // `warn` the lines it waits for are never written. That was the mise task's
  // `E2E_LOG=info` to supply, so running the script directly timed out after 15
  // seconds saying "no `page: … renderer=` lines yet", which names the symptom and
  // not the cause. A flow that depends on a level now says so here.
  log = 'warn',
  /* What `reviews_command` points at. `true` is the suite's answer — nothing to
     poll, nothing to shell out to — and `page.mjs` points it at a path that is not
     there, because a *failed* preflight is the thing it needs to see drawn. */
  reviewsCommand = ['true'],
  // What the daemon's clock says when it starts, `HH:MM:SS`; unset is this machine's.
  clock = '',
  // Run `orchd --host` over the repo rather than one daemon that serves its own page.
  // The flow then talks to `hostUrl` or `host`, and the child behind it: `api` has no
  // token here.
  host = false,
} = {}) {
  // The flow that was interrupted ends in an error, and the runner would start the next.
  if (interrupted) await new Promise(() => {})
  /* **Resolved, not just made.** `$TMPDIR` on macOS is under `/var`, which is a
     symlink into `/private`, so a sandbox path handed to the daemon comes back
     canonicalised and every flow that compares one against its own copy fails on a
     prefix nobody wrote. `Config::parse` resolves `main_checkout` at the boundary,
     which is correct — the comparison is what has to agree with it. On Linux `/tmp`
     is a real directory and this is a no-op, which is exactly why it went unnoticed
     until the flows ran on macOS: `fix a PR` wanted `/var/...` and was handed
     `/private/var/...`. `common::scratch_root` already does this, for this reason. */
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'orchd-e2e-')))
  const dirs = {
    root,
    home: path.join(root, 'home'),
    cfg: path.join(root, 'cfg'),
    repo: path.join(root, 'repo'),
    bin: path.join(root, 'bin'),
  }
  for (const d of Object.values(dirs)) fs.mkdirSync(d, { recursive: true })
  fs.writeFileSync(path.join(root, 'turns'), String(turns))
  const turnsNow = () => Number(fs.readFileSync(path.join(root, 'turns'), 'utf8').trim())

  // The repo under test. One commit, one extra branch, and an `origin` that is a
  // real local clone — the daemon fetches, and a missing remote turns ordinary
  // paths into warnings that read like failures.
  git(root, ['init', '-q', '-b', 'main', 'repo'])
  git(dirs.repo, ['config', 'user.email', 'e2e@test'])
  git(dirs.repo, ['config', 'user.name', 'e2e'])
  // Said here because your own `~/.gitconfig` may turn it on, and then git leaves a
  // daemon per worktree behind that outlives the run.
  git(dirs.repo, ['config', 'core.fsmonitor', 'false'])
  fs.writeFileSync(path.join(dirs.repo, 'README.md'), '# fixture\n')
  git(dirs.repo, ['add', '-A'])
  git(dirs.repo, ['commit', '-qm', 'base'])
  if (!noRemote) {
    git(root, ['clone', '-q', '--bare', dirs.repo, 'origin.git'])
    git(dirs.repo, ['remote', 'add', 'origin', path.join(root, 'origin.git')])
    git(dirs.repo, ['fetch', '-q', 'origin'])
  }

  // The agent shim. `exec` so the daemon's kill reaches node itself rather than a
  // shell holding it, or the pty would outlive the session.
  const shim = path.join(dirs.bin, 'claude')
  fs.writeFileSync(shim, `#!/bin/sh\nexec node ${path.join(here, 'fake-claude.mjs')} "$@"\n`)
  fs.chmodSync(shim, 0o755)
  if (codex) {
    const cx = path.join(dirs.bin, 'codex')
    fs.writeFileSync(cx, `#!/bin/sh\nexec node ${path.join(here, 'fake-codex.mjs')} "$@"\n`)
    fs.chmodSync(cx, 0o755)
  }
  if (agy) {
    const ag = path.join(dirs.bin, 'agy')
    fs.writeFileSync(ag, `#!/bin/sh\nexec node ${path.join(here, 'fake-agy.mjs')} "$@"\n`)
    fs.chmodSync(ag, 0o755)
  }

  // The GitHub shim, only for a flow that asked for a repo. It has to sit beside
  // the agent's because the daemon's only route to GitHub is `curl` — and it must
  // *not* exist otherwise, since the same binary carries the SessionStart hook.
  if (repo || tracker) {
    const curl = path.join(dirs.bin, 'curl')
    fs.writeFileSync(curl, `#!/bin/sh\nexec node ${path.join(here, 'fake-curl.mjs')} "$@"\n`)
    fs.chmodSync(curl, 0o755)
    // GitHub's *write* side is `gh`, not curl — `forge::github_write` shells it
    // from the main checkout. Same condition, because the two halves of one forge
    // must not be half real: a flow with canned PRs and a real `gh` would reach
    // the network on its first reply.
    const gh = path.join(dirs.bin, 'gh')
    fs.writeFileSync(gh, `#!/bin/sh\nexec node ${path.join(here, 'fake-gh.mjs')} "$@"\n`)
    fs.chmodSync(gh, 0o755)
  }

  const port = await freePort()
  // Held, so a host's child finds its configured port taken and a restarted one is on
  // a new port. Left free, it comes back on the same one, which hides that move.
  const held = host ? net.createServer().listen(port, '127.0.0.1') : null
  fs.writeFileSync(path.join(dirs.cfg, 'config.json'), JSON.stringify({
    main_checkout: dirs.repo,
    port,
    // The layout decides who cuts the worktree, so it is the one setting a flow
    // may care about.
    worktrees_subdir: delegated ? '.claude/worktrees' : '.worktrees',
    upstream_remote: 'origin',
    upstream_ref: noRemote ? 'main' : 'origin/main',
    // Absent unless a flow asked: an unset `repo` leaves the daemon deriving one
    // from the origin remote, which is a local path, so PR polling never starts.
    ...(repo ? { repo } : {}),
    ...(tracker ? { tracker: { mcp_server: 'shortcut', host: 'app.shortcut.com' } } : {}),
    // Nothing to poll and nothing to review: both would otherwise spend the run
    // shelling out to `gh` and logging failures that have nothing to do with the
    // flow under test.
    poll_seconds: pollSeconds,
    reviews_command: reviewsCommand,
    main_processes: processes,
    worktree_processes: [],
    // Off unless a flow asks, because it relaunches an agent per restored session
    // and every other flow restarts nothing.
    auto_resume: autoResume,
    // The sandbox has no checkout variables to read, and asking mise for them
    // breaks the run outright. `HOME` is relocated here so the fake agent's
    // transcripts stay out of the real one — which also relocates mise's state, so
    // `mise env` answers with a PATH led by `~/.local/share/mise/shims`, and those
    // shims cannot resolve against an empty HOME. The agent shim is `exec node
    // fake-claude.mjs`, so `node` dies and every flow times out waiting for a turn
    // that never starts. Nothing here tests env_source, and a suite that depends on
    // the developer's own mise state is not isolated.
    env_source: 'none',
    ...config,
  }, null, 2))

  const env = {
    // The daemon shells out to git constantly, and so does the fake agent it
    // spawns — both inherit this, so the strip has to happen here too.
    ...cleanEnv,
    HOME: dirs.home,
    ORCHD_CONFIG_DIR: dirs.cfg,
    ORCH_E2E_DIR: root,
    PATH: `${dirs.bin}:${process.env.PATH}`,
    RUST_LOG: process.env.E2E_LOG ?? log,
    // A real `gh` here would reach the network on someone's account. Nothing in
    // these flows needs it, and an empty token keeps the GitHub paths off.
    GH_TOKEN: '',
    // Empty by default, and then the ladder falls through to `gh auth token` on a
    // real account — which is fine only because nothing polls. A flow that polls
    // sets one, and the value never leaves the shim.
    ORCHD_GITHUB_TOKEN: githubToken,
    ...(tracker ? { ORCHD_TRACKER_TOKEN: 'e2e-token' } : {}),
  }

  /* **The daemon's clock is set through the zone**, because a zone may be any number
     of seconds from UTC and nothing in the daemon has to know that it is tested. One
     date for the whole flow, so a restart at a later time is later on the same day. */
  const today = Math.floor(Date.now() / 86_400_000) * 86_400
  let clockNow = clock
  const zone = () => {
    const [h, m, s] = clockNow.split(':').map(Number)
    const ahead = today + h * 3600 + m * 60 + s - Math.floor(Date.now() / 1000)
    const of = Math.abs(ahead)
    const two = (n) => String(Math.floor(n)).padStart(2, '0')
    // POSIX counts west of Greenwich, so ahead is a minus. A digit in the name makes it UTC.
    return `SIM${ahead < 0 ? '' : '-'}${two(of / 3600)}:${two((of / 60) % 60)}:${two(of % 60)}`
  }

  const logPath = path.join(root, 'daemon.log')

  // The daemon is startable more than once, because a restart is a flow of its own:
  // every durable record round-trips through `sessions.json` there, and nothing else
  // exercises `restore`, `prune_ghosts` or `auto_resume`.
  let live = null
  let hostUrl
  async function start() {
    // The token is searched for *after* whatever the previous run wrote, or a
    // restart happily reads the dead daemon's token out of the same appended log
    // and then fails every request with a bad token instead of saying so.
    const from = fs.existsSync(logPath) ? fs.statSync(logPath).size : 0
    const log = fs.openSync(logPath, 'a')
    if (clockNow) env.TZ = zone()
    const proc = spawn(DAEMON, host ? ['--host', dirs.repo] : [], { env, stdio: ['ignore', log, log] })
    // Before the wait, so a daemon that never answers is still one `stop` can end.
    live = { proc, log, token: '' }
    live.token = await until('the daemon to print its token', () => {
      const out = fs.readFileSync(logPath, 'utf8').slice(from)
      hostUrl = out.match(/http:\/\/127\.0\.0\.1:\d+\/\?token=[a-z0-9]+/)?.[0]
      return host ? hostUrl : out.match(/token=([a-z0-9]+)/)?.[1]
    }, { timeout: 15_000 })
  }

  async function stop() {
    if (!live) return
    const { proc, log } = live
    // SIGTERM, not SIGKILL: the daemon persists its records on the way out, and a
    // restart that could not read them would be testing the wrong thing.
    //
    // **Wait on `exitCode`, never on `killed`.** Node sets `proc.killed` the moment
    // a signal is *sent*, not when the process goes, so `!proc.killed` ended this
    // loop on its first pass and the SIGKILL below landed microseconds later — the
    // daemon was hard-killed every time and the comment above was describing
    // something that never happened. Invisible while records were written
    // synchronously on every change; the moment they were coalesced, a rename made
    // a second before the restart was gone.
    // A host in a terminal ends on Ctrl+C, and only that stops its children in order.
    proc.kill(host ? 'SIGINT' : 'SIGTERM')
    for (let i = 0; i < 100 && proc.exitCode === null; i++) {
      await new Promise((r) => setTimeout(r, 50))
    }
    if (proc.exitCode === null) proc.kill('SIGKILL')
    fs.closeSync(log)
    live = null
    // The process being gone is the whole signal. `instance.pid` is deliberately
    // *not* waited on: the daemon leaves it behind and `instance::holder` decides
    // by asking whether the pid is alive, so a stale file is the normal case. An
    // earlier version waited for it to disappear and paid the full timeout in
    // every flow — 5s each, which is how a 47s suite billed 102s.
  }

  /** End the sandbox: stop the daemon, fail on a git daemon left behind, and delete the
   *  folder unless there is something in it to read. Once, whoever asks first. */
  let ending
  const finish = ({ keep = false } = {}) => ending ??= (async () => {
    await stop()
    held?.close()
    const leaked = stopFsmonitors(root)
    if (keep || leaked.length) console.log(`    sandbox: ${root}`)
    else fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
    open.delete(finish)
    if (leaked.length) {
      throw new Error(`git fsmonitor--daemon was left running in:\n${leaked.join('\n')}`)
    }
  })()
  open.add(finish)

  try {
    await start()
  } catch (e) {
    await finish({ keep: true })
    throw e
  }

  const base = `http://127.0.0.1:${port}`
  /** The API, with the four things that bite when driving it by hand already
   *  right: the `x-orch-token` header, an `Origin` matching the port, `/api/state`
   *  as the read route, and an error body surfaced rather than swallowed. */
  const api = async (method, route, body) => {
    const res = await fetch(base + route, {
      method,
      headers: {
        // Read per call, not captured: a restart mints a new one.
        'x-orch-token': live?.token,
        origin: base,
        // A kept connection outlives a restart: Node sent the first request after one down
        // the line to the daemon that was gone, and the flow failed on ECONNRESET.
        connection: 'close',
        ...(body ? { 'content-type': 'application/json' } : {}),
      },
      body: body ? JSON.stringify(body) : undefined,
    }).catch((e) => {
      // Node says "fetch failed" and keeps why in `cause`, which a red run never showed.
      throw new Error(`${method} ${route}: ${e.message} (${e.cause?.code ?? e.cause?.message})`, { cause: e })
    })
    const text = await res.text()
    let json
    try { json = JSON.parse(text) } catch { json = { raw: text } }
    if (!res.ok) {
      const err = new Error(json.error ?? json.raw ?? `HTTP ${res.status}`)
      err.status = res.status
      throw err
    }
    return json
  }

  const state = () => api('GET', '/api/state')

  return {
    ...dirs,
    port,
    get hostUrl() { return hostUrl },

    /** The pid of the host's daemon for `checkout`. */
    daemonOf: (checkout) => childOf(live?.proc.pid, checkout),

    /** A request to the host, on its token and as no page sends it: a phone's door. */
    async host(route, body) {
      const { origin, searchParams } = new URL(hostUrl)
      const res = await fetch(origin + route, {
        method: 'POST',
        headers: { 'x-orch-token': searchParams.get('token'), 'content-type': 'application/json' },
        body: JSON.stringify(body),
      })
      const json = await res.json()
      if (!res.ok) throw new Error(json.error)
      return json
    },
    api,
    state,
    log: () => fs.readFileSync(logPath, 'utf8'),
    agentLog: () => {
      const p = path.join(root, 'agent.log')
      return fs.existsSync(p) ? fs.readFileSync(p, 'utf8') : ''
    },

    /** How many turns the next spawned agent takes on its own. */
    setTurns: (n) => fs.writeFileSync(path.join(root, 'turns'), String(n)),

    /** Let `skip` resumes through, then make the next `die` exit at once, forks included. */
    dieOnResume: (skip, die) => fs.writeFileSync(path.join(root, 'die-on-resume'), `${skip},${die}`),

    /** Hold every agent turn open, or let go.
     *
     *  For the refusals that only exist while an agent is mid-turn — a swap, a move
     *  out of main, a rebase all replace every file under a session, so all three
     *  refuse one that is working. A real turn in this harness is 60ms, so there is
     *  no window to catch by polling; this makes the window as long as the flow
     *  needs. Let go in a `finally`, or the agent releases itself after 30s and the
     *  flow fails on its own assertion instead of hanging the suite. */
    hold: (on) => {
      const at = path.join(root, 'hold')
      if (on) fs.writeFileSync(at, '')
      else fs.rmSync(at, { force: true })
    },

    /** A session's ask token, for a flow driving a route the *agent* is meant to
     *  call. The daemon never persists it, so this comes from the agent's own
     *  environment — see `recordToken` in `fake-claude.mjs`. */
    askToken: (id) => fs.readFileSync(path.join(root, 'ask-tokens', id), 'utf8').trim(),

    /** What the next GitHub poll sees. See `fake-curl.mjs` for the fields. */
    setPrs: (prs, viewer, extra = {}) =>
      fs.writeFileSync(
        path.join(root, 'prs.json'),
        JSON.stringify({ viewer, prs, ...extra }, null, 2),
      ),

    /** What the tracker holds from now on, `null` for a tracker that does not answer. */
    setStories: (board) => {
      const at = path.join(root, 'stories.json')
      if (board) fs.writeFileSync(at, JSON.stringify(board, null, 2))
      else fs.rmSync(at, { force: true })
    },

    /** Force a poll and wait for the fetch to land, not merely to be asked for.
     *
     *  `pr_poll` is the counter the refresh button watches, and it moves on a
     *  failed fetch too — so waiting on it says "GitHub answered", while waiting
     *  on the PR list appearing would hang forever on a shim that answered wrong. */
    async pollPrs() {
      const before = (await state()).pr_poll
      await api('POST', '/api/prs/refresh')
      return until('a PR poll to land', async () => {
        const s = await state()
        return s.pr_poll > before ? s : null
      })
    },

    /** The path a worktree of this name lives at, whichever layout is in play. */
    worktreePath: (name) =>
      path.join(dirs.repo, delegated ? '.claude/worktrees' : '.worktrees', name),

    session: async (id) => (await state()).sessions.find((s) => s.id === id),
    workspace: async (id) => (await state()).workspaces.find((w) => w.id === id),

    /** Wait until a session is idle at its prompt.
     *
     *  `your_turn` and not `working`: a session mid-turn is the one thing the swap
     *  refuses, so a looser wait makes a flow race its own setup.
     *
     *  And not `ready` while the agent still has turns to take. `SessionStart`
     *  parks a fresh session at `your_turn`/`ready` before its first prompt, and
     *  a flow that took that for settled acted on a session whose turn was still
     *  in flight: the swap refused an agent "mid-turn", a kill landed "before its
     *  first turn" and the daemon forgot the session, and `has_transcript` read
     *  false. A turnless agent has nothing else to reach, so `ready` is its rest. */
    settled: (id, want = ['your_turn']) =>
      until(`session ${id.slice(0, 8)} to reach ${want.join('|')}`, async () => {
        const s = await state()
        const found = s.sessions.find((x) => x.id === id)
        if (!found || !want.includes(found.state.state)) return null
        if (found.state.state === 'your_turn' && found.state.reason === 'ready' && turnsNow() > 0) {
          return null
        }
        return found
      }),

    /** Wait until a session's first turn is on disk.
     *
     *  `settled` reaching `your_turn` does not mean the transcript exists yet: the
     *  turn arrives over a hook and the file lands a moment later. A fork refuses a
     *  session with `has_transcript` false, so under the load of a full run — but
     *  not alone — forking straight after `settled` races that write and fails with
     *  "no conversation yet". Wait for the write, the way every other wait here
     *  waits for a condition rather than sleeping. */
    transcribed: (id) =>
      until(`session ${id.slice(0, 8)} to record a transcript`, async () => {
        const s = await state()
        const found = s.sessions.find((x) => x.id === id)
        return found && found.has_transcript ? found : null
      }),

    stop,

    /** Stop the daemon and bring it back on the same state.
     *
     *  Everything durable goes through `sessions.json` here, so this is the only
     *  way to exercise `restore`, `prune_ghosts` and `auto_resume` at all. */
    async restart() {
      await stop()
      await start()
    },

    /** The time the daemon's clock says at its next start, on the same day. */
    setClock: (hhmmss) => { clockNow = hhmmss },

    finish,
  }
}
