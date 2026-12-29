#!/usr/bin/env node
// The terminal, driven in a real browser against a real daemon.
//
//   mise run term-e2e            run it
//   mise run term-e2e -- --keep  leave the sandbox behind to read
//
// The rest of the e2e suite is headless and says nothing about the SPA on
// purpose (`docs/e2e.md`). This is the one flow that opens the page, because the
// pty websocket's lifetime lives only in the browser: a dropped socket that drops
// every keystroke in silence (#7) cannot be seen from Rust or from `curl`.
//
// It reuses the same sandbox as the headless flows — a real daemon, a real
// worktree, the fake `claude` on PATH — and adds a browser that opens a session's
// pane. The fake agent writes nothing to stdout, so the observable content is the
// pty's own echo of what is typed: type a line, the line discipline echoes it,
// the daemon rings it, and it comes back over the socket. That round trip is the
// thing being tested, so the assertions read the *bytes the pty socket delivered*
// rather than xterm's rendered glyphs — which keeps this independent of the
// renderer, and lets it run under Chrome (canvas) where the DOM holds no text.
//
// Chrome, via playwright-core's channel, the same as `shot.mjs`: the socket
// lifecycle is engine-agnostic, and no WebKit build is required on disk. The
// WebKitGTK-only concerns are rendering (the DOM-renderer garble), not this.

import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { chromium } from 'playwright-core'
import { sandbox, until } from './harness.mjs'

const keep = process.argv.includes('--keep')

// Runs before any page script (addInitScript), so it wraps the WebSocket every pty
// pane opens. It records each pty socket and accumulates the text every one of them
// delivers, across reconnects, so a test can assert an echo arrived and can close a
// socket to simulate a drop. The events socket passes straight through.
const OBSERVE_SOCKETS = () => {
  const Real = window.WebSocket
  const dec = new TextDecoder()
  window.__pty__ = { socks: [], text: '' }
  function Wrapped(url, protocols) {
    const ws = protocols === undefined ? new Real(url) : new Real(url, protocols)
    if (String(url).includes('/ws/pty')) {
      window.__pty__.socks.push(ws)
      ws.addEventListener('message', (ev) => {
        if (ev.data instanceof ArrayBuffer) window.__pty__.text += dec.decode(ev.data)
      })
    }
    return ws
  }
  // term.js reads `WebSocket.OPEN`, so the constants have to survive the wrap.
  for (const k of ['CONNECTING', 'OPEN', 'CLOSING', 'CLOSED']) Wrapped[k] = Real[k]
  Wrapped.prototype = Real.prototype
  window.WebSocket = Wrapped
}

/** Wait until the accumulated pty text contains `needle`. */
async function waitForEcho(page, needle, note) {
  await page.waitForFunction(
    (s) => (window.__pty__?.text ?? '').includes(s),
    needle,
    { timeout: 10_000 },
  ).catch(() => { throw new Error(`never saw "${needle}" over the pty socket (${note})`) })
}

/** Count of pty sockets ever opened on this page. A reconnect is one more. */
const socketCount = (page) => page.evaluate(() => window.__pty__.socks.length)

/** The daemon a host dies and restarts under an open pane.
 *
 *  A real host and a real child, because the address is what moves: the child comes
 *  back on a new port with a new token, and the host tells the page. The selection
 *  does not change, so a page that closes the terminal has nothing to open it again,
 *  and the pane stays black. One kill per host: a second death soon after the first
 *  is left down (`HEALTHY_UPTIME` in `host.rs`). */
async function killedDaemon(browser) {
  const t = await sandbox({ turns: 1, autoResume: true, host: true })
  let failed = true
  try {
    const page = await browser.newPage({ viewport: { width: 1200, height: 800 } })
    await page.addInitScript(OBSERVE_SOCKETS)
    await page.goto(t.hostUrl, { waitUntil: 'domcontentloaded' })
    const checkout = () => page.evaluate(async () => {
      const { CHECKOUTS } = await import('./js/core.js')
      const { base, port, token, live } = CHECKOUTS[0]
      return { base, port, token, live }
    })
    const was = await checkout()
    const api = async (method, route, body) => {
      const res = await fetch(was.base + route, {
        method,
        headers: {
          'x-orch-token': was.token,
          origin: new URL(t.hostUrl).origin,
          'content-type': 'application/json',
        },
        body: body && JSON.stringify(body),
      })
      if (!res.ok) throw new Error(`${method} ${route}: ${await res.text()}`)
      return res.json()
    }
    // Three, because they are resumed one at a time and in this order: the last one
    // reads as archived in the new daemon's first snapshots.
    let session
    for (const name of ['first', 'second', 'last']) {
      ({ session } = await api('POST', '/api/worktree', { name }))
      // Only a session with a turn behind it is resumed.
      await until(`${name} to have a turn behind it`, async () => {
        const s = (await api('GET', '/api/state')).sessions.find((x) => x.id === session)
        return s?.has_transcript && s.state.state === 'your_turn'
      })
    }

    await page.locator(`[data-id="${session}"]`).first().click()
    const host = page.locator('#termwrap .termhost:not([hidden])').first()
    const textarea = host.locator('.xterm-helper-textarea')
    await textarea.waitFor({ state: 'attached', timeout: 10_000 })
    await page.waitForFunction(
      () => window.__pty__.socks.at(-1)?.readyState === WebSocket.OPEN, null, { timeout: 10_000 },
    )

    // Every selection from here on, so a jump away and back is seen too.
    await page.evaluate(async () => {
      const core = await import('./js/core.js')
      window.__picked__ = []
      window.__waited__ = false
      core.onSelection((id) => window.__picked__.push(id))
      setInterval(() => {
        const s = core.currentSession()
        if (s && core.isArchived(s)) window.__waited__ = true
      }, 20)
    })
    process.kill(childOf(t.hostPid, t.repo), 'SIGKILL')
    const now = await until('the host to restart the daemon', async () => {
      const c = await checkout()
      return c.live && c.token !== was.token ? c : null
    }, { timeout: 15_000 })
    // Without this the step proves nothing: on one port the page never closed a pane.
    assert.notEqual(now.port, was.port, 'the restarted daemon kept its port')

    await page.waitForFunction(
      ({ port, session }) => {
        return window.__pty__.socks.some((s) => s.readyState === WebSocket.OPEN
          && new URL(s.url).port === String(port) && s.url.includes(session))
      },
      { port: now.port, session }, { timeout: 15_000 },
    ).catch(() => { throw new Error('the open pane never came back after its daemon was killed') })
    assert.deepEqual(await page.evaluate(() => window.__picked__), [],
      'the page moved to another session while yours waited to be resumed')
    assert.ok(await page.evaluate(() => window.__waited__), 'the session never had to wait its turn')
    await host.click({ timeout: 5_000 })
    await textarea.focus()
    await page.keyboard.type('echo-revived\r')
    await waitForEcho(page, 'echo-revived', 'after the daemon was killed')
    failed = false
  } finally {
    await t.finish({ keep: failed || keep })
  }
}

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

async function main() {
  const t = await sandbox({ turns: 1 })
  let browser
  let failed = false
  try {
    // A daemon-cut worktree with a live session, exactly as flow 01 opens one.
    const { session } = await t.api('POST', '/api/worktree', { name: 'term' })
    await t.settled(session)

    browser = await chromium.launch({ channel: 'chrome', handleSIGINT: false, args: ['--no-sandbox'] })
    const page = await browser.newPage({ viewport: { width: 1200, height: 800 } })
    page.on('pageerror', (e) => console.error('    page error:', e.message))
    await page.addInitScript(OBSERVE_SOCKETS)
    // GET / is not token-gated and embeds the daemon's own token, so no query is
    // needed — the SPA comes up fully authenticated.
    await page.goto(`http://127.0.0.1:${t.port}/`, { waitUntil: 'domcontentloaded' })

    // Selecting the session is what opens its pane, so its terminal (and its pty
    // socket) only exist after this click.
    const row = page.locator(`[data-id="${session}"]`).first()
    await row.waitFor({ timeout: 15_000 })
    await row.click()

    // --- 1. attach and round-trip -------------------------------------------
    // A pty socket opens and reaches OPEN, then a typed line echoes back. This is
    // the whole happy path, and the guard against the connect() refactor breaking
    // ordinary typing.
    await page.waitForFunction(
      () => window.__pty__.socks.some((s) => s.readyState === WebSocket.OPEN),
      null, { timeout: 15_000 },
    ).catch(() => { throw new Error('the pty socket never opened') })

    // xterm's input is an off-screen helper textarea, so it is never "visible" to
    // Playwright — wait for it attached and focus it, and click the host too, which
    // is how a person hands the pane the keyboard.
    const host = page.locator('#termwrap .termhost:not([hidden])').first()
    const textarea = host.locator('.xterm-helper-textarea')
    await textarea.waitFor({ state: 'attached', timeout: 10_000 })
    const focusTerm = async () => { await host.click(); await textarea.focus() }
    await focusTerm()
    await page.keyboard.type('echo-one\r')
    await waitForEcho(page, 'echo-one', 'first attach')

    // --- 2. a dropped socket heals on its own -------------------------------
    // Close it the way sleep or a network blip does, and the pane must reconnect
    // rather than going deaf forever. The marker shows while it is down.
    const before = await socketCount(page)
    await page.evaluate(() => window.__pty__.socks.at(-1).close())
    await page.waitForFunction(() => {
      const b = document.querySelector('#termwrap .termhost:not([hidden]) .term-badge')
      return b && !b.hidden && b.textContent.includes('reconnecting')
    }, null, { timeout: 5_000 })
      .catch(() => { throw new Error('a dropped pane showed no reconnecting marker') })
    /* **And it stays in the corner.** The same badge is centred while a pane is
       empty, which is where a person looks for "why is this blank" — but this
       pane is full of the scrollback you are trying to read, and a pill over the
       middle of it would take away the thing it is talking about. */
    const centred = await page.$eval(
      '#termwrap .termhost:not([hidden]) .term-badge',
      (b) => b.classList.contains('mid'),
    )
    if (centred) throw new Error('the reconnecting marker covered the scrollback')
    await page.waitForFunction(
      (n) => window.__pty__.socks.length > n
        && window.__pty__.socks.at(-1).readyState === WebSocket.OPEN,
      before, { timeout: 15_000 },
    ).catch(() => { throw new Error('the pane never reconnected after the socket dropped') })
    await page.waitForFunction(() => {
      const b = document.querySelector('#termwrap .termhost:not([hidden]) .term-badge')
      return !b || b.hidden
    }, null, { timeout: 5_000 })
      .catch(() => { throw new Error('the reconnecting marker never cleared') })

    await focusTerm()
    await page.keyboard.type('echo-two\r')
    await waitForEcho(page, 'echo-two', 'after reconnect')

    // --- 3. keystrokes typed while down are not lost ------------------------
    // The worst outcome in #7: a blinking cursor over a deaf pane. Close the
    // socket and type immediately, before the ~600ms reconnect — sendInput banks
    // it, and the flush on reattach must deliver it.
    const before2 = await socketCount(page)
    await page.evaluate(() => window.__pty__.socks.at(-1).close())
    await focusTerm()
    await page.keyboard.type('echo-banked\r') // typed while the socket is closed
    await page.waitForFunction(
      (n) => window.__pty__.socks.length > n
        && window.__pty__.socks.at(-1).readyState === WebSocket.OPEN,
      before2, { timeout: 15_000 },
    ).catch(() => { throw new Error('the pane never reconnected the second time') })
    await waitForEcho(page, 'echo-banked', 'banked while down')

    // --- 4. a reconnect dials where the checkout is *now* -------------------
    /* **A checkout's identity is its path; its address is not.** A daemon that
       dies and is started again keeps the path and gets a fresh port and a fresh
       token, and the host pushes that to the page — so a socket that reconnects
       from the row it captured when the pane opened dials an address nothing is
       listening on, every backoff, for the life of the page. The symptom is a pane
       stuck on `reconnecting…` while the rail draws that checkout as live, and it
       only heals if you click a different session, because that opens a new entry.

       `app.js`'s events socket was fixed for this; the pty socket was not, and
       nothing here noticed because every drop in steps 2 and 3 reconnects to an
       address that never moved. This moves it.

       Driven through `setCheckouts` rather than by restarting a daemon: that is
       the one writer of the list, it is exactly what the host's push calls, and it
       keeps this flow on the sandbox's single daemon. A decoy token is enough —
       what is under test is the address the socket *dials*, and the daemon
       refusing it is the proof the dial changed. */
    const realToken = await page.evaluate(() => {
      const u = new URL(window.__pty__.socks.at(-1).url)
      return u.searchParams.get('token')
    })
    const decoy = `${realToken}-decoy`
    const setToken = (token) => page.evaluate(async (t) => {
      const core = await import('./js/core.js')
      core.setCheckouts(core.CHECKOUTS.map((c) => ({ ...c, token: t })))
    }, token)

    await setToken(decoy)
    const before3 = await socketCount(page)
    await page.evaluate(() => window.__pty__.socks.at(-1).close())
    await page.waitForFunction(
      (n) => window.__pty__.socks.length > n
        && window.__pty__.socks.at(-1).url.includes('-decoy'),
      before3, { timeout: 15_000 },
    ).catch(() => {
      throw new Error('the pane reconnected to the address it opened with, not the current one')
    })

    // And back: the same re-read has to heal it once the address is right again,
    // or the assertion above would pass for a socket that simply never recovers.
    await setToken(realToken)
    const before4 = await socketCount(page)
    await page.evaluate(() => window.__pty__.socks.at(-1).close())
    await page.waitForFunction(
      (n) => window.__pty__.socks.length > n
        && window.__pty__.socks.at(-1).readyState === WebSocket.OPEN,
      before4, { timeout: 20_000 },
    ).catch(() => { throw new Error('the pane never healed once the address was right again') })
    await focusTerm()
    await page.keyboard.type('echo-readdressed\r')
    await waitForEcho(page, 'echo-readdressed', 'after the address moved')

    // --- 5. the daemon dies under the pane, and the pane comes back ----------
    await killedDaemon(browser)

    console.log('  terminal e2e: ok — attach, round-trip, reconnect, banked input, re-address, killed daemon')
    assert.ok(true)
  } catch (e) {
    failed = true
    console.error('  terminal e2e: FAILED\n   ', String(e.message ?? e))
  } finally {
    if (browser) await browser.close()
    await t.finish({ keep: failed || keep })
  }
  process.exit(failed ? 1 : 0)
}

await main()
