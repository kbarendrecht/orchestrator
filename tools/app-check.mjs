#!/usr/bin/env node
// Does the app somebody installs actually work? Driven end to end, on the built
// binary, with no window automation.
//
//   node tools/app-check.mjs <path to the app binary>
//   node tools/app-check.mjs <path> --shots <dir>    also capture the screen (macOS)
//
// **The gap this fills is the one CLAUDE.md admits to**: "Anything only a Mac can
// check … this is the one place a written rule is still the mechanism." Two shipped
// faults landed in it within a week. #16 packed no `orchd`, so the app could not
// start at all; #17 seeded a checkout's state directory with one file, so the rail
// opened empty while 28 session records sat on disk. Every existing gate was green
// for both, because none of them runs the thing.
//
// So this does, and it asserts the two properties those faults broke:
//
//   1. the app starts, spawns a checkout's daemon, and serves its page
//   2. a session created in it is **still there after a restart**
//   3. an `orchestrator://` link reaches the running app and its page — through a
//      second launch on Linux, the way `xdg-open` delivers one, and through
//      LaunchServices on macOS
//
// **No clicking, deliberately.** A synthetic click is available on a macOS runner
// and it works — a coordinate click opened the native folder picker — but it is a
// *coordinate*, and a layout change moves the target while the failure reads as
// "the click did nothing". The app already serves an authenticated HTTP API, which
// is the same surface the SPA uses, so every assertion here is deterministic. What
// clicking would add is the window chrome and the native dialogs, and neither is
// what #16 or #17 broke.
//
// **Screenshots are evidence, never an assertion.** `mise run page-check` says why:
// a pixel baseline polices the commits that are *supposed* to change the page, and
// the churn teaches people to update it blind. These are uploaded so a failure can
// be looked at, and nothing compares them.

import { execFile, spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const here = path.dirname(fileURLToPath(import.meta.url))

const appBin = process.argv[2]
const shotsAt = process.argv.includes('--shots')
  ? process.argv[process.argv.indexOf('--shots') + 1]
  : null

if (!appBin || !fs.existsSync(appBin)) {
  console.error(`usage: app-check.mjs <path to the app binary> [--shots <dir>]`)
  process.exit(2)
}

const root = fs.mkdtempSync(path.join(os.tmpdir(), 'orchd-app-check-'))
/* **`HOME` is left alone, unlike `tools/e2e/harness.mjs`.** Relocating it would
   keep the agent's transcripts out of the real one, but it also relocates mise's
   state — and `env_source` defaults to `Mise`, so every spawn would ask a mise that
   cannot resolve its own shims. The harness escapes that by writing
   `env_source: 'none'` into the config it owns; this drives the *app*, which writes
   its own config for a checkout it has just been handed, so there is no such file
   to pre-empt. Cleaning up afterwards is the smaller compromise, and the slug is
   knowable because Claude Code derives it from the cwd. */
/** Delete a tree, and never fail the run over it.
 *
 *  **Retried, because a teardown races the thing it is tearing down.** The daemon
 *  and its agent are still flushing into the sandbox as this removes it, so a plain
 *  `rmSync` walked a directory that grew a file back underneath it and threw
 *  `ENOTEMPTY` — on macOS, after every assertion had already passed. A check that
 *  reports `ok` and then exits 1 on its own cleanup is worse than one that leaves a
 *  temp directory behind, so this says so and moves on. */
function discard(target) {
  try {
    fs.rmSync(target, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 })
  } catch (e) {
    console.log(`  note  could not remove ${target}: ${e.code ?? e.message}`)
  }
}

const PROJECTS = path.join(os.homedir(), '.claude', 'projects')
const SANDBOXES = /orchd-app-check-\w+/

/** Transcript directories this check has produced, for a sandbox that is gone.
 *
 *  **Swept on the way in rather than only on the way out**, because the way out
 *  races: the agent can write its last line while the daemon is stopping, after the
 *  sweep has already run. A leftover is then outside the sandbox — which is kept on
 *  a failure deliberately — so it would litter the real home rather than help
 *  anybody. Keyed on the sandbox still existing, so a run in progress elsewhere is
 *  never touched. */
function sweepTranscripts() {
  if (!fs.existsSync(PROJECTS)) return
  for (const name of fs.readdirSync(PROJECTS)) {
    const tag = name.match(SANDBOXES)?.[0]
    if (!tag || fs.existsSync(path.join(os.tmpdir(), tag))) continue
    discard(path.join(PROJECTS, name))
  }
}
const cfg = path.join(root, 'cfg')
const checkout = path.join(root, 'checkout')
let failed = false
const ok = (what) => console.log(`  ok    ${what}`)
const bad = (what) => { console.log(`  FAIL  ${what}`); failed = true }

const run = (cmd, args, opts = {}) => new Promise((res) => {
  execFile(cmd, args, { encoding: 'utf8', ...opts }, (e, out, err) => res({ e, out, err }))
})

/** Wait for a condition rather than for the clock.
 *
 *  Every wait in this file is one of these, for `docs/e2e.md`'s reason: a start is
 *  a login shell and a git scan away from slow, so a fixed sleep trades flakiness
 *  for slowness and gets both. */
async function until(what, fn, seconds = 60) {
  const deadline = Date.now() + seconds * 1000
  for (;;) {
    const got = await fn()
    if (got) return got
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await new Promise((r) => setTimeout(r, 250))
  }
}

const shot = async (name) => {
  if (!shotsAt || process.platform !== 'darwin') return
  fs.mkdirSync(shotsAt, { recursive: true })
  await run('screencapture', ['-x', path.join(shotsAt, `${name}.png`)])
}

// --- the app ----------------------------------------------------------------

/** One launch of the app, with its own stdout to read the port back out of.
 *
 *  The port comes from stdout rather than from `orchd.log`, which is rotated per
 *  start — so a second launch's line would have to be told apart from the first's
 *  in a file that has just moved. */
let child = null
let outFile = null
/* The process the app started for *itself* (`5. the restart`). `child` is the one
   this script spawned, and after a restart that one is dead — so without this the
   successor outlives the run and holds the sandbox's port and lock. */
let relaunched = null

/** A stand-in `claude`, written here rather than asked of the caller.
 *
 *  **`node` by absolute path, not by PATH.** A session's environment is not this
 *  process's: `env_source` defaults to `Mise`, so the daemon asks mise for the
 *  worktree's environment and the agent starts under whatever PATH that composes.
 *  On the machine this was written on, `node` then resolved to a build old enough
 *  to lack `String.replaceAll`, and the agent died on its first line — which the
 *  daemon correctly reported as a session closed before its first turn, with no
 *  hint that the cause was a node three major versions back. `process.execPath` is
 *  the node already running this file, so the agent cannot be handed a different
 *  one. */
function writeAgentShim() {
  const bin = path.join(root, 'bin')
  fs.mkdirSync(bin, { recursive: true })
  const shim = path.join(bin, 'claude')
  const agent = path.join(here, 'e2e', 'fake-claude.mjs')
  // `exec`, so the daemon's kill reaches node itself rather than a shell holding it.
  fs.writeFileSync(shim, `#!/bin/sh\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(agent)} "$@"\n`)
  fs.chmodSync(shim, 0o755)
  return bin
}

/** What every launch of the app runs under, the second one a link makes included:
 *  that one finds the running app through the token file in this same config dir. */
const appEnv = () => ({
  ...process.env,
  PATH: `${agentBin}${path.delimiter}${process.env.PATH}`,
  ORCHD_CONFIG_DIR: cfg,
  // Skips `adopt_login_path`'s shell round trip *and* keeps this process's
  // PATH — which is what carries the stand-in agent.
  ORCHD_ADOPTED_LOGIN_PATH: '1',
})

async function launch(tag) {
  outFile = path.join(root, `${tag}.out`)
  const out = fs.openSync(outFile, 'a')
  child = spawn(appBin, [], { stdio: ['ignore', out, out], env: appEnv() })
  const port = await until(`${tag}: the page`, () => {
    const said = fs.existsSync(outFile) ? fs.readFileSync(outFile, 'utf8') : ''
    if (/could not open|would start/.test(said)) {
      throw new Error(`the app refused to start:\n${said}`)
    }
    // The boot's last line, not the host's first: a release build serves the page
    // while it still waits on the launch's update lookup, and a checkout added in
    // that window is overwritten when the boot records its own list.
    return said.match(/serving \d+ checkout\(s\) on port (\d{4,5})/)?.[1]
  })
  const base = `http://127.0.0.1:${port}`
  const token = await tokenOf(base)
  if (!token) throw new Error('the page went out without a token')
  return { base, token }
}

/** The token the served page carries, or `null` while nothing is serving.
 *
 *  `GET /` is the one route with no token, and the page carries it — the same read
 *  `tools/shot.mjs` makes rather than a second way of getting one. One function
 *  because stage 5 reads it too: it is the brittle string contract between the
 *  daemon's HTML and every check here, and it should have exactly one spelling. */
async function tokenOf(base) {
  try {
    const page = await (await fetch(`${base}/`)).text()
    return page.match(/token:\s*"([^"]+)"/)?.[1] ?? null
  } catch {
    // Nothing is listening yet, which is an answer rather than a failure: the
    // restart wait polls through exactly this window.
    return null
  }
}

async function stop() {
  if (!child) return
  const pid = child.pid
  const gone = new Promise((r) => child.once('exit', r))
  child.kill('SIGTERM')
  await Promise.race([gone, new Promise((r) => setTimeout(r, 20000))])
  try { process.kill(pid, 'SIGKILL') } catch { /* already gone */ }
  child = null
}

const api = async (base, origin, token, method, route, body) => {
  const res = await fetch(base + route, {
    method,
    headers: {
      'x-orch-token': token,
      origin,
      ...(body ? { 'content-type': 'application/json' } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  })
  const text = await res.text()
  let json
  try { json = JSON.parse(text) } catch { json = { raw: text } }
  return { status: res.status, json }
}

/** The checkout's own daemon: which port it ended up on, and its own token. */
async function childOf(host) {
  const rows = await api(host.base, host.base, host.token, 'GET', '/api/host/checkouts')
  const row = (rows.json.checkouts ?? []).find((c) => c.path === checkout)
    ?? (rows.json.checkouts ?? [])[0]
  if (!row?.port) throw new Error(`no checkout row: ${JSON.stringify(rows.json)}`)
  return { base: `http://127.0.0.1:${row.port}`, token: row.token, row }
}

// --- the run ----------------------------------------------------------------

const agentBin = writeAgentShim()
sweepTranscripts()

try {
  fs.mkdirSync(cfg, { recursive: true })
  fs.mkdirSync(checkout, { recursive: true })
  /* One commit and a **real** `origin`, which is a local bare clone. The daemon
     cuts a worktree from the upstream base ref, so a repo with no remote refuses
     the very first session with "base ref origin/HEAD does not resolve" — which is
     a precondition of the fixture rather than a fault in the app, and is exactly
     what the first local run of this found. `tools/e2e/harness.mjs` builds its
     repo the same way, for the same reason. */
  const git = (at, ...a) => run('git', ['-C', at, ...a])
  await git(checkout, 'init', '-q', '-b', 'main')
  await git(checkout, 'config', 'user.email', 'app-check@test')
  await git(checkout, 'config', 'user.name', 'app-check')
  // Or a kept sandbox keeps a git daemon per worktree running, as in `harness.mjs`.
  await git(checkout, 'config', 'core.fsmonitor', 'false')
  fs.writeFileSync(path.join(checkout, 'README.md'), '# app-check\n')
  await git(checkout, 'add', '-A')
  await git(checkout, 'commit', '-qm', 'base')
  const origin = path.join(root, 'origin.git')
  await run('git', ['clone', '-q', '--bare', checkout, origin])
  await git(checkout, 'remote', 'add', 'origin', origin)
  await git(checkout, 'fetch', '-q', 'origin')

  // --- 1. it starts ---------------------------------------------------------
  console.log('\n1. the app starts and serves its page')
  let host = await launch('first')
  ok(`serving on ${host.base}`)
  await shot('1-opened')

  // --- 2. a checkout, and a daemon for it -----------------------------------
  console.log('\n2. a checkout gets its own daemon')
  const added = await api(host.base, host.base, host.token, 'POST', '/api/host/checkout',
    { path: checkout })
  if (added.status !== 200) bad(`adding the checkout: ${JSON.stringify(added.json)}`)
  else ok(`added: ${added.json.result?.added}`)

  let kid = await until('the checkout to have a daemon', async () => {
    try { return await childOf(host) } catch { return null }
  })
  ok(`its daemon is on ${kid.base}`)

  // --- 3. a session ---------------------------------------------------------
  console.log('\n3. a session, from the stand-in agent on PATH')
  const made = await api(kid.base, host.base, kid.token, 'POST', '/api/worktree',
    { name: 'app-check' })
  if (made.status !== 200) bad(`creating a session: ${JSON.stringify(made.json)}`)
  const session = made.json.session
  if (!session) throw new Error(`no session came back: ${JSON.stringify(made.json)}`)
  ok(`session ${session.slice(0, 8)} in workspace app-check`)

  /* **Wait for the conversation to exist, not merely the record.** A session
     closed before its first turn is *forgotten* on purpose — `spawn` logs "closed
     before its first turn" and `restore` then drops it as having "no conversation
     to return to". So a restart timed a second too early destroys the very thing
     this is about to assert, and the failure reads exactly like the bug.

     That is not hypothetical: the first run of this file did it, and the harness
     already carries the same warning for the same reason. `has_transcript` is the
     honest condition, because it is what "there is a conversation to return to"
     actually means. */
  await until('the session to have a conversation', async () => {
    const s = await api(kid.base, host.base, kid.token, 'GET', '/api/state')
    return (s.json.sessions ?? []).some((x) => x.id === session && x.has_transcript)
  })
  ok('it has taken a turn and is on disk')

  /* **On macOS the agent answers for itself.** Started under the app, every file
     it reached for was asked about as "Orchestrator wants access"; it starts
     through `orch exec-disclaimed` now (`orchd::spawn::disclaimed`), and only the
     real system can say whether that took. The agent's command line carries the
     session id, and the exec keeps the pid, so that is how it is found. */
  if (process.platform === 'darwin') {
    const orch = path.join(path.dirname(appBin), 'orch')
    const found = await run('pgrep', ['-f', session])
    const pid = (found.out ?? '').split('\n').map((l) => l.trim()).find(Boolean)
    if (!pid) bad(`no process carries the session id ${session.slice(0, 8)}`)
    else {
      const asked = await run(orch, ['responsible-pid', pid])
      const owner = (asked.out ?? '').trim()
      if (owner === pid) ok(`the agent (pid ${pid}) is its own responsible process`)
      else bad(`the agent (pid ${pid}) answers to pid ${owner || '?'}, so a permission prompt names the app ${asked.err ?? ''}`)
    }
  }

  /* **On macOS the agent answers for itself.** Started under the app, every file
     it reached for was asked about as "Orchestrator wants access"; it starts
     through `orch exec-disclaimed` now (`orchd::spawn::disclaimed`), which only
     the real system can prove. The agent's command line carries the session id,
     and `exec` keeps the pid, so that is how it is found. */
  if (process.platform === 'darwin') {
    const orch = path.join(path.dirname(appBin), 'orch')
    const found = await run('pgrep', ['-f', session])
    const pid = (found.out ?? '').split('\n').map((l) => l.trim()).find(Boolean)
    if (!pid) bad(`no process carries the session id ${session.slice(0, 8)}`)
    else {
      const asked = await run(orch, ['responsible-pid', pid])
      const owner = (asked.out ?? '').trim()
      if (owner === pid) ok(`the agent (pid ${pid}) is its own responsible process`)
      else bad(`the agent (pid ${pid}) answers to pid ${owner || '?'}, so a permission prompt names the app: ${asked.err ?? ''}`)
    }
  }
  await shot('2-session')

  // --- 4. the restart -------------------------------------------------------
  //
  // The property #17 broke. Nothing is re-added here: the host remembers its
  // checkouts in `host.json` and opens them again itself, which is the same path
  // that reported "none of the 1 remembered checkouts would start" in #16.
  console.log('\n4. close it, open it again, and look for the session')
  await stop()
  ok('closed')

  host = await launch('second')
  ok(`serving again on ${host.base}`)

  kid = await until('the remembered checkout to come back', async () => {
    try { return await childOf(host) } catch { return null }
  })
  ok(`its daemon is back on ${kid.base}`)

  const after = await until('the state to be readable', async () => {
    const s = await api(kid.base, host.base, kid.token, 'GET', '/api/state')
    return s.status === 200 ? s.json : null
  })
  const found = (after.sessions ?? []).find((x) => x.id === session)
  if (found) ok(`the session survived: ${session.slice(0, 8)} in ${found.workspace}`)
  else bad(`the session is gone. state held: ${JSON.stringify(
    (after.sessions ?? []).map((x) => ({ id: x.id?.slice(0, 8), workspace: x.workspace })))}`)
  await shot('3-reopened')

  // --- 5. a deep link -------------------------------------------------------
  //
  // `link.rs` holds the parser and the hand-over, `page-check` what the page does
  // with one. What only the real app shows is the delivery: on Linux a second
  // process that must hand the link over and get out of the way, on macOS an Apple
  // Event that only a registered bundle receives — and on both, a page in a real
  // webview listening on the host socket when the link arrives.
  console.log('\n5. an orchestrator:// link reaches the running app')
  const linked = fs.realpathSync(path.join(checkout, 'README.md'))
  const url = `orchestrator://open?file=${encodeURIComponent(linked)}&line=1`
  if (process.platform === 'darwin') {
    const bundle = appBin.match(/^(.*?\.app)\//)?.[1]
    if (!bundle) {
      bad(`${appBin} is not inside an .app, and only a bundle can receive a link on macOS`)
    } else {
      // Registered by hand: a bundle written by a script is known to LaunchServices
      // only once something has opened it, and nothing here does.
      const lsregister = '/System/Library/Frameworks/CoreServices.framework/Frameworks/'
        + 'LaunchServices.framework/Support/lsregister'
      await run(lsregister, ['-f', bundle])
      const opened = await run('open', [url])
      if (opened.e) bad(`open refused the link: ${opened.err || opened.e.message}`)
      else ok('open handed the link to LaunchServices')
    }
  } else {
    const second = await new Promise((res) => {
      const p = spawn(appBin, [url], { stdio: ['ignore', 'pipe', 'pipe'], env: appEnv() })
      let said = ''
      p.stdout.on('data', (d) => { said += d })
      p.stderr.on('data', (d) => { said += d })
      const late = setTimeout(() => { p.kill('SIGKILL'); res({ code: 'still running after 20s', said }) }, 20000)
      p.on('exit', (code) => { clearTimeout(late); res({ code, said }) })
    })
    if (second.code === 0) ok('a second launch with the link handed it over and exited')
    else bad(`the second launch did not hand the link over (${second.code}): ${second.said.slice(-600)}`)
  }
  /* **Straight to the page, or held for it — both are right**, and which one a
     run sees is a race with the webview loading the board: a link can arrive
     before the page has dialled the host socket, and the host keeps it for the
     first page that does. What must happen either way is the page getting it. */
  const said = () => fs.readFileSync(outFile, 'utf8').replace(/\u001b\[[0-9;]*m/g, '')
  const heard = await until('the running app to take the link',
    () => said().match(/a link went to the page|a link is held until a page connects/)?.[0], 20)
    .catch(() => null)
  if (!heard) bad('the running app never heard of the link')
  else if (heard.includes('went to the page')) ok('the running app sent it to its page')
  else {
    const reached = await until('the page to connect and take the held link',
      () => said().includes('a held link went to the page'), 30).catch(() => false)
    if (reached) ok('the running app held it until its page connected, then sent it')
    else bad('the link was held and no page ever connected to take it')
  }
  await shot('4-linked')

  // --- 6. the restart the app does to itself --------------------------------
  //
  /* **Stage 4 is a person quitting; this is the button.** The update bar's
     `Restart` posts `/api/window/restart`, and what answers it is not this script:
     the shell sets its flag, takes the window down, and `relaunch` spawns the
     binary `stable_exe` resolves — with a handoff pair so the successor waits for
     this process to release the instance lock before it takes it.
     Nothing else here runs that path. `mise run e2e` has no window and no shell,
     and a restart that spawns the *wrong* binary, or one that starts before the
     lock is free, fails as an app that does not come back — which is exactly how
     it would reach a user, and how it did reach one this week. */
  console.log('\n6. restart from inside, the way the update bar does')
  /* **The token is the proof.** A restart that answered from the same process
     would pass a "does it still serve" check having done nothing, and the port does
     not move — the successor takes the same one. Every start mints its own token,
     so a page carrying a different one was served by a different process.

     The checkout's daemon pid is the second signal, and it is the only pid file
     there is: the host keeps none, and `<cfg>/checkouts/<leaf>-<hash>/instance.pid`
     is the child's lock — which is exactly what a restart must hand over cleanly
     (`instance::PATIENCE` is there because a `fork` in flight can hold that lock
     for milliseconds after the process is reaped). */
  const childPid = () => {
    const dir = path.join(cfg, 'checkouts')
    if (!fs.existsSync(dir)) return ''
    for (const name of fs.readdirSync(dir)) {
      const f = path.join(dir, name, 'instance.pid')
      if (fs.existsSync(f)) return fs.readFileSync(f, 'utf8').trim()
    }
    return ''
  }
  const tokenBefore = host.token
  const daemonBefore = childPid()
  const asked = await api(host.base, host.base, host.token, 'POST', '/api/window/restart')
  if (asked.status !== 200) bad(`the restart was refused: ${JSON.stringify(asked.json)}`)
  else ok('asked the window to restart')

  /* The pid is the proof and the token is the handle. A restart that answered from
     the *same* process would pass a "does it serve" check while having done
     nothing, and the instance lock is what makes the pid trustworthy: two of them
     cannot hold it at once, so a changed pid is a process that really replaced the
     one this script started. */
  const back = await until('the app to come back on its own', async () => {
    const token = await tokenOf(host.base)
    if (!token || token === tokenBefore) return null
    const daemon = childPid()
    return daemon && daemon !== daemonBefore ? { token, daemon } : null
  }, 90)
  ok(`it came back by itself, and its checkout's daemon is pid ${back.daemon}, was ${daemonBefore}`)
  // One object, named twice on purpose: `host` is block-scoped and the teardown
  // below cannot see it.
  relaunched = { base: host.base, token: back.token }
  host = relaunched

  kid = await until('its checkout to come back too', async () => {
    try { return await childOf(host) } catch { return null }
  })
  /* **And the history, which is the half a restart can lose quietly.** #17 came
     back with an empty rail and the records on disk; #33 came back with the records
     and the one flag that says to resume them. So this asks for the conversation
     rather than the row: `has_transcript` is the daemon's own answer to "there is
     something to come back to". */
  const kept = await until('the session and its conversation to be back', async () => {
    const s = await api(kid.base, host.base, kid.token, 'GET', '/api/state')
    return (s.json.sessions ?? []).find((x) => x.id === session) ?? null
  }, 30)
  if (kept.has_transcript) ok(`and its conversation is still there in ${kept.workspace}`)
  else bad(`the session came back with no transcript: ${JSON.stringify(kept)}`)
  await shot('5-restarted')

  // --- 7. the restart after Homebrew replaced the bundle ----------------------
  //
  /* **Stage 6 restarts a bundle nobody touched; an upgrade does not.** `brew
     upgrade --cask` moves the running `.app` away and puts a freshly downloaded
     one, carrying `com.apple.quarantine`, at the same path, and only then does the
     bar offer Restart. So this does what brew does, to the bundle the app is
     running from, and asks for the same restart. macOS only: the bundle and the
     quarantine are the point. */
  const bundle = appBin.includes('.app/') ? appBin.slice(0, appBin.indexOf('.app/') + 4) : null
  if (process.platform === 'darwin' && bundle) {
    console.log('\n7. restart after the bundle was replaced, the way brew upgrades it')
    const run = (/** @type {string} */ cmd, /** @type {string[]} */ args) => new Promise((resolve, reject) =>
      execFile(cmd, args, (e, out, err) => (e ? reject(new Error(`${cmd} ${args.join(' ')}: ${err || e.message}`)) : resolve(out))))
    const fresh = `${bundle}.fresh`
    const old = `${bundle}.old`
    await run('ditto', [bundle, fresh])
    const stamp = Math.floor(Date.now() / 1000).toString(16)
    await run('xattr', ['-rw', 'com.apple.quarantine', `0083;${stamp};Homebrew Cask;`, fresh])
    fs.renameSync(bundle, old)
    fs.renameSync(fresh, bundle)
    ok('replaced the running bundle with a quarantined copy')
    const tokenAt = host.token
    const daemonAt = childPid()
    const again = await api(host.base, host.base, host.token, 'POST', '/api/window/restart')
    if (again.status !== 200) bad(`the restart was refused: ${JSON.stringify(again.json)}`)
    else ok('asked the window to restart')
    const replaced = await until('the app to come back from the replaced bundle', async () => {
      const token = await tokenOf(host.base)
      if (!token || token === tokenAt) return null
      const daemon = childPid()
      return daemon && daemon !== daemonAt ? { token, daemon } : null
    }, 90)
    ok(`it came back, and its checkout's daemon is pid ${replaced.daemon}, was ${daemonAt}`)
    relaunched = { base: host.base, token: replaced.token }
    host = relaunched
    fs.rmSync(old, { recursive: true, force: true })
  }

  // --- 8. a Quit in the middle of a restart ------------------------------------
  //
  /* **The restart wins.** The successor starts once every project has stopped, and
     the window is gone by then, so a utility that quits apps without windows sends
     its Quit into that gap. AppKit ends the process without asking the exit path,
     and the app used to stay away. The daemon is frozen so the Quit is certain to
     land in the gap, and sent the way such a utility sends it. macOS only: the
     event is AppKit's. */
  if (process.platform === 'darwin') {
    console.log('\n8. a Quit in the middle of a restart')
    const run = (/** @type {string} */ cmd, /** @type {string[]} */ args) => new Promise((resolve, reject) =>
      execFile(cmd, args, (e, out, err) => (e ? reject(new Error(`${cmd} ${args.join(' ')}: ${err || e.message}`)) : resolve(String(out).trim()))))
    const alive = (/** @type {number} */ pid) => { try { process.kill(pid, 0); return true } catch { return false } }
    // Open first: a project still starting is not one the restart waits for.
    await until('the checkout to be open before the restart', async () => {
      try { return await childOf(host) } catch { return null }
    })
    const tokenAt = host.token
    const daemonAt = Number(childPid())
    const app = Number(await run('ps', ['-o', 'ppid=', '-p', String(daemonAt)]))
    process.kill(daemonAt, 'SIGSTOP')
    try {
      const again = await api(host.base, host.base, host.token, 'POST', '/api/window/restart')
      if (again.status !== 200) bad(`the restart was refused: ${JSON.stringify(again.json)}`)
      else ok('asked the window to restart, with its daemon held')
      await new Promise((r) => setTimeout(r, 500))
      const quit = await run('osascript', ['-l', 'JavaScript', '-e',
        `ObjC.import('AppKit'); $.NSRunningApplication.runningApplicationWithProcessIdentifier(${app}).terminate`])
      if (quit !== 'true') bad(`the Quit was not sent: ${quit}`)
      await new Promise((r) => setTimeout(r, 1000))
      if (alive(app)) ok('the Quit waits for the restart')
      else bad('the Quit ended the app before its successor was started')
    } finally {
      try { process.kill(daemonAt, 'SIGCONT') } catch { /* it has already gone */ }
    }
    const survived = await until('the app to come back in spite of the Quit', async () => {
      const token = await tokenOf(host.base)
      if (!token || token === tokenAt) return null
      const daemon = childPid()
      return daemon && Number(daemon) !== daemonAt ? { token, daemon } : null
    }, 60)
    ok(`it came back, and its checkout's daemon is pid ${survived.daemon}, was ${daemonAt}`)
    relaunched = { base: host.base, token: survived.token }
    host = relaunched
  }
} catch (e) {
  bad(String(e?.message ?? e))
  if (outFile && fs.existsSync(outFile)) {
    console.log('--- the app said ---')
    console.log(fs.readFileSync(outFile, 'utf8').split('\n').slice(-30).join('\n'))
  }
} finally {
  await stop()
  /* The successor is nobody's child but the app's, so `stop` cannot see it — and
     nothing writes its pid down. Asking it to close is the one handle there is, and
     it is the same route the window's own ✕ posts. */
  if (relaunched) {
    try {
      await api(relaunched.base, relaunched.base, relaunched.token, 'POST', '/api/window/close')
    } catch { /* it has already gone */ }
  }
  /* **#29, and the one thing here that reads the window rather than the API.**
     AppKit centres the traffic lights in a band it sizes itself — 28pt — while the
     page's top row is 46, so they sat 9pt high. `align_traffic_lights` moves them
     and the app logs where they ended up; this is what says they are still there.

     It is also the only gate in this repo that can see it at all: `page-check`
     drives Chrome, which has no window chrome, and every other macOS assertion
     here goes through HTTP. Off macOS there is no line and nothing to check. */
  if (process.platform === 'darwin' && outFile && fs.existsSync(outFile)) {
    /* Stripped of colour first: the app logs through `tracing`, which wraps every
       field name in escape codes — so `top_gap` and its `=` are not adjacent in the
       bytes, and a regex over the raw line silently matches nothing. That is how
       this assertion first failed on a run where the number was already right. */
    const said = fs.readFileSync(outFile, 'utf8').replace(/\u001b\[[0-9;]*m/g, '')
    const line = said.split('\n').find((l) => l.includes('titlebar:'))
    const gap = line?.match(/top_gap="?([\d.]+)"?/)?.[1]
    if (!gap) bad('the titlebar measurement never ran')
    // Half of `TOP_ROW` in `desktop/src/main.rs`, which is `.app`'s 46px row.
    else if (Math.abs(Number(gap) - 23) > 0.5) bad(`the traffic lights sit at ${gap}pt, not 23 (#29)`)
    else ok(`the traffic lights are on the top row's centre line (${gap}pt)`)
    if (line) console.log(`  probe ${line.trim()}`)
  }
  console.log(`\napp-check: ${failed ? 'FAILED' : 'ok'}`)
  if (failed) console.log(`  sandbox kept: ${root}`)
  else discard(root)
  // After the sandbox is gone, so this run's own transcripts qualify too.
  sweepTranscripts()
}

process.exit(failed ? 1 : 0)
